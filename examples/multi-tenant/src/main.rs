//! A todo API shared by many tenants, on Postgres, with Axa.
//!
//! The tenant comes from the caller's verified PASETO token, never from a header or a
//! path the caller chooses. Every row names its tenant, every query filters on it, and
//! Postgres row-level security refuses another tenant's rows as a second fence.
//!
//! ```sh
//! cargo run
//! curl localhost:1241/api/todos -H "authorization: Bearer $TOKEN"
//! ```

use std::{num::NonZeroU32, path::Path as FilePath, sync::Arc, time::Duration};

use axa::{
    Environment, Error, Result,
    audit_log::{AuditLog, NewEntry},
    config::{Config, Defaults},
    extract::{Json, Path},
    logger, middleware,
    oidc::{OidcSettings, OidcVerifier},
    paseto::{
        self, AuthUser, Guard, GuardConfig, Tenant,
        authentication_verifier::{Policy, ReloadablePolicy, ReloadableVerifier, Verifier},
    },
    postgres_sqlx::{
        self, Pool,
        sqlx::{self, Postgres, Transaction, migrate::Migrator},
    },
    prelude::{
        AppContext, AppRoutes, Response, Routes, State, bad_request, format, get, not_found,
    },
    ratelimit::{Keyed, Limiter, by_key},
    server,
};
use axum::extract::Request;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::watch;

/// How many reads, and how many writes, one tenant may make in a minute, from all its
/// callers together, so that one tenant's burst never uses up another's.
const TENANT_REQUESTS_PER_MINUTE: NonZeroU32 = NonZeroU32::new(600).unwrap();

/// The longest title, which the table's check also holds to.
const MAX_TITLE_CHARS: usize = 200;

/// How often the OIDC provider's keys are fetched again, unless its JWKS response gives a
/// `max-age`.
const OIDC_KEY_REFRESH: Duration = Duration::from_mins(5);

/// A transaction in which row-level security sees only `tenant`'s rows. Axa sets
/// `app.tenant` bound, for the transaction only, so a pooled connection never carries
/// one tenant into the next request.
async fn in_tenant(pool: &Pool, tenant: &Tenant) -> Result<Transaction<'static, Postgres>> {
    Ok(postgres_sqlx::begin_with(pool, &[("app.tenant", tenant.as_str())]).await?)
}

/// A todo, as the API sends it. The tenant is not sent: the caller knows it.
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Todo {
    id: i64,
    title: String,
    completed: bool,
}

impl From<(i64, String, bool)> for Todo {
    fn from((id, title, completed): (i64, String, bool)) -> Self {
        Self {
            id,
            title,
            completed,
        }
    }
}

/// A new todo. A tenant in the body would be ignored, so there is no field for one.
#[derive(Deserialize)]
struct NewTodo {
    title: String,
}

/// A change to a todo. A missing field is left as it is.
#[derive(Deserialize)]
struct TodoChange {
    title: Option<String>,
    completed: Option<bool>,
}

/// A title, trimmed, refused when blank or too long.
fn checked_title(title: &str) -> Result<String> {
    let title = title.trim();
    if title.is_empty() {
        return bad_request("title is blank");
    }
    if title.chars().count() > MAX_TITLE_CHARS {
        return bad_request("title is longer than 200 characters");
    }
    Ok(title.to_string())
}

async fn list(State(ctx): State<AppContext>, tenant: Tenant) -> Result<Response> {
    let mut tx = in_tenant(&ctx.db, &tenant).await?;
    let rows: Vec<(i64, String, bool)> = sqlx::query_as(
        "SELECT id, title, completed FROM todos WHERE tenant_id = $1 ORDER BY id LIMIT 100",
    )
    .bind(tenant.as_str())
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    format::json(rows.into_iter().map(Todo::from).collect::<Vec<_>>())
}

