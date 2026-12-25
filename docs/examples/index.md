# Examples and Recipes

Patterns for common tasks with axa. Each Rust example here was compiled against axa
0.28.1, apart from the one marked as not compiled, and the tests among them were run. The services in
[`examples/`](../../examples) are built and tested in CI, and are the fuller reference.

Three things apply to every example:

- `AppContext::new` takes the `Config`, so an example clones `config.server` first and
  passes that to `server::serve`.
- An example with no database sets `database: ""` in `Defaults` and passes `()` as the
  database. It builds only with no database feature on, because a database feature
  makes `AppContext::db` that database's pool.
- The examples use `serde`, `serde_json`, `tokio`, and `axum` beside `axa`. Add them to
  `Cargo.toml`, as [`examples/basic-service`](../../examples/basic-service) does.

---

## Table of Contents

1. [Basic Patterns](#basic-patterns)
2. [Configuration Patterns](#configuration-patterns)
3. [Database Patterns](#database-patterns)
4. [Authentication Patterns](#authentication-patterns)
5. [Error Handling Patterns](#error-handling-patterns)
6. [Middleware Patterns](#middleware-patterns)
7. [Testing Patterns](#testing-patterns)
8. [Production Patterns](#production-patterns)
9. [Upload and Download Patterns](#upload-and-download-patterns)
10. [Webhook and Outbound Request Patterns](#webhook-and-outbound-request-patterns)
11. [Tenant Patterns](#tenant-patterns)

---

## Basic Patterns

### Minimal Service

The smallest axa service, with one route and the three health routes:

```rust
use axa::{Environment, config::{Config, Defaults}, logger, prelude::*, server};

async fn hello() -> Result<Response> {
    format::json(serde_json::json!({"hello": "world"}))
}

#[tokio::main]
async fn main() -> Result<()> {
    let environment = Environment::from_env();
    // An empty database name means the service has no database.
    let defaults = Defaults {
        database: "",
        ..Defaults::default()
    };
    let config = Config::from_env(&environment, &defaults)?;
    logger::init("my_service", &config.logger);

    // The context takes the config, so keep the server settings first.
    let server_config = config.server.clone();
    let ctx = AppContext::new(environment, (), config);
    let router = AppRoutes::with_default_routes()
        .add_route(Routes::new().prefix("/api").add("/hello", get(hello)))
        .into_app(ctx)?;

    server::serve(router, &server_config).await
}
```

---

### Service with Database

With the `postgres-sqlx` feature, `AppContext::db` is the sqlx pool, and
`/_health/ready` asks the database without a check of your own:

<!-- listing: postgres-sqlx -->
```rust
use axa::{Environment, config::{Config, Defaults}, db, logger, prelude::*, server};
use axa::postgres_sqlx::sqlx;

async fn count_users(State(ctx): State<AppContext>) -> Result<Response> {
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM users")
        .fetch_one(&ctx.db)
        .await?;
    format::json(serde_json::json!({ "users": count }))
}

#[tokio::main]
async fn main() -> Result<()> {
    let environment = Environment::from_env();
    let defaults = Defaults {
        database: "my_service", // The database name stem
        ..Defaults::default()
    };
    let config = Config::from_env(&environment, &defaults)?;
    logger::init("my_service", &config.logger);

    // Connect to the database
    let pool = db::connect(&config.database).await?;
    let server_config = config.server.clone();
    let ctx = AppContext::new(environment, pool, config);

    let router = AppRoutes::with_default_routes()
        .add_route(Routes::new().prefix("/api").add("/users/count", get(count_users)))
        .into_app(ctx)?;

    server::serve(router, &server_config).await
}
```

**Database URL in development**, when `DB_URL` is unset:
`postgres://postgres:postgres@localhost:5432/my_service_development`. Production has no
default, so a missing `DB_URL` stops the boot.

---

### Service with Custom State

The second argument of `AppContext::new` is the database, not a place for a service's
own state. Put a value of your own in `ctx.shared_store`, which holds one value for each
type, and read it in a handler with the `SharedStore` extractor:

```rust
use axa::{Environment, config::{Config, Defaults}, logger, prelude::*, server};

#[derive(Clone)]
struct AppInfo {
    app_name: String,
    version: String,
}

async fn info(SharedStore(info): SharedStore<AppInfo>) -> Result<Response> {
    format::json(serde_json::json!({
        "app": info.app_name,
        "version": info.version
    }))
}

#[tokio::main]
async fn main() -> Result<()> {
    let environment = Environment::from_env();
    let defaults = Defaults {
        database: "",
        ..Defaults::default()
    };
    let config = Config::from_env(&environment, &defaults)?;
    logger::init("my_service", &config.logger);

    let server_config = config.server.clone();
    let ctx = AppContext::new(environment, (), config);
    ctx.shared_store.insert(AppInfo {
        app_name: "My Service".to_string(),
        version: "1.0.0".to_string(),
    });

    let router = AppRoutes::with_default_routes()
        .add_route(Routes::new().prefix("/api").add("/info", get(info)))
        .into_app(ctx)?;

    server::serve(router, &server_config).await
}
```

A handler that asks for a type nobody inserted answers `500`.

---

## Configuration Patterns

### Custom Defaults

`Defaults` has more fields than a service usually sets, so end the list with
`..Defaults::default()`:

```rust
use axa::config::{Config, Defaults, MB};
use axa::Environment;

fn main() -> axa::Result<()> {
    let defaults = Defaults {
        database: "my_app",
        port: 3000,                  // When PORT is unset
        production_port: Some(8080), // When PORT is unset in production
        body_limit: 10 * MB,         // 10 MB
        max_connections: 50,         // Pool size outside production
        connect_timeout: 10_000,     // 10 seconds, in milliseconds
        idle_timeout: 300_000,       // 5 minutes, in milliseconds
        auto_migrate: false,         // Do not migrate at boot outside production
        ..Defaults::default()
    };

    let environment = Environment::from_env();
    let config = Config::from_env(&environment, &defaults)?;
    assert_eq!(config.http.body_limit, 10 * MB);

    Ok(())
}
```

Production never migrates at boot unless `DB_AUTO_MIGRATE` says so, and its pool size is
20 unless `DB_MAX_CONNECTIONS` says otherwise, whatever `Defaults` holds.

---

### Environment-Specific Configuration

axa already chooses production's values where they differ: compression, HSTS, and a
60 second request timeout are on, CORS allows no origin, and the binding is `0.0.0.0`.
A service states only what it wants to differ from that. `is_production_like` is true for
every environment except `development` and `test`:

```rust
use axa::{Environment, config::{Config, Defaults}};

fn main() -> axa::Result<()> {
    let environment = Environment::from_env();

    let defaults = Defaults {
        database: "my_app",
        port: 3000,
        production_port: Some(8080),
        // A number here holds in every environment. None keeps axa's choice.
        request_timeout_seconds: Some(30),
        ..Defaults::default()
    };
    let config = Config::from_env(&environment, &defaults)?;

    if environment.is_production_like() {
        assert!(config.http.hsts);
    }
    Ok(())
}
```

---

### Testing Configuration

`Config::from_lookup` reads settings through a closure, so a test sets no process
variables:

```rust
use axa::{Environment, config::{Config, Defaults}};

#[test]
fn test_config_parsing() {
    let environment = Environment::Development;

    let config = Config::from_lookup(
        &environment,
        &Defaults::default(),
        |name| match name {
            "PORT" => Some("8080".to_string()),
            "DB_URL" => Some("postgres://localhost/test".to_string()),
            _ => None,
        },
    ).unwrap();

    assert_eq!(config.server.port, 8080);
    assert_eq!(config.database.uri, "postgres://localhost/test");
}
```

---

### Reading Your Own Settings

`config::Settings` reads a service's own variables with Axa's rules, so a typo stops a
production boot rather than being ignored, and a secret may come from a file:

```rust
use axa::{Environment, config::Settings};

let environment = Environment::Development;
let settings = Settings::from_lookup(&environment, |name| match name {
    "UPSTREAM_URL" => Some("https://upstream.example".to_string()),
    "UPSTREAM_RETRIES" => Some("5".to_string()),
    _ => None,
});
let upstream = settings.required("UPSTREAM_URL");
let retries: u32 = settings.parsed("UPSTREAM_RETRIES", 3);
// `UPSTREAM_TOKEN`, or the file `UPSTREAM_TOKEN_FILE` names. Both set is a problem.
let token = settings.secret("UPSTREAM_TOKEN");
// Production refuses to boot on any problem; elsewhere they come back as warnings.
let warnings = settings.finish().unwrap();
assert_eq!((retries, token, warnings.len()), (5, None, 0));
assert!(upstream.is_some());
```

In `main`, use `Settings::from_env(&environment)`. `DB_URL` reads the same way, from
`DB_URL_FILE`.

---

## Database Patterns

### Using sqlx

The `postgres-sqlx` feature re-exports sqlx as `axa::postgres_sqlx::sqlx`, so a service
needs no sqlx dependency of its own. That re-export has no derive macros, so these
handlers read rows as tuples. A sqlx error returned with `?` answers `409` or `422` for a
violated constraint, `503` when the database cannot serve for now, and otherwise a
generic `500`:

<!-- listing: postgres-sqlx -->
```rust
use axa::extract::Json;
use axa::postgres_sqlx::sqlx;
use axa::prelude::{AppContext, Response, Result, State, bad_request, format};
use serde::{Deserialize, Serialize};

#[derive(Serialize)]
struct User {
    id: i64,
    name: String,
    email: String,
}

impl From<(i64, String, String)> for User {
    fn from((id, name, email): (i64, String, String)) -> Self {
        Self { id, name, email }
    }
}

#[derive(Deserialize)]
struct NewUser {
    name: String,
    email: String,
}

async fn get_users(State(ctx): State<AppContext>) -> Result<Response> {
    let rows: Vec<(i64, String, String)> =
        sqlx::query_as("SELECT id, name, email FROM users ORDER BY id LIMIT 100")
            .fetch_all(&ctx.db)
            .await?;

    format::json(rows.into_iter().map(User::from).collect::<Vec<_>>())
}

async fn create_user(
    State(ctx): State<AppContext>,
    Json(new): Json<NewUser>,
) -> Result<Response> {
    if new.name.trim().is_empty() {
        return bad_request("name is blank");
    }
    let row: (i64, String, String) = sqlx::query_as(
        "INSERT INTO users (name, email) VALUES ($1, $2) RETURNING id, name, email",
    )
    .bind(new.name)
    .bind(new.email)
    .fetch_one(&ctx.db)
    .await?;

    format::json(User::from(row))
}
```

`axa::extract::Json` answers a body it cannot read as a problem that quotes nothing the
caller sent. See [`examples/todo-api`](../../examples/todo-api) for the whole service.

---

### Database Transactions

A transaction that is dropped without `commit` rolls back, so an early return with `?`
leaves nothing half done:

<!-- listing: postgres-sqlx -->
```rust
use axa::extract::Json;
use axa::postgres_sqlx::sqlx;
use axa::prelude::{AppContext, Response, Result, State, bad_request, format};
use serde::Deserialize;

#[derive(Deserialize)]
struct Transfer {
    from_account: i64,
    to_account: i64,
    /// In the smallest unit of the currency, so that no amount is a float.
    amount: i64,
}

async fn transfer_funds(
    State(ctx): State<AppContext>,
    Json(transfer): Json<Transfer>,
) -> Result<Response> {
    if transfer.amount <= 0 {
        return bad_request("amount must be greater than zero");
    }
    let mut tx = ctx.db.begin().await?;

    // Take from the source account
    sqlx::query("UPDATE accounts SET balance = balance - $1 WHERE id = $2")
        .bind(transfer.amount)
        .bind(transfer.from_account)
        .execute(&mut *tx)
        .await?;

    // Add to the destination account
    sqlx::query("UPDATE accounts SET balance = balance + $1 WHERE id = $2")
        .bind(transfer.amount)
        .bind(transfer.to_account)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;

    format::json(serde_json::json!({"status": "success"}))
}
```

---

### Using SeaORM

With the `postgres-seaorm` feature, `AppContext::db` is a SeaORM `DatabaseConnection`.
The entity derives need `sea-orm` as a dependency of the service too:

<!-- listing: postgres-seaorm -->
```rust
// In your Cargo.toml:
// [dependencies]
// axa = { version = "0.30.0", features = ["postgres-seaorm"] }
// sea-orm = "2.0"
// serde = { version = "1", features = ["derive"] }

use axa::prelude::{AppContext, Response, Result, State, format};
use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, serde::Serialize)]
#[sea_orm(table_name = "users")]
pub struct Model {
    #[sea_orm(primary_key)]
    pub id: i64,
    pub name: String,
    pub email: String,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

async fn get_all_users(State(ctx): State<AppContext>) -> Result<Response> {
    // A SeaORM error returned with `?` answers as a sqlx error does.
    let users = Entity::find().all(&ctx.db).await?;

    format::json(users)
}
```

---

## Authentication Patterns

These use the `paseto` feature. The verifier and policy types come from the
`authentication-verifier` crate, which the service adds beside `axa`:

```toml
[dependencies]
axa = { version = "0.30.0", features = ["paseto"] }
authentication-verifier = "0.10"
```

### Basic Route Protection

A `Guard` refuses every request without a valid token, apart from the three health
routes and the paths its `GuardConfig` lists as public. Add the guard with
`into_app_with`, so that it sits inside the standard middleware and its `401` has a
request id and the security headers:

```rust
use std::sync::Arc;

use axa::paseto::{self, Guard};
use axa::prelude::*;

async fn public_hello() -> Result<Response> {
    format::json(serde_json::json!({"message": "Hello, world!"}))
}

async fn private_hello() -> Result<Response> {
    format::json(serde_json::json!({"message": "Hello, authenticated user!"}))
}

fn app(ctx: AppContext, guard: Guard) -> Result<axum::Router> {
    AppRoutes::with_default_routes()
        .add_route(
            Routes::new()
                .prefix("/api")
                .add("/public", get(public_hello))
                .add("/private", get(private_hello)),
        )
        .into_app_with(ctx, |router| {
            Ok(router.layer(axum::middleware::from_fn_with_state(
                Arc::new(guard),
                paseto::middleware,
            )))
        })
}
```

Use `layer`, not `route_layer`, so that the guard also covers paths that match no route.

---

### Using PASETO Authentication

The guard is built from a config, a verifier holding the issuer's public keys, and a
policy. This one lets anyone read `/api/public`, and under the default policy lets any
verified caller read, a caller with `access=write` write, and a caller with
`access=admin` delete:

```rust
use std::sync::Arc;

use authentication_verifier::{Policy, ReloadablePolicy, ReloadableVerifier, Verifier};
use axa::paseto::{Guard, GuardConfig};
use axa::{Error, Result};

fn guard_from_env() -> Result<Guard> {
    let variable =
        |name: &str| std::env::var(name).map_err(|_| Error::string(&format!("{name} must be set")));
    // The issuer's public key set, as JSON.
    let keys = std::fs::read_to_string(variable("PASETO_KEYS_FILE")?)?;
    let keys: serde_json::Value = serde_json::from_str(&keys)?;
    let verifier = Verifier::from_paseto_keys_value(
        &keys,
        &variable("PASETO_ISSUER")?,
        &variable("PASETO_AUDIENCE")?,
    )
    .map_err(Error::wrap)?;

    Ok(Guard::new(
        // The entity name policies see, and the paths open to anyone.
        GuardConfig::new("my_service").public_path("/api/public"),
        Arc::new(ReloadableVerifier::new(verifier)),
        Arc::new(ReloadablePolicy::new(Policy::default_policy())),
    ))
}
```

Call it in `main` before serving, and pass the guard to `app` above. The variable names
are this example's own. See [`examples/multi-tenant`](../../examples/multi-tenant) for
the whole service, and [key rotation](../../help/key-rotation/index.md) for changing keys.

---

### Extracting Auth User

`AuthUser` holds the verified token's claims. A handler that takes it needs a valid
token even on a public path:

```rust
use axa::paseto::AuthUser;
use axa::prelude::*;

async fn get_current_user(AuthUser(claims): AuthUser) -> Result<Response> {
    format::json(serde_json::json!({
        "user_id": claims.sub,
        "name": claims.name
    }))
}
```

Authorize on `sub`, the caller's stable id, not on the email.

---

### ABAC Policy Example

A policy is a list of rules. Each rule allows or denies some actions when the token's
attributes match, and with no rule matching, reads are allowed and changes are denied.
This policy lets a caller with `role=clinician` write, and a caller with `role=records`
write and delete:

```rust
use std::collections::BTreeMap;

use authentication_verifier::{ActionPattern, Effect, Policy, Rule};

fn when(key: &str, values: &[&str]) -> BTreeMap<String, Vec<String>> {
    let mut map = BTreeMap::new();
    map.insert(
        key.to_string(),
        values.iter().map(ToString::to_string).collect(),
    );
    map
}

fn policy() -> Policy {
    Policy {
        rules: vec![
            Rule {
                effect: Effect::Allow,
                actions: vec![ActionPattern::Write],
                when: when("role", &["clinician", "records"]),
                obligations: Vec::new(),
            },
            Rule {
                effect: Effect::Allow,
                actions: vec![ActionPattern::Destructive],
                when: when("role", &["records"]),
                obligations: Vec::new(),
            },
        ],
    }
}
```

Pass it to the guard as `Arc::new(ReloadablePolicy::new(policy()))`. `Policy::from_json`
reads the same rules from a file, and `ReloadablePolicy::store` swaps in an edited
policy for the next request.

---

## Error Handling Patterns

### Custom Error Type

A service's own error becomes an `axa::Error` with `From`, so a handler can return it
with `?`. `Error::NotFound` carries no text, and an internal failure tells the caller
nothing: log the cause, and return `Error::InternalServerError`.

```rust
use axa::extract::Path;
use axa::prelude::*;

#[derive(Debug)]
pub enum AppError {
    NotFound,
    Validation(String),
    Upstream(std::io::Error),
}

impl From<AppError> for Error {
    fn from(err: AppError) -> Self {
        match err {
            AppError::NotFound => Error::NotFound,
            AppError::Validation(message) => Error::BadRequest(message),
            AppError::Upstream(cause) => {
                tracing::error!(error = %cause, "upstream failed");
                Error::InternalServerError
            }
        }
    }
}

fn find_user(id: i64) -> std::result::Result<String, AppError> {
    match id {
        1 => Ok("Ada".to_string()),
        id if id < 1 => Err(AppError::Validation("id must be positive".to_string())),
        _ => Err(AppError::NotFound),
    }
}

async fn get_user(Path(id): Path<i64>) -> Result<Response> {
    let name = find_user(id)?;
    format::json(serde_json::json!({ "name": name }))
}
```

The text of `Error::BadRequest` is sent to the caller, so it must quote nothing the
caller should not see.

---

### Using axa's Error Helpers

`bad_request`, `not_found`, and `unauthorized` return the error directly.
`Error::with_detail` builds a problem with any status and a sentence for the caller:

```rust
use axa::extract::Json;
use axa::prelude::*;
use axum::http::StatusCode;
use serde::Deserialize;

#[derive(Deserialize)]
struct NewUser {
    name: String,
    email: String,
}

fn email_is_taken(email: &str) -> bool {
    email == "taken@example.com"
}

async fn create_user(Json(new): Json<NewUser>) -> Result<Response> {
    // Validate input
    if new.name.trim().is_empty() {
        return bad_request("name is required");
    }

    if email_is_taken(&new.email) {
        return Err(Error::with_detail(
            StatusCode::CONFLICT,
            "that email is already registered",
        ));
    }

    // Create user
    // ...

    format::json(serde_json::json!({"status": "created"}))
}
```

With a database, a unique index is the reliable check: a violated one answers `409`
with no code of your own.

---

### Custom Error with Details

`Error::CustomError` takes a status and an `ErrorDetail`, whose first argument is sent
as the problem's `code` and second as its `detail`. To report several fields at once,
gather them in `error::Problems`, which answers one `422` listing each:

```rust
use axa::error::Problems;
use axa::{Error, error::ErrorDetail};
use axum::http::StatusCode;

fn validate_input(input: &str) -> Result<(), Error> {
    if input.is_empty() {
        return Err(Error::CustomError(
            StatusCode::BAD_REQUEST,
            ErrorDetail::new("validation_failed", "Input cannot be empty"),
        ));
    }
    Ok(())
}

fn validate_order(amount: i64, sku: &str) -> Result<(), Error> {
    let mut problems = Problems::new();
    if amount <= 0 {
        problems.field(&["amount"], "must be greater than zero");
    }
    if sku.is_empty() {
        problems.field(&["lines", "0", "sku"], "is required");
    }
    problems.finish()
}
```

---

### Field Errors Within a Budget

`Problems` lists all it is given. When a caller chooses how many fields a body has, or what
they are called, the service decides how much of that an answer repeats. This one lists at
most 20 problems, stops checking there, and repeats a name only when it is short and plain,
so its answer stays under 4 KB whatever was sent:

```rust
use std::collections::BTreeMap;

use axa::{Result, error::Problems, extract::Json};
use axum::http::StatusCode;

/// The most problems one answer lists. A caller with more fixes these and sends again.
const MAX_PROBLEMS: usize = 20;
/// The longest question name an answer repeats, in bytes.
const MAX_NAME_BYTES: usize = 64;
/// The longest answer to a question, in characters.
const MAX_ANSWER_CHARS: usize = 200;

/// A form whose questions the caller names, so both the names and how many there are
/// come from outside.
#[derive(serde::Deserialize)]
pub struct Form {
    answers: BTreeMap<String, String>,
}

/// What is wrong with one answer: the name to point at, when it is fit to repeat, and
/// fixed text that quotes nothing the caller sent.
fn problem<'a>((name, answer): (&'a String, &String)) -> Option<(Option<&'a str>, &'static str)> {
    let is_plain = (1..=MAX_NAME_BYTES).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'));
    if !is_plain {
        return Some((
            None,
            "has a name that is not 1 to 64 letters, digits, _ or -",
        ));
    }
    let is_fit = !answer.is_empty() && answer.chars().count() <= MAX_ANSWER_CHARS;
    (!is_fit).then_some((Some(name), "must be 1 to 200 characters"))
}

/// `take` stops the checking too, not only the list, so a body full of mistakes costs
/// no more than its first `MAX_PROBLEMS`.
fn check(form: &Form) -> Result<()> {
    let mut problems = Problems::new();
    for (name, detail) in form.answers.iter().filter_map(problem).take(MAX_PROBLEMS) {
        match name {
            Some(name) => problems.field(&["answers", name], detail),
            None => problems.field(&["answers"], detail),
        }
    }
    problems.finish()
}

pub async fn submit(Json(form): Json<Form>) -> Result<StatusCode> {
    check(&form)?;
    Ok(StatusCode::NO_CONTENT)
}
```

No detail quotes what was sent. The listing is
[a tested file](../../tests/field_budget/service.rs), and
[its tests](../../tests/field_budget.rs) send none, 20, 21, and 5,000 mistakes, and a name
of 100,000 bytes.

---

## Middleware Patterns

### Custom Middleware

A layer of your own is an ordinary Axum `from_fn` function. Add it with
`into_app_with`, so that it sits inside the standard stack:

```rust
use axa::prelude::*;
use axum::{extract::Request, middleware::{Next, from_fn}};

pub async fn timing_middleware(request: Request, next: Next) -> Response {
    let start = std::time::Instant::now();
    let method = request.method().clone();

    let response = next.run(request).await;

    // Log the method and status, never the path, which can hold personal data.
    tracing::info!(
        %method,
        status = response.status().as_u16(),
        elapsed_ms = start.elapsed().as_millis(),
        "request timed"
    );
    response
}

async fn hello() -> &'static str {
    "hello"
}

fn app(ctx: AppContext) -> Result<axum::Router> {
    AppRoutes::with_default_routes()
        .add_route(Routes::new().prefix("/api").add("/hello", get(hello)))
        .into_app_with(ctx, |router| Ok(router.layer(from_fn(timing_middleware))))
}
```

The standard stack already logs one line for each request, with its id, method, route
template, status, and time taken.

---

### Conditional Middleware

The closure given to `into_app_with` decides which layers to add:

```rust
use axa::prelude::*;
use axum::{extract::Request, middleware::{Next, from_fn}};

async fn slow_down(request: Request, next: Next) -> Response {
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    next.run(request).await
}

async fn hello() -> &'static str {
    "hello"
}

fn app(ctx: AppContext) -> Result<axum::Router> {
    // Only outside production, to see how the pages behave on a slow link.
    let development = !ctx.environment.is_production_like();
    AppRoutes::with_default_routes()
        .add_route(Routes::new().prefix("/api").add("/hello", get(hello)))
        .into_app_with(ctx, |router| {
            Ok(if development {
                router.layer(from_fn(slow_down))
            } else {
                router
            })
        })
}
```

---

### Combining Middleware

The standard stack already holds compression, CORS, the request timeout, the body
limit, and the security headers, each set through [configuration](../configuration/index.md).
Do not add `tower-http`'s own layers for those. For a plain `axum::Router` that does not
come from `AppRoutes`, add your layers first and then apply the standard stack around
them with `middleware::apply`:

```rust
use axa::{Result, config::Config, middleware};
use axum::{Router, extract::Request, middleware::{Next, from_fn}, response::Response, routing::get};

async fn first(request: Request, next: Next) -> Response {
    next.run(request).await
}

async fn second(request: Request, next: Next) -> Response {
    next.run(request).await
}

fn app(config: &Config) -> Result<Router> {
    let router = Router::new()
        .route("/api/hello", get(|| async { "hello" }))
        // The layer added last runs first: a request meets `first`, then `second`.
        .layer(from_fn(second))
        .layer(from_fn(first));

    // The standard stack goes on last, so that it is outside both.
    middleware::apply(router, &config.http)
}
```

A layer added after `apply` sits outside the whole stack: its refusals get no request
id, security headers, or CORS headers.

---

## Testing Patterns

### Basic Test with axa-test

```toml
# In your Cargo.toml
[dev-dependencies]
axa-test = "0.19"
```

A service implements `TestApp` to say how it boots for tests. `request` then sends real
requests to its full router, middleware included, with no port opened:

```rust
use axa::prelude::*;
use axa_test::prelude::*;

async fn hello() -> Result<Response> {
    format::json(serde_json::json!({"message": "Hello from axa!"}))
}

fn routes() -> AppRoutes {
    AppRoutes::with_default_routes()
        .add_route(Routes::new().prefix("/api").add("/hello", get(hello)))
}

/// How the service boots for tests.
struct App;

impl TestApp for App {
    async fn boot_test() -> Result<BootResult> {
        // The test environment, default settings, and no database.
        let ctx = AppContext::for_test(())?;
        let router = routes().into_app(ctx.clone())?;
        Ok(BootResult {
            app_context: ctx,
            router: Some(router),
        })
    }
}

#[tokio::test]
async fn test_hello_endpoint() {
    request::<App, _, _>(|server, _ctx| async move {
        let response = server.get("/api/hello").await;
        assert_eq!(response.status_code(), 200);

        let body: serde_json::Value = response.json();
        assert_eq!(body["message"], "Hello from axa!");
    })
    .await;
}
```

---

### Testing with State

The callback's second argument is the service's `AppContext`, so a test can read what
the handlers share:

```rust
use std::sync::{Arc, atomic::{AtomicU64, Ordering}};

use axa::prelude::*;
use axa_test::prelude::*;

#[derive(Clone, Default)]
struct Counter(Arc<AtomicU64>);

async fn increment(SharedStore(counter): SharedStore<Counter>) -> Result<Response> {
    let count = counter.0.fetch_add(1, Ordering::SeqCst) + 1;
    format::json(serde_json::json!({ "count": count }))
}

struct App;

impl TestApp for App {
    async fn boot_test() -> Result<BootResult> {
        let ctx = AppContext::for_test(())?;
        ctx.shared_store.insert(Counter::default());
        let router = AppRoutes::with_default_routes()
            .add_route(Routes::new().prefix("/api").add("/counter", post(increment)))
            .into_app(ctx.clone())?;
        Ok(BootResult {
            app_context: ctx,
            router: Some(router),
        })
    }
}

#[tokio::test]
async fn test_counter() {
    request::<App, _, _>(|server, ctx| async move {
        let body: serde_json::Value = server.post("/api/counter").await.json();
        assert_eq!(body["count"], 1);

        let body: serde_json::Value = server.post("/api/counter").await.json();
        assert_eq!(body["count"], 2);

        // The same counter, read from the context.
        let counter = ctx.shared_store.get::<Counter>().unwrap();
        assert_eq!(counter.0.load(Ordering::SeqCst), 2);
    })
    .await;
}
```

---

### Testing Error Responses

Every error is an RFC 9457 problem. With `App` as in the basic test:

<!-- listing: continues -->
```rust
#[tokio::test]
async fn test_not_found() {
    request::<App, _, _>(|server, _ctx| async move {
        let response = server.get("/api/nonexistent").await;
        assert_eq!(response.status_code(), 404);

        // Check it's a problem details response
        assert_eq!(
            response.headers().get("content-type").unwrap(),
            "application/problem+json"
        );

        let body: serde_json::Value = response.json();
        assert_eq!(body["status"], 404);
        assert_eq!(body["title"], "Not Found");
    })
    .await;
}
```

---

### Integration Test with Database

With `axa-test`'s `postgres-sqlx` feature, each test gets a migrated database of its
own, so tests run in parallel and need no clean-up. This example was not compiled
here: it needs the service's own router, its `migrations/` directory, and `sqlx` as a
dependency with its `migrate` and `macros` features for `sqlx::migrate!`.

```rust,ignore
use axa_test::postgres::TestDatabase;

static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!();

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_user_is_created() {
    let db = TestDatabase::new(&MIGRATOR).await.unwrap();
    let app = app(db.pool.clone()); // the service's router over this pool

    let request = Request::post("/api/users")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"name":"Test User"}"#))
        .unwrap();
    assert_eq!(app.oneshot(request).await.unwrap().status(), 200);

    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM users")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
    db.close().await;
}
```

Run it with `AXA_TEST_DB_URL` naming a server and a role that may create databases.
[`examples/todo-api`](../../examples/todo-api) has tests of this kind that CI runs.

---

## Production Patterns

### Graceful Shutdown

`server::serve` stops on `SIGTERM` or Ctrl-C. From that moment `/_health/ready` answers
`503`, and requests in flight have `SHUTDOWN_TIMEOUT_SECONDS`, 25 by default, to finish.
Set `SHUTDOWN_DRAIN_SECONDS` to keep accepting connections for a while first, so that a
load balancer takes the service out of rotation before it stops listening.

```rust
use axa::{Environment, config::{Config, Defaults}, logger, prelude::*, server};

async fn hello() -> &'static str {
    "hello"
}

#[tokio::main]
async fn main() -> Result<()> {
    let environment = Environment::from_env();
    let defaults = Defaults {
        database: "",
        ..Defaults::default()
    };
    let config = Config::from_env(&environment, &defaults)?;
    logger::init("my_service", &config.logger);

    let server_config = config.server.clone();
    let ctx = AppContext::new(environment, (), config);
    let router = AppRoutes::with_default_routes()
        .add_route(Routes::new().prefix("/api").add("/hello", get(hello)))
        .into_app(ctx)?;

    // Returns once the service was told to stop and its requests have finished.
    server::serve(router, &server_config).await?;

    // Clean-up code here runs after shutdown
    tracing::info!("server stopped");

    Ok(())
}
```

---

### Health Checks

`/_health/ready` already asks the database and the job queue that axa holds. Add a
named check for anything else the service owns, such as its search index. Do not check
a third party: one that is down would take the service out of rotation.

```rust
use axa::health::Checks;
use axa::{Environment, config::{Config, Defaults}, logger, prelude::*, server};

/// Whether the service's own search index answers.
async fn search_answers() -> std::result::Result<(), std::io::Error> {
    // Call the dependency here. The error text is logged, never sent.
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let environment = Environment::from_env();
    let defaults = Defaults {
        database: "",
        ..Defaults::default()
    };
    let config = Config::from_env(&environment, &defaults)?;
    logger::init("my_service", &config.logger);

    let server_config = config.server.clone();
    let mut ctx = AppContext::new(environment, (), config);
    // Set the checks once, before building the routes.
    ctx.health_checks = Checks::new().add("search", search_answers);

    let router = AppRoutes::with_default_routes().into_app(ctx)?;

    server::serve(router, &server_config).await
}
```

When the check fails, `/_health/ready` answers `503` and names `search` in `failed`. One
answer is reused for five seconds, and a check that runs past two seconds counts as
failed. See [the health study](../../spec/health/index.md) for what each probe is for.

---

### Configuration Validation

axa refuses its own settings that make no sense. A service's own rules go in a
function that `main` calls before serving, returning an error rather than exiting, so
the boot fails with a message:

```rust
use axa::{Environment, Error, Result, config::{Config, Defaults, MB}, logger};

fn validate_config(config: &Config) -> Result<()> {
    if config.server.port < 1024 {
        return Err(Error::string("PORT must be 1024 or more"));
    }

    if config.server.shutdown_timeout_seconds > 300 {
        return Err(Error::string("SHUTDOWN_TIMEOUT_SECONDS must be 300 or less"));
    }

    if config.http.body_limit > 100 * MB {
        return Err(Error::string("the body limit must be 100 MB or less"));
    }

    Ok(())
}

fn main() -> Result<()> {
    let environment = Environment::from_env();
    let config = Config::from_env(&environment, &Defaults::default())?;

    // Refuse to boot on a setting this service does not allow
    validate_config(&config)?;

    logger::init("my_service", &config.logger);
    // ...
    Ok(())
}
```

For settings of the service's own, use
[`config::Settings`](#reading-your-own-settings).

---

### Request ID Tracking

The standard stack gives every request an id: the caller's `x-request-id` once
cleaned, or a new UUID. It is on every log line for the request and in the response's
`x-request-id` header. A handler reads it from the request's extensions:

```rust
use axa::client::ClientAddr;
use axa::middleware::RequestId;
use axa::prelude::*;
use axum::Extension;

async fn tracked_handler(
    Extension(RequestId(request_id)): Extension<RequestId>,
    ClientAddr(client): ClientAddr,
) -> Result<Response> {
    // The client's address, behind any `TRUSTED_PROXIES`. None in a test that calls
    // the router directly, where there is no connection.
    let client = client.map(|address| address.to_string());

    format::json(serde_json::json!({
        "request_id": request_id,
        "client": client
    }))
}
```

---

## Upload and Download Patterns

### Taking a File

With the `upload` feature:

```rust
use axa::prelude::*;
use axa::upload::{self, Limits};

async fn avatar(multipart: Multipart) -> Result<Response> {
    let limits = Limits {
        file_bytes: 2_000_000,
        files: 1,
        accept: Some(vec!["image/png", "image/jpeg"]),
        ..Limits::default()
    };
    let upload = upload::read(multipart, &limits).await?; // 413 or 415 as a problem
    let Some(file) = upload.file("avatar") else {
        return bad_request("send the image in a part named avatar");
    };
    // The temporary file is deleted when `upload` drops: keep it first.
    let name = file.file_name.clone();
    let Some(file) = upload.files.into_iter().next() else {
        return bad_request("send the image in a part named avatar");
    };
    file.persist(format!("/srv/avatars/{name}"))?;
    format::json(serde_json::json!({ "name": name }))
}
```

The file name is cleaned, and the media type is the caller's word, not a check of the
bytes. Raise the body limit for that route only:
`.add("/avatar", middleware::body_limit(post(avatar), 2_100_000))`.

### Sending a File Back

```rust
let response = axa::format::download(b"a,b\n".to_vec(), "text/csv", "../report.csv").unwrap();
assert_eq!(
    response.headers()["content-disposition"],
    r#"attachment; filename="report.csv""#
);
```

Only images, audio, video, and plain text are shown in place. See
[`examples/file-drop`](../../examples/file-drop).

---

## Webhook and Outbound Request Patterns

### Verifying a Webhook

With the `webhooks` feature:

```rust
use axa::prelude::*;
use axa::webhooks::Verified;

#[derive(serde::Deserialize)]
struct Event {
    kind: String,
}

async fn billing(Verified { delivery, body }: Verified) -> Result<Response> {
    // Runs only for a delivery signed by a key the Verifier in the state knows.
    let event: Event = serde_json::from_slice(&body)?;
    format::json(serde_json::json!({ "received": delivery.id, "kind": event.kind }))
}
```

With `AppContext` as the state, put the `Verifier` in the shared store once, with
`ctx.shared_store.insert(verifier)`. If none is there, every delivery is refused with a
`500`, code `webhook_verifier_missing`, and an error is logged. A sender retries, so
deduplicate on `delivery.id`.

### Fetching a URL Someone Else Chose

With the `http-client` feature. The three `?` here return three different errors, so
this fragment belongs in a function whose error type takes each of them, such as
`Box<dyn std::error::Error>` or an error of the service's own:

```rust,ignore
let client = axa::http_client::Client::builder()
    .https_only(true)
    .build()?;
// Refused before sending for a private address in the URL, and at send time for a
// name that resolves to one, or a redirect to one.
let response = client.get(&subscriber_url)?.send().await?;
let body = axa::http_client::bytes_limited(response, 64_000).await?;
```

See [`examples/webhooks`](../../examples/webhooks), which does both.

---

## Tenant Patterns

### The Tenant From the Token

With the `postgres-sqlx` and `paseto` features:

<!-- listing: postgres-sqlx -->
```rust
use axa::paseto::Tenant;
use axa::postgres_sqlx::sqlx;
use axa::prelude::*;

async fn list(State(ctx): State<AppContext>, tenant: Tenant) -> Result<Response> {
    // `begin_with` sets `app.tenant` for this transaction only, for row-level security.
    let mut tx = axa::postgres_sqlx::begin_with(&ctx.db, &[("app.tenant", tenant.as_str())]).await?;
    let rows: Vec<(i64, String)> =
        sqlx::query_as("SELECT id, title FROM todos WHERE tenant_id = $1 ORDER BY id LIMIT 100")
            .bind(tenant.as_str())
            .fetch_all(&mut *tx)
            .await?;
    tx.commit().await?;
    format::json(rows)
}
```

Never take the tenant from a header, path, or body. At boot, call
`axa::db::require_row_security(&pool, &["todos"], &environment).await?`. See
[`examples/multi-tenant`](../../examples/multi-tenant).

---

## Common Patterns Summary

| Pattern | Use Case | Working service |
|---------|----------|-----------------|
| Minimal Service | One route and the health routes | `examples/hello-world` |
| No Database | A JSON API with validation | `examples/basic-service` |
| With Database | Postgres with sqlx and migrations | `examples/todo-api` |
| Authentication | PASETO guard and policy | `examples/multi-tenant` |
| Uploads | Taking and serving files | `examples/file-drop` |
| Webhooks | Signed deliveries, safe outbound requests | `examples/webhooks` |
| Tenants | One table many tenants share | `examples/multi-tenant` |

---

## See Also

- [Quick Start](../quickstart/index.md) - A first service, step by step
- [Feature Selection](../features/index.md) - Which features to turn on
- [Configuration](../configuration/index.md) - Every setting and its default
- [Security checklist](../../help/security-checklist/index.md) - What to check before production
