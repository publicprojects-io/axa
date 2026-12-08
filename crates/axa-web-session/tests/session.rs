#![allow(clippy::unwrap_used, reason = "RCA-SCOPE-4: tests may unwrap")]
#![allow(clippy::string_slice, reason = "RCA-SCOPE-4: tests may slice strings")]
//! Real requests through the layer. The Postgres test is ignored by default. Run it with:
//!
//! ```sh
//! AXA_TEST_DB_URL=postgres://... cargo test -p axa-web-session --all-features -- --ignored
//! ```

use std::net::SocketAddr;

use axa_web_session::{
    Error, MIN_KEY_BYTES, Session, SessionNullPool, SessionOptions, csrf_token, csrf_verify, layer,
    memory_store, sign_in, sign_out,
};
use axum::{
    Router,
    body::{Body, to_bytes},
    extract::{ConnectInfo, RawQuery},
    http::{Request, Response, header},
    routing::get,
};
use tower::ServiceExt;

const SIGNING: [u8; MIN_KEY_BYTES] = [7; MIN_KEY_BYTES];
const DATABASE: [u8; MIN_KEY_BYTES] = [9; MIN_KEY_BYTES];

async fn put(session: Session<SessionNullPool>) -> &'static str {
    sign_in(&session);
    session.set("name", "ada");
    "stored"
}

/// Sets a value and does not sign in.
async fn anonymous(session: Session<SessionNullPool>) -> &'static str {
    session.set("name", "ada");
    "kept for this request only"
}

async fn token(session: Session<SessionNullPool>) -> String {
    csrf_token(&session)
}

async fn check(session: Session<SessionNullPool>, query: RawQuery) -> String {
    csrf_verify(&session, &query.0.unwrap_or(String::new())).to_string()
}

async fn read(session: Session<SessionNullPool>) -> String {
    session.get::<String>("name").unwrap_or(String::new())
}

async fn id(session: Session<SessionNullPool>) -> String {
    session.get_session_id()
}

async fn renew(session: Session<SessionNullPool>) -> String {
    session.renew();
    session.get_session_id()
}

async fn destroy(session: Session<SessionNullPool>) -> &'static str {
    sign_out(&session);
    "gone"
}

async fn app(options: &SessionOptions) -> Router {
    let store = memory_store(options).await.unwrap();
    Router::new()
        .route("/put", get(put))
        .route("/read", get(read))
        .route("/id", get(id))
        .route("/renew", get(renew))
        .route("/destroy", get(destroy))
        .route("/anonymous", get(anonymous))
        .route("/token", get(token))
        .route("/check", get(check))
        .layer(layer(store, options))
}

fn production() -> SessionOptions {
    SessionOptions::production(&SIGNING, &DATABASE).unwrap()
}

/// A browser: it sends the cookies it was given, from one address.
#[derive(Clone)]
struct Browser {
    cookies: Vec<String>,
    ip: [u8; 4],
}

impl Browser {
    fn new() -> Self {
        Self {
            cookies: Vec::new(),
            ip: [203, 0, 113, 1],
        }
    }

    async fn get(&mut self, app: &Router, path: &str) -> String {
        let response = self.send(app, path).await;
        for cookie in response.headers().get_all(header::SET_COOKIE) {
            let cookie = cookie.to_str().unwrap();
            let pair = cookie.split(';').next().unwrap().to_string();
            let name = pair.split('=').next().unwrap().to_string();
            self.cookies
                .retain(|held| !held.starts_with(&format!("{name}=")));
            // As a browser does: this is a deletion.
            if !cookie.contains("Max-Age=0") {
                self.cookies.push(pair);
            }
        }
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        String::from_utf8(body.to_vec()).unwrap()
    }