async fn create(
    State(ctx): State<AppContext>,
    tenant: Tenant,
    AuthUser(claims): AuthUser,
    Json(todo): Json<NewTodo>,
) -> Result<Response> {
    let title = checked_title(&todo.title)?;
    let mut tx = in_tenant(&ctx.db, &tenant).await?;
    let row: (i64, String, bool) = sqlx::query_as(
        "INSERT INTO todos (tenant_id, title) VALUES ($1, $2) RETURNING id, title, completed",
    )
    .bind(tenant.as_str())
    .bind(&title)
    .fetch_one(&mut *tx)
    .await?;
    let detail = json!({ "title": title });
    let subject = format!("todo/{}", row.0);
    AuditLog::new()
        .append(
            &mut tx,
            &NewEntry {
                scope: tenant.as_str(),
                actor: &claims.sub,
                action: "todo.create",
                subject: &subject,
                detail: &detail,
                at_micros: None,
            },
        )
        .await?;
    tx.commit().await?;
    format::json(Todo::from(row))
}

/// Another tenant's todo is `404`, as a missing one is, so that a caller cannot learn
/// which ids other tenants hold.
async fn show(
    State(ctx): State<AppContext>,
    tenant: Tenant,
    Path(id): Path<i64>,
) -> Result<Response> {
    let mut tx = in_tenant(&ctx.db, &tenant).await?;
    let row: Option<(i64, String, bool)> =
        sqlx::query_as("SELECT id, title, completed FROM todos WHERE tenant_id = $1 AND id = $2")
            .bind(tenant.as_str())
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    tx.commit().await?;
    row.map_or_else(not_found, |row| format::json(Todo::from(row)))
}

async fn update(
    State(ctx): State<AppContext>,
    tenant: Tenant,
    AuthUser(claims): AuthUser,
    Path(id): Path<i64>,
    Json(change): Json<TodoChange>,
) -> Result<Response> {
    let title = change.title.as_deref().map(checked_title).transpose()?;
    let mut tx = in_tenant(&ctx.db, &tenant).await?;
    let row: Option<(i64, String, bool)> = sqlx::query_as(
        "UPDATE todos SET title = COALESCE($3, title), completed = COALESCE($4, completed)
         WHERE tenant_id = $1 AND id = $2 RETURNING id, title, completed",
    )
    .bind(tenant.as_str())
    .bind(id)
    .bind(&title)
    .bind(change.completed)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some((updated_id, ref updated_title, completed)) = row {
        let detail = json!({ "title": updated_title, "completed": completed });
        let subject = format!("todo/{updated_id}");
        AuditLog::new()
            .append(
                &mut tx,
                &NewEntry {
                    scope: tenant.as_str(),
                    actor: &claims.sub,
                    action: "todo.update",
                    subject: &subject,
                    detail: &detail,
                    at_micros: None,
                },
            )
            .await?;
    }
    tx.commit().await?;
    row.map_or_else(not_found, |row| format::json(Todo::from(row)))
}