    async fn send(&self, app: &Router, path: &str) -> Response<Body> {
        let mut request = Request::builder()
            .uri(path)
            .header(header::USER_AGENT, "test browser")
            .header(header::HOST, "crm.example.org");
        if !self.cookies.is_empty() {
            request = request.header(header::COOKIE, self.cookies.join("; "));
        }
        let mut request = request.body(Body::empty()).unwrap();
        let address = SocketAddr::from((self.ip, 40_000));
        request.extensions_mut().insert(ConnectInfo(address));
        app.clone().oneshot(request).await.unwrap()
    }
}

async fn set_cookies(app: &Router) -> Vec<String> {
    let response = Browser::new().send(app, "/put").await;
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|cookie| cookie.to_str().unwrap().to_string())
        .collect()
}

#[test]
fn a_short_key_is_refused_not_a_panic() {
    let short = [1_u8; MIN_KEY_BYTES - 1];
    assert!(matches!(
        SessionOptions::production(&short, &DATABASE),
        Err(Error::KeyTooShort {
            name: "signing",
            length: 63
        })
    ));
    assert!(matches!(
        SessionOptions::production(&SIGNING, &short),
        Err(Error::KeyTooShort {
            name: "database",
            length: 63
        })
    ));
    assert!(matches!(
        SessionOptions::production(b"", b""),
        Err(Error::KeyTooShort { length: 0, .. })
    ));
}

#[test]
fn keys_that_differ_only_past_what_is_used_are_the_same_key() {
    let mut first = vec![7_u8; 64];
    let mut second = first.clone();
    first.push(1);
    second.extend([2, 3]);
    assert!(matches!(
        SessionOptions::production(&first, &second),
        Err(Error::SameKey)
    ));
    assert!(matches!(
        SessionOptions::production(&first[..64], &second),
        Err(Error::SameKey)
    ));
}

#[test]
fn the_two_keys_must_differ() {
    assert!(matches!(
        SessionOptions::production(&SIGNING, &SIGNING),
        Err(Error::SameKey)
    ));
}

#[test]
fn debug_output_hides_the_keys() {
    let shown = format!("{:?}", production());
    assert!(shown.contains("signed: true"), "{shown}");
    assert!(!shown.contains("[7,"), "{shown}");
    assert!(!shown.contains("7, 7"), "{shown}");
}

#[tokio::test]
async fn a_production_cookie_is_secure_and_signed() {
    let cookies = set_cookies(&app(&production()).await).await;
    assert_ne!(cookies.len(), 0);
    for cookie in &cookies {
        assert!(cookie.contains("Secure"), "{cookie}");
        assert!(cookie.contains("HttpOnly"), "{cookie}");
        assert!(cookie.contains("SameSite=Lax"), "{cookie}");
    }
}

#[tokio::test]
async fn a_development_cookie_is_neither_secure_nor_signed() {
    let plain = set_cookies(&app(&SessionOptions::development()).await).await;
    let signed = set_cookies(&app(&production()).await).await;
    assert!(
        plain.iter().all(|cookie| !cookie.contains("Secure")),
        "{plain:?}"
    );
    let value = |cookies: &[String]| {
        let cookie = cookies.iter().find(|c| c.starts_with("session=")).unwrap();
        cookie.split(';').next().unwrap().len()
    };
    // A signature makes the value longer than the bare identifier.
    assert!(value(&signed) > value(&plain), "{signed:?} {plain:?}");
}

#[tokio::test]
async fn a_session_survives_between_requests() {
    let app = app(&production()).await;
    let mut browser = Browser::new();
    browser.get(&app, "/put").await;
    assert_eq!(browser.get(&app, "/read").await, "ada");
    assert_eq!(Browser::new().get(&app, "/read").await, "");
}

#[tokio::test]
async fn a_busy_session_ends_at_its_sign_in_lifetime() {
    let lifetime = std::time::Duration::from_millis(400);
    let app = app(&production().sign_in_lifetime(lifetime)).await;
    let mut browser = Browser::new();
    browser.get(&app, "/put").await;
    let start = std::time::Instant::now();
    // Used well inside its idle lifetime the whole time, it still ends.
    while start.elapsed() < lifetime / 2 {
        assert_eq!(browser.get(&app, "/read").await, "ada");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    tokio::time::sleep(lifetime).await;
    assert_eq!(browser.get(&app, "/read").await, "", "past its deadline");
    assert_eq!(browser.get(&app, "/read").await, "", "and gone for good");
    browser.get(&app, "/put").await;
    assert_eq!(
        browser.get(&app, "/read").await,
        "ada",
        "signing in again starts afresh"
    );
    // Signing in directly while still presenting an expired cookie must also succeed.
    tokio::time::sleep(lifetime).await;
    browser.get(&app, "/put").await;
    assert_eq!(
        browser.get(&app, "/read").await,
        "ada",
        "direct sign-in on an expired cookie starts a fresh session"
    );
}

#[tokio::test]
async fn the_sign_in_lifetime_is_a_week_by_default() {
    assert_eq!(
        axa_web_session::DEFAULT_SIGN_IN_LIFETIME,
        std::time::Duration::from_hours(24 * 7)
    );
    assert!(format!("{:?}", production()).contains("sign_in_lifetime: 604800s"));
}

/// The browser's session cookie replaced by `value`, keeping any other cookie.
fn with_session_cookie(browser: &Browser, value: &str) -> Browser {
    let mut forged = browser.clone();
    for cookie in &mut forged.cookies {
        if cookie.starts_with("session=") {
            *cookie = format!("session={value}");
        }
    }
    forged
}

/// An attacker who knows a live session's identifier, and so needs only the
/// signature. Only checking it can refuse them.
#[tokio::test]
async fn a_real_id_with_no_signature_reads_nothing() {
    let app = app(&production()).await;
    let mut browser = Browser::new();
    browser.get(&app, "/put").await;
    let id = browser.get(&app, "/id").await;
    assert_eq!(
        with_session_cookie(&browser, &id).get(&app, "/read").await,
        ""
    );
    assert_eq!(browser.get(&app, "/read").await, "ada");
}

/// Without signing, that same attack works, which shows the test above can fail.
#[tokio::test]
async fn an_unsigned_cookie_can_be_forged_in_development() {
    let app = app(&SessionOptions::development()).await;
    let mut browser = Browser::new();
    browser.get(&app, "/put").await;
    let id = browser.get(&app, "/id").await;
    let mut forged = with_session_cookie(&browser, &id);
    assert_eq!(forged.get(&app, "/read").await, "ada");
}

#[tokio::test]
async fn a_changed_signature_reads_nothing() {
    let app = app(&production()).await;
    let mut browser = Browser::new();
    browser.get(&app, "/put").await;
    let cookie = browser
        .cookies
        .iter()
        .find(|c| c.starts_with("session="))
        .unwrap();
    let value = cookie.trim_start_matches("session=");
    let first = if value.starts_with('A') { "B" } else { "A" };
    let forged = format!("{first}{}", &value[1..]);
    assert_eq!(
        with_session_cookie(&browser, &forged)
            .get(&app, "/read")
            .await,
        ""
    );
}

#[tokio::test]
async fn renew_changes_the_id_and_keeps_the_data() {
    let app = app(&production()).await;
    let mut browser = Browser::new();
    browser.get(&app, "/put").await;
    let before = browser.get(&app, "/id").await;
    browser.get(&app, "/renew").await;
    let after = browser.get(&app, "/id").await;
    assert_ne!(before, after);
    assert_eq!(browser.get(&app, "/read").await, "ada");
}

#[tokio::test]
async fn destroy_ends_the_session() {
    let app = app(&production()).await;
    let mut browser = Browser::new();
    browser.get(&app, "/put").await;
    let stale = browser.clone();
    browser.get(&app, "/destroy").await;
    assert_eq!(browser.get(&app, "/read").await, "");
    assert_eq!(stale.clone().get(&app, "/read").await, "");
}

#[tokio::test]
async fn a_session_survives_a_new_ip_address() {
    let app = app(&production()).await;
    let mut browser = Browser::new();
    browser.get(&app, "/put").await;
    browser.ip = [198, 51, 100, 9];
    assert_eq!(browser.get(&app, "/read").await, "ada");
}

#[tokio::test]
async fn an_anonymous_visitor_keeps_no_cookie_and_nothing_is_stored() {
    let app = app(&production()).await;
    let mut visitor = Browser::new();
    visitor.get(&app, "/anonymous").await;
    assert_eq!(visitor.cookies, Vec::<String>::new());
    assert_eq!(visitor.get(&app, "/read").await, "");
}

#[tokio::test]
async fn every_visitor_can_be_stored_when_a_service_asks() {
    let app = app(&SessionOptions::development().store_every_visitor()).await;
    let mut visitor = Browser::new();
    visitor.get(&app, "/anonymous").await;
    assert_eq!(visitor.get(&app, "/read").await, "ada");
}

/// Session fixation: an attacker who gave the victim an identifier before
/// sign-in must not be able to use it afterwards.
#[tokio::test]
async fn sign_in_makes_an_identifier_from_before_it_worthless() {
    let app = app(&production()).await;
    let mut browser = Browser::new();
    browser.get(&app, "/token").await;
    let planted = browser.clone();
    let before = browser.get(&app, "/id").await;
    browser.get(&app, "/put").await;
    let after = browser.get(&app, "/id").await;
    assert_ne!(before, after);
    assert_eq!(browser.get(&app, "/read").await, "ada");
    assert_eq!(planted.clone().get(&app, "/read").await, "");
}

#[tokio::test]
async fn a_form_token_is_stable_and_only_it_passes() {
    let app = app(&production()).await;
    let mut browser = Browser::new();
    let token = browser.get(&app, "/token").await;
    assert_eq!(token.len(), 64);
    assert_eq!(browser.get(&app, "/token").await, token);
    assert_eq!(browser.get(&app, &format!("/check?{token}")).await, "true");
    assert_eq!(browser.get(&app, "/check?wrong").await, "false");
    assert_eq!(browser.get(&app, "/check").await, "false");
}

#[tokio::test]
async fn a_form_token_belongs_to_one_session() {
    let app = app(&production()).await;
    let token = Browser::new().get(&app, "/token").await;
    let mut other = Browser::new();
    other.get(&app, "/token").await;
    assert_eq!(other.get(&app, &format!("/check?{token}")).await, "false");
}

#[tokio::test]
async fn a_session_with_no_token_refuses_every_post() {
    let app = app(&production()).await;
    assert_eq!(Browser::new().get(&app, "/check?").await, "false");
}

#[tokio::test]
async fn sign_in_replaces_the_form_token() {
    let app = app(&production()).await;
    let mut browser = Browser::new();
    let before = browser.get(&app, "/token").await;
    browser.get(&app, "/put").await;
    assert_eq!(
        browser.get(&app, &format!("/check?{before}")).await,
        "false"
    );
    assert_ne!(browser.get(&app, "/token").await, before);
}

#[cfg(feature = "postgres")]
mod postgres {
    use axa_web_session::{SessionPgSession, postgres_store, postgres_table_sql};

    use super::*;

    async fn put(session: SessionPgSession) -> String {
        session.set_store(true);
        session.set("note", "plainly readable");
        session.get_session_id()
    }

    async fn visit(session: SessionPgSession) -> &'static str {
        session.set("note", "anonymous");
        "seen"
    }

    async fn read(session: SessionPgSession) -> String {
        session.get::<String>("note").unwrap_or(String::new())
    }

    async fn pg_app(pool: &sqlx::PgPool, options: &SessionOptions) -> Router {
        let store = postgres_store(pool.clone(), options).await.unwrap();
        Router::new()
            .route("/put", get(put))
            .route("/read", get(read))
            .route("/visit", get(visit))
            .layer(layer(store, options))
    }

    #[tokio::test]
    #[ignore = "needs AXA_TEST_DB_URL"]
    async fn anonymous_visitors_add_no_rows() {
        let url = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        let options = production().table_name("axa_test_anonymous");
        let app = pg_app(&pool, &options).await;
        for _ in 0_i32..20_i32 {
            Browser::new().get(&app, "/visit").await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM axa_test_anonymous")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(rows, 0);
        sqlx::query("DROP TABLE axa_test_anonymous")
            .execute(&pool)
            .await
            .unwrap();
    }

    #[tokio::test]
    #[ignore = "needs AXA_TEST_DB_URL"]
    async fn postgres_sessions_are_encrypted_and_survive_a_restart() {
        let url = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        let options = production().table_name("axa_test_sessions");
        let app = pg_app(&pool, &options).await;
        let mut browser = Browser::new();
        let id = browser.get(&app, "/put").await;

        let mut row: Option<String> = None;
        for _ in 0_i32..100_i32 {
            row = sqlx::query_scalar("SELECT session FROM axa_test_sessions WHERE id = $1")
                .bind(&id)
                .fetch_optional(&pool)
                .await
                .unwrap();
            if row.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let row = row.expect("the session reached the table");
        assert!(!row.contains("plainly readable"), "{row}");

        // A new store has nothing in memory, so this comes from the table.
        let restarted = pg_app(&pool, &options).await;
        assert_eq!(browser.get(&restarted, "/read").await, "plainly readable");
        sqlx::query("DROP TABLE axa_test_sessions")
            .execute(&pool)
            .await
            .unwrap();
    }

    #[tokio::test]
    #[ignore = "needs AXA_TEST_DB_URL"]
    async fn a_store_told_not_to_creates_no_table_and_works_in_one_made_from_the_sql() {
        let url = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        let table = "axa_test_sessions_premade";
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE IF EXISTS {table}")))
            .execute(&pool)
            .await
            .unwrap();
        let exists = || async {
            sqlx::query_scalar::<_, bool>("SELECT to_regclass($1) IS NOT NULL")
                .bind(table)
                .fetch_one(&pool)
                .await
                .unwrap()
        };
        let options = production().table_name(table).create_table(false);
        postgres_store(pool.clone(), &options).await.unwrap();
        assert!(
            !exists().await,
            "the store made the table it was told not to"
        );

        sqlx::query(sqlx::AssertSqlSafe(postgres_table_sql(table)))
            .execute(&pool)
            .await
            .unwrap();
        let app = pg_app(&pool, &options).await;
        let mut browser = Browser::new();
        let id = browser.get(&app, "/put").await;
        let select = format!("SELECT count(*) FROM {table} WHERE id = $1");
        for _ in 0_i32..100_i32 {
            let rows: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(select.as_str()))
                .bind(&id)
                .fetch_one(&pool)
                .await
                .unwrap();
            if rows == 1 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let restarted = pg_app(&pool, &options).await;
        assert_eq!(browser.get(&restarted, "/read").await, "plainly readable");
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {table}")))
            .execute(&pool)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn the_cookie_and_table_take_their_names_from_the_options() {
    let options = SessionOptions::development()
        .cookie_name("crm_session")
        .table_name("crm_sessions")
        .lifetime(std::time::Duration::from_secs(600))
        .max_lifetime(std::time::Duration::from_secs(3600));
    let shown = format!("{options:?}");
    assert!(shown.contains("table_name: \"crm_sessions\""), "{shown}");
    assert!(shown.contains("lifetime: 600s"), "{shown}");
    assert!(shown.contains("max_lifetime: 3600s"), "{shown}");
    let cookies = set_cookies(&app(&options).await).await;
    let cookie = cookies
        .iter()
        .find(|cookie| cookie.starts_with("crm_session="))
        .unwrap_or_else(|| panic!("{cookies:?}"));
    // A session that is not long-term ends with the browser, or at its lifetime.
    assert!(cookie.contains("Expires="), "{cookie}");
}

#[test]
fn a_lifetime_too_long_to_keep_is_refused_not_a_panic() {
    for options in [
        SessionOptions::development().lifetime(std::time::Duration::MAX),
        SessionOptions::development().max_lifetime(std::time::Duration::MAX),
    ] {
        assert!(matches!(options.config(), Err(Error::LifetimeTooLong)));
    }
}

#[tokio::test]
async fn unsigned_store_cookie_cannot_force_session_persistence() {
    let options = production();
    let store = memory_store(&options).await.unwrap();
    let app = Router::new()
        .route("/read", get(read))
        .layer(layer(store.clone(), &options));
    for cookie_header in [
        "store=true",
        "%73tore=true",
        "session=forged-garbage; store=true",
    ] {
        let request = Request::builder()
            .uri("/read")
            .header(header::COOKIE, cookie_header)
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        for cookie in response.headers().get_all(header::SET_COOKIE) {
            let cookie = cookie.to_str().unwrap();
            assert!(
                cookie.contains("Max-Age=0"),
                "expected only deletion cookies for {cookie_header:?}, got {cookie:?}"
            );
        }
    }
    assert_eq!(
        store.count().await.unwrap(),
        0,
        "unsigned store=true must not persist any session"
    );
}

#[tokio::test]
async fn custom_persisted_session_and_dev_cookie_survive_renew_without_leaking() {
    use axa_web_session::persist;

    // 1) Opt-in production session persisted via `persist` + `renew()` keeps its data.
    let options = production();
    let store = memory_store(&options).await.unwrap();
    let app = Router::new()
        .route(
            "/basket",
            get(|session: Session<SessionNullPool>| async move {
                persist(&session);
                session.set("item", "tea");
                session.renew();
                "ok"
            }),
        )
        .route(
            "/basket/read",
            get(|session: Session<SessionNullPool>| async move {
                session.get::<String>("item").unwrap_or_else(String::new)
            }),
        )
        .layer(layer(store.clone(), &options));
    let mut browser = Browser::new();
    assert_eq!(browser.get(&app, "/basket").await, "ok");
    assert!(
        !browser.cookies.is_empty(),
        "persisted session must set cookie"
    );
    assert_eq!(browser.get(&app, "/basket/read").await, "tea");

    // 2) Development cookie (`set_store(true)` + `renew()`) keeps its data across requests,
    // while bare `store=true` with no session cookie still cannot persist.
    let dev = SessionOptions::development();
    let dev_store = memory_store(&dev).await.unwrap();
    let dev_app = Router::new()
        .route(
            "/basket",
            get(|session: Session<SessionNullPool>| async move {
                session.set_store(true);
                session.set("item", "coffee");
                session.renew();
                "ok"
            }),
        )
        .route(
            "/basket/read",
            get(|session: Session<SessionNullPool>| async move {
                session.get::<String>("item").unwrap_or_else(String::new)
            }),
        )
        .layer(layer(dev_store, &dev));
    let mut dev_browser = Browser::new();
    assert_eq!(dev_browser.get(&dev_app, "/basket").await, "ok");
    assert_eq!(dev_browser.get(&dev_app, "/basket/read").await, "coffee");
    let anon_store_cookie = Request::builder()
        .uri("/basket/read")
        .header(header::COOKIE, "store=true")
        .body(Body::empty())
        .unwrap();
    let res = dev_app.oneshot(anon_store_cookie).await.unwrap();
    for cookie in res.headers().get_all(header::SET_COOKIE) {
        let cookie = cookie.to_str().unwrap();
        assert!(cookie.contains("Max-Age=0"), "got {cookie:?}");
    }
}