async fn remove(
    State(ctx): State<AppContext>,
    tenant: Tenant,
    AuthUser(claims): AuthUser,
    Path(id): Path<i64>,
) -> Result<Response> {
    let mut tx = in_tenant(&ctx.db, &tenant).await?;
    let deleted = sqlx::query("DELETE FROM todos WHERE tenant_id = $1 AND id = $2")
        .bind(tenant.as_str())
        .bind(id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if deleted > 0 {
        let detail = json!({});
        let subject = format!("todo/{id}");
        AuditLog::new()
            .append(
                &mut tx,
                &NewEntry {
                    scope: tenant.as_str(),
                    actor: &claims.sub,
                    action: "todo.delete",
                    subject: &subject,
                    detail: &detail,
                    at_micros: None,
                },
            )
            .await?;
    }
    tx.commit().await?;
    if deleted == 0 {
        return not_found();
    }
    format::empty()
}

/// The service's routes, with the health routes Axa adds.
fn routes() -> AppRoutes {
    AppRoutes::with_default_routes().add_route(
        Routes::new()
            .prefix("/api/todos")
            .add("/", get(list).post(create))
            .add("/{id}", get(show).patch(update).delete(remove)),
    )
}

/// A limit of `limit` a minute for each tenant and class of request, reads or writes.
/// It keys on the tenant the guard verified, so a caller cannot buy a fresh limit by
/// naming another, and a request with no tenant is left for the guard and the handler
/// to refuse.
fn per_tenant(limit: NonZeroU32) -> Keyed<(Tenant, &'static str)> {
    let minute = NonZeroU32::new(60).unwrap_or(NonZeroU32::MIN);
    Limiter::new(limit, minute).key(|request: &Request| {
        let tenant = Tenant::from_extensions(request.extensions()).ok()?;
        let class = if request.method().is_safe() {
            "read"
        } else {
            "write"
        };
        Some((tenant, class))
    })
}

/// The routes behind `guard`, inside Axa's standard middleware, so that a refusal has
/// a request id and the security headers. The limit per tenant sits inside the guard,
/// where the tenant is known.
fn app(ctx: AppContext, guard: Guard, limit: NonZeroU32) -> Result<axum::Router> {
    let http = ctx.config.http.clone();
    let router = routes()
        .into_router(ctx)
        .layer(axum::middleware::from_fn_with_state(
            per_tenant(limit),
            by_key,
        ))
        .layer(axum::middleware::from_fn_with_state(
            Arc::new(guard),
            paseto::middleware,
        ));
    middleware::apply(router, &http)
}

/// A verifier for the OIDC provider that `settings` names, whose keys are fetched again
/// every `refresh` until `stopped` says to stop, or its sender is dropped.
async fn oidc_verifier(
    settings: OidcSettings,
    refresh: Duration,
    stopped: watch::Receiver<bool>,
) -> Result<Arc<OidcVerifier>> {
    let oidc = Arc::new(OidcVerifier::discover(settings).await?);
    // `verify` fetches only for a `kid` it does not hold, so without this a key the
    // provider withdraws would stay trusted. The task is left to run on its own.
    drop(oidc.spawn_refresh(refresh, stopped));
    Ok(oidc)
}

/// A guard that verifies PASETO tokens against `PASETO_KEYS_FILE` (for `PASETO_ISSUER`
/// and `PASETO_AUDIENCE`) and, when `MULTI_TENANT_OIDC_ISSUER` is configured, also
/// verifies OIDC JWT bearer tokens under the same default ABAC policy and `Tenant`
/// extractor. The OIDC provider's keys are fetched again until `stopped` says to stop.
async fn guard_from_env(stopped: watch::Receiver<bool>) -> Result<Guard> {
    let variable =
        |name: &str| std::env::var(name).map_err(|_| Error::string(&format!("{name} must be set")));
    let keys = std::fs::read_to_string(variable("PASETO_KEYS_FILE")?)?;
    let keys: serde_json::Value = serde_json::from_str(&keys)?;
    let verifier = Verifier::from_paseto_keys_value(
        &keys,
        &variable("PASETO_ISSUER")?,
        &variable("PASETO_AUDIENCE")?,
    )
    .map_err(Error::wrap)?;
    let mut guard = Guard::new(
        GuardConfig::new("todo"),
        Arc::new(ReloadableVerifier::new(verifier)),
        Arc::new(ReloadablePolicy::new(Policy::default_policy())),
    );
    if let Some(oidc_settings) = OidcSettings::from_env("MULTI_TENANT")? {
        let oidc = oidc_verifier(oidc_settings, OIDC_KEY_REFRESH, stopped).await?;
        guard = guard.with_verifier(oidc);
    }
    Ok(guard)
}

/// The settings for `environment`, with a database named `multi_tenant`.
fn config(environment: &Environment) -> Result<Config> {
    let defaults = Defaults {
        database: "multi_tenant",
        ..Defaults::default()
    };
    Config::from_env(environment, &defaults)
}

/// The migrations in `migrations/`.
async fn migrator() -> Result<Migrator> {
    let directory = FilePath::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    Migrator::new(directory).await.map_err(Error::wrap)
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    // A refused start is written as its message alone, for whoever operates the service.
    axa::cli::exit_code(run().await)
}

/// Read the settings, build the router, and serve until told to stop.
async fn run() -> Result<()> {
    let environment = Environment::from_env();
    let config = config(&environment)?;
    logger::init("multi_tenant", &config.logger);
    // Held until the server returns: dropping it ends the refresh of the OIDC keys.
    let (_stop_refresh, refresh_stopped) = watch::channel(false);
    let guard = guard_from_env(refresh_stopped).await?;

    let pool = axa::db::connect(&config.database).await?;
    if config.database.auto_migrate {
        postgres_sqlx::migrate(&pool, &migrator().await?)
            .await
            .map_err(Error::wrap)?;
        AuditLog::new().setup(&pool).await?;
    }

    // Refuse to serve, in production, where RLS or transaction-local settings do not hold.
    axa::db::require_row_security(&pool, &["todos"], &environment).await?;

    let server_config = config.server.clone();
    let ctx = AppContext::new(environment, pool, config);
    let router = app(ctx, guard, TENANT_REQUESTS_PER_MINUTE)?;
    server::serve(router, &server_config).await
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, sync::Mutex};

    use axa::{
        oidc::jsonwebtoken::{self, Algorithm, EncodingKey, Header, jwk::JwkSet},
        paseto::authentication_verifier::Claims,
    };

    use super::*;
    use axa_test::paseto::TestKeys;
    use axum::{
        body::Body,
        http::{Request, StatusCode, header},
    };
    use serde_json::{Value, json};
    use tower::ServiceExt;

    const ISSUER: &str = "authentication-service";
    const AUDIENCE: &str = "multi-tenant";

    /// A token for a caller with `attrs`, an object of lists, signed under Axa's test
    /// key as the auth service would sign it.
    fn token(attrs: &Value) -> String {
        let mut token = TestKeys::new().token(ISSUER, AUDIENCE);
        for (name, values) in attrs.as_object().unwrap() {
            let values = values
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap());
            token = token.attr(name, values);
        }
        token.sign()
    }

    fn guard() -> Guard {
        Guard::new(
            GuardConfig::new("todo"),
            Arc::new(ReloadableVerifier::new(
                TestKeys::new().verifier(ISSUER, AUDIENCE),
            )),
            Arc::new(ReloadablePolicy::new(Policy::default_policy())),
        )
    }

    fn test_app(pool: Pool) -> axum::Router {
        limited_app(pool, TENANT_REQUESTS_PER_MINUTE)
    }

    fn limited_app(pool: Pool, limit: NonZeroU32) -> axum::Router {
        let config = config(&Environment::Test).unwrap();
        app(
            AppContext::new(Environment::Test, pool, config),
            guard(),
            limit,
        )
        .unwrap()
    }

    /// Keep accidental acquisitions in offline tests well below the rate limit window.
    fn unused_pool() -> Pool {
        sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(100))
            .connect_lazy("postgres://localhost/unused")
            .unwrap()
    }

    async fn send(
        app: &axum::Router,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<&str>,
    ) -> (StatusCode, String) {
        let mut request = Request::builder().method(method).uri(path);
        if let Some(token) = token {
            request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        if body.is_some() {
            request = request.header(header::CONTENT_TYPE, "application/json");
        }
        let request = request
            .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, String::from_utf8(bytes.to_vec()).unwrap())
    }

    fn claims_with(attrs: &[(&str, &[&str])]) -> Claims {
        let attrs: BTreeMap<String, Vec<String>> = attrs
            .iter()
            .map(|(key, values)| {
                (
                    (*key).to_string(),
                    values.iter().map(ToString::to_string).collect(),
                )
            })
            .collect();
        serde_json::from_value(json!({
            "sub": "s", "email": "e", "name": "n", "iss": ISSUER, "aud": AUDIENCE,
            "exp": 0, "iat": 0, "sid": "x", "attrs": attrs,
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn a_caller_with_no_token_or_no_tenant_is_refused_before_the_database() {
        let app = test_app(unused_pool());
        let (status, _) = send(&app, "GET", "/api/todos", None, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        let no_tenant = token(&json!({ "access": ["write"] }));
        let (status, body) = send(&app, "GET", "/api/todos", Some(&no_tenant), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(body.contains("no_tenant"), "{body}");

        let two = token(&json!({ "tenant": ["acme", "globex"] }));
        let (status, _) = send(&app, "GET", "/api/todos", Some(&two), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn one_tenant_using_up_its_limit_leaves_the_others_theirs() {
        // An admitted request reaches the closed pool and gets 503 immediately,
        // even on a machine with Postgres listening on the default port.
        let pool = unused_pool();
        pool.close().await;
        let app = limited_app(pool, NonZeroU32::new(2).unwrap());
        let acme = token(&json!({ "tenant": ["acme"] }));
        let globex = token(&json!({ "tenant": ["globex"] }));
        for _ in 0..2 {
            let (status, _) = send(&app, "GET", "/api/todos", Some(&acme), None).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        }
        let (status, body) = send(&app, "GET", "/api/todos", Some(&acme), None).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");

        let (status, _) = send(&app, "GET", "/api/todos", Some(&globex), None).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        // A caller with no tenant is not counted, and is refused as before.
        let none = token(&json!({}));
        for _ in 0..3 {
            let (status, _) = send(&app, "GET", "/api/todos", Some(&none), None).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
        }
    }

    #[tokio::test]
    async fn the_policy_decides_writes_before_the_tenant_is_asked() {
        let app = test_app(unused_pool());
        let reader = token(&json!({ "tenant": ["acme"] }));
        let body = Some(r#"{"title":"Milk"}"#);
        let (status, _) = send(&app, "POST", "/api/todos", Some(&reader), body).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = send(&app, "DELETE", "/api/todos/1", Some(&reader), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    /// Who may call an operation.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Access {
        /// Anyone, with no token.
        Public,
        /// Any verified caller.
        Read,
        /// A caller with `access=write`, or more.
        Write,
        /// A caller with `access=admin`.
        Admin,
    }

    /// Every operation the service has, and who may call it, written by hand and
    /// reviewed. `HEAD` has no row: Axum answers it wherever `GET` is, and the tests
    /// hold it to `GET`'s access.
    const OPERATIONS: &[(&str, &str, Access)] = &[
        ("GET", "/_health/live", Access::Public),
        ("GET", "/_health/ready", Access::Public),
        ("GET", "/_health/startup", Access::Public),
        ("GET", "/api/todos", Access::Read),
        ("POST", "/api/todos", Access::Write),
        ("GET", "/api/todos/{id}", Access::Read),
        ("PATCH", "/api/todos/{id}", Access::Write),
        ("DELETE", "/api/todos/{id}", Access::Admin),
    ];

    /// How `table` and the routes in `mounted` differ, each way, and each route that
    /// takes any method, which no row can describe.
    fn differences(table: &[(&str, &str, Access)], mounted: &[(String, String)]) -> Vec<String> {
        let is_row = |method: &str, path: &str| {
            table
                .iter()
                .any(|(row_method, row_path, _)| (*row_method, *row_path) == (method, path))
        };
        let is_mounted = |method: &str, path: &str| {
            mounted.iter().any(|(its_method, its_path)| {
                (its_method.as_str(), its_path.as_str()) == (method, path)
            })
        };
        let mut found = Vec::new();
        for (method, path) in mounted {
            if method == "ANY" {
                found.push(format!("{path} takes any method: name each one"));
            } else if !is_row(method, path) {
                found.push(format!("{method} {path} is mounted and has no row"));
            }
        }
        for (method, path, _) in table {
            if !is_mounted(method, path) {
                found.push(format!("{method} {path} has a row and is not mounted"));
            }
        }
        found
    }

    #[test]
    fn every_operation_has_a_reviewed_row_and_every_row_an_operation() {
        let mounted = routes().mounted();
        assert_eq!(differences(OPERATIONS, &mounted), Vec::<String>::new());

        // The comparison itself: a missing row, a stale row, and a route for any method.
        assert_eq!(
            differences(&OPERATIONS[..OPERATIONS.len() - 1], &mounted),
            ["DELETE /api/todos/{id} is mounted and has no row"]
        );
        let mut stale = OPERATIONS.to_vec();
        stale.push(("PUT", "/api/todos/{id}", Access::Write));
        assert_eq!(
            differences(&stale, &mounted),
            ["PUT /api/todos/{id} has a row and is not mounted"]
        );
        let catch_all = routes()
            .add_route(Routes::new().add("/api/catch-all", axum::routing::any(list)))
            .mounted();
        assert_eq!(
            differences(OPERATIONS, &catch_all),
            ["/api/catch-all takes any method: name each one"]
        );
    }

    /// Every operation as every kind of caller, through the assembled app. The callers
    /// have no tenant, so one the policy lets through is refused by the handler, as
    /// `no_tenant`, before the database: which refusal it was says how far it got.
    #[tokio::test]
    async fn every_operation_is_open_to_the_callers_its_row_names_and_no_others() {
        let app = test_app(unused_pool());
        let reader = token(&json!({}));
        let writer = token(&json!({ "access": ["write"] }));
        let admin = token(&json!({ "access": ["admin"] }));
        for (method, template, access) in OPERATIONS {
            let path = template.replace("{id}", "1");
            let body = matches!(*method, "POST" | "PATCH").then_some(r#"{"title":"Milk"}"#);
            let name = format!("{method} {template}");

            let (anonymous, _) = send(&app, method, &path, None, body).await;
            if *access == Access::Public {
                assert_ne!(anonymous, StatusCode::UNAUTHORIZED, "{name}");
                assert_ne!(anonymous, StatusCode::FORBIDDEN, "{name}");
                continue;
            }
            assert_eq!(anonymous, StatusCode::UNAUTHORIZED, "{name}");

            for (caller, token, allowed) in [
                ("reader", &reader, *access == Access::Read),
                ("writer", &writer, *access != Access::Admin),
                ("admin", &admin, true),
            ] {
                let (status, answer) = send(&app, method, &path, Some(token), body).await;
                assert_eq!(status, StatusCode::FORBIDDEN, "{name} as {caller}");
                assert_eq!(
                    answer.contains("no_tenant"),
                    allowed,
                    "{name} as {caller}: {answer}"
                );
            }

            // `HEAD` is mounted with `GET`, and is no way round its access.
            if *method == "GET" {
                let (status, _) = send(&app, "HEAD", &path, None, None).await;
                assert_eq!(status, StatusCode::UNAUTHORIZED, "HEAD {template}");
                let (status, _) = send(&app, "HEAD", &path, Some(&reader), None).await;
                assert_eq!(status, StatusCode::FORBIDDEN, "HEAD {template}");
            }
        }
    }

    /// Against a real Postgres, on a database this test may wipe, as a role that is
    /// not a superuser and has no `BYPASSRLS`, so that row-level security applies:
    ///
    /// ```sh
    /// AXA_TEST_DB_URL=postgres://... cargo test -- --ignored
    /// ```
    #[tokio::test]
    #[ignore = "needs AXA_TEST_DB_URL"]
    async fn one_tenant_never_sees_or_changes_another_tenants_todos() {
        let url = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect(&url)
            .await
            .unwrap();
        sqlx::query("DROP TABLE IF EXISTS todos, _sqlx_migrations, axa_audit_log")
            .execute(&pool)
            .await
            .unwrap();
        postgres_sqlx::migrate(&pool, &migrator().await.unwrap())
            .await
            .unwrap();
        AuditLog::new().setup(&pool).await.unwrap();
        let app = test_app(pool.clone());
        let acme = token(&json!({ "tenant": ["acme"], "access": ["admin"] }));
        let globex = token(&json!({ "tenant": ["globex"], "access": ["admin"] }));

        let body = Some(r#"{"title":"Acme's secret plan"}"#);
        let (status, created) = send(&app, "POST", "/api/todos", Some(&acme), body).await;
        assert_eq!(status, StatusCode::OK);
        let todo: Todo = serde_json::from_str(&created).unwrap();
        let path = format!("/api/todos/{}", todo.id);

        // A list with a row of its own shows that the other tenant's is left out, and
        // not that the list is always empty.
        let own = Some(r#"{"title":"Globex's own"}"#);
        let (status, _) = send(&app, "POST", "/api/todos", Some(&globex), own).await;
        assert_eq!(status, StatusCode::OK);
        let (status, listed) = send(&app, "GET", "/api/todos", Some(&globex), None).await;
        assert_eq!(status, StatusCode::OK);
        let listed: Vec<Todo> = serde_json::from_str(&listed).unwrap();
        let titles: Vec<&str> = listed.iter().map(|todo| todo.title.as_str()).collect();
        assert_eq!(titles, ["Globex's own"]);

        for (method, body) in [
            ("GET", None),
            ("HEAD", None),
            ("PATCH", Some(r#"{"title":"Taken","completed":true}"#)),
            ("DELETE", None),
        ] {
            let (status, _) = send(&app, method, &path, Some(&globex), body).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method}");
        }

        // A refused write changed nothing: not as the owner reads it, nor in the table.
        let (status, kept) = send(&app, "GET", &path, Some(&acme), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(serde_json::from_str::<Todo>(&kept).unwrap(), todo);
        let acme_tenant =
            Tenant::from_claims(&claims_with(&[("tenant", &["acme"])]), "tenant").unwrap();
        let mut tx = in_tenant(&pool, &acme_tenant).await.unwrap();
        let stored: Vec<(i64, String, bool)> =
            sqlx::query_as("SELECT id, title, completed FROM todos")
                .fetch_all(&mut *tx)
                .await
                .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(stored, [(todo.id, "Acme's secret plan".to_string(), false)]);

        // The second fence: a query that forgets the filter still sees no other
        // tenant's rows.
        let globex_tenant =
            Tenant::from_claims(&claims_with(&[("tenant", &["globex"])]), "tenant").unwrap();
        let mut tx = in_tenant(&pool, &globex_tenant).await.unwrap();
        let seen: Vec<(String,)> = sqlx::query_as("SELECT title FROM todos")
            .fetch_all(&mut *tx)
            .await
            .unwrap();
        assert_eq!(
            seen,
            [("Globex's own".to_string(),)],
            "row-level security does not apply to this role"
        );

        // Per-tenant hash-chained audit logs committed inside the same transactions verify cleanly.
        let mut conn = pool.acquire().await.unwrap();
        for (scope, expected_entries) in [("acme", 1_u64), ("globex", 1_u64)] {
            let report = AuditLog::new()
                .verify_scope(&mut conn, scope, None)
                .await
                .unwrap();
            assert!(report.verified, "{scope}: {report:?}");
            assert_eq!(report.entries_checked, expected_entries, "{scope}");
        }
    }

    /// A throwaway P-256 key, standing in for an OIDC provider's.
    const EC_DER: &[u8] = &[
        0x30, 0x81, 0x87, 0x02, 0x01, 0x00, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d,
        0x02, 0x01, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x04, 0x6d, 0x30,
        0x6b, 0x02, 0x01, 0x01, 0x04, 0x20, 0x9b, 0xab, 0xa9, 0x80, 0xaa, 0x6b, 0x11, 0xda, 0x2c,
        0xa4, 0xcc, 0x79, 0x15, 0x43, 0x2d, 0x17, 0x6b, 0xf1, 0x76, 0x5b, 0x15, 0xdd, 0xc1, 0x46,
        0x7e, 0x79, 0xfe, 0x7c, 0xdb, 0xc2, 0xa0, 0xfd, 0xa1, 0x44, 0x03, 0x42, 0x00, 0x04, 0x62,
        0x7c, 0x1e, 0x0b, 0x2a, 0x00, 0x3c, 0xec, 0xe8, 0x88, 0x5f, 0x19, 0x94, 0x6d, 0x98, 0x49,
        0xcf, 0xb6, 0x2e, 0x09, 0xc0, 0xa6, 0x19, 0xcf, 0xe0, 0xb4, 0x88, 0x53, 0xca, 0x5f, 0x82,
        0x64, 0x94, 0x4d, 0xbc, 0x80, 0x3a, 0x2c, 0xb6, 0xf7, 0x3d, 0xf2, 0x87, 0x15, 0xb5, 0xc3,
        0xb6, 0xbd, 0xdf, 0xa1, 0x53, 0xaa, 0x5a, 0xc6, 0xee, 0x9d, 0xc8, 0x1c, 0x31, 0x79, 0xbe,
        0xfe, 0xf7, 0x7b,
    ];

    /// The public half of [`EC_DER`], as a provider publishes it, under `kid`.
    fn oidc_key_set(kid: &str) -> Value {
        json!({ "keys": [{
            "kty": "EC", "crv": "P-256", "kid": kid, "use": "sig", "alg": "ES256",
            "x": "YnweCyoAPOzoiF8ZlG2YSc-2LgnAphnP4LSIU8pfgmQ",
            "y": "lE28gDostvc98ocVtcO2vd-hU6paxu6dyBwxeb7-93s",
        }] })
    }

    /// An access token from `issuer` with the role `acme-reader`, signed as `k1`.
    fn oidc_token(issuer: &str) -> String {
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some("k1".to_string());
        jsonwebtoken::encode(
            &header,
            &json!({
                "sub": "u-oidc", "email": "u@example.org", "email_verified": true,
                "iss": issuer, "aud": AUDIENCE,
                "exp": 4_102_444_800_i64, "roles": ["acme-reader"],
            }),
            &EncodingKey::from_ec_der(EC_DER),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn oidc_tokens_share_the_same_guard_policy_and_tenant_extractor() {
        let jwks: JwkSet = serde_json::from_value(oidc_key_set("k1")).unwrap();
        let mut oidc_cfg =
            OidcSettings::new("https://id.example.org/oidc", vec![AUDIENCE.to_string()]).unwrap();
        oidc_cfg.role_map.insert(
            "acme-reader".to_string(),
            BTreeMap::from([("tenant".into(), vec!["acme".into()])]),
        );
        let oidc = Arc::new(OidcVerifier::with_keys(oidc_cfg, jwks).unwrap());
        let pool = unused_pool();
        pool.close().await;
        let cfg = config(&Environment::Test).unwrap();
        let router = app(
            AppContext::new(Environment::Test, pool, cfg),
            guard().with_verifier(oidc),
            TENANT_REQUESTS_PER_MINUTE,
        )
        .unwrap();

        let jwt = oidc_token("https://id.example.org/oidc");

        // Reader reaches the closed pool (503) on GET, and is denied (403) on POST by ABAC.
        let (get_status, _) = send(&router, "GET", "/api/todos", Some(&jwt), None).await;
        assert_eq!(get_status, StatusCode::SERVICE_UNAVAILABLE);
        let (post_status, _) = send(
            &router,
            "POST",
            "/api/todos",
            Some(&jwt),
            Some(r#"{"title":"Denied"}"#),
        )
        .await;
        assert_eq!(post_status, StatusCode::FORBIDDEN);
    }
    #[tokio::test]
    async fn a_key_the_oidc_provider_withdraws_stops_being_accepted() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let issuer = format!("http://{}", listener.local_addr().unwrap());
        let discovery = json!({ "issuer": issuer, "jwks_uri": format!("{issuer}/jwks") });
        let published = Arc::new(Mutex::new(oidc_key_set("k1")));
        let provider = axum::Router::new()
            .route(
                "/.well-known/openid-configuration",
                axum::routing::get(move || std::future::ready(axum::Json(discovery))),
            )
            .route(
                "/jwks",
                axum::routing::get({
                    let published = Arc::clone(&published);
                    move || {
                        let keys = published.lock().unwrap().clone();
                        std::future::ready(axum::Json(keys))
                    }
                }),
            );
        tokio::spawn(async move { axum::serve(listener, provider).await });

        let settings = OidcSettings::new(&issuer, vec![AUDIENCE.to_string()]).unwrap();
        let (_stop, stopped) = watch::channel(false);
        let oidc = oidc_verifier(settings, Duration::from_millis(50), stopped)
            .await
            .unwrap();
        let jwt = oidc_token(&issuer);
        oidc.verify(&jwt).await.unwrap();

        // The provider withdraws `k1`. No request names a key the verifier lacks, so only
        // fetching again can find that out.
        *published.lock().unwrap() = oidc_key_set("k2");
        tokio::time::timeout(Duration::from_secs(10), async {
            while oidc.verify(&jwt).await.is_ok() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the withdrawn key was still accepted after 10 seconds");
    }
}
