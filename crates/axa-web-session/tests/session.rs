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

/// Signs in by a clock that runs ahead of this one by the milliseconds in the query, as
/// another replica's may.
async fn signed_in_ahead(session: Session<SessionNullPool>, query: RawQuery) {
    let ahead: u128 = query.0.unwrap().parse().unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    sign_in(&session);
    let at = u64::try_from(now.as_millis().checked_add(ahead).unwrap()).unwrap();
    session.set("axa.signed_in_at", at);
    session.set("name", "ada");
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
        .route("/signed-in-ahead", get(signed_in_ahead))
        .layer(layer(store, options))
}

fn production() -> SessionOptions {
    SessionOptions::production(&SIGNING, &DATABASE).unwrap()
}

/// A browser: it sends the cookies it was given, from one address.
#[derive(Clone, Debug)]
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
async fn a_sign_in_time_ahead_of_the_clock_is_allowed_for_skew_and_no_more() {
    let app = app(&production()).await;
    for (ahead, name) in [("10000", "ada"), ("60000", ""), ("86400000", "")] {
        let mut browser = Browser::new();
        browser
            .get(&app, &format!("/signed-in-ahead?{ahead}"))
            .await;
        assert_eq!(browser.get(&app, "/read").await, name, "{ahead} ms ahead");
    }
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

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "needs AXA_TEST_DB_URL"]
    async fn postgres_requests_at_once_share_a_session_and_do_not_end_it() {
        let url = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        let options = production().table_name("axa_test_at_once");
        let app = pg_app(&pool, &options).await;
        let mut browser = Browser::new();
        browser.get(&app, "/put").await;
        for round in 0_i32..20_i32 {
            let sent: Vec<_> = (0_i32..8_i32)
                .map(|_| {
                    let (app, mut browser) = (app.clone(), browser.clone());
                    tokio::spawn(async move { browser.get(&app, "/read").await })
                })
                .collect();
            for request in sent {
                assert_eq!(request.await.unwrap(), "plainly readable", "round {round}");
            }
        }
        sqlx::query("DROP TABLE axa_test_at_once")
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

/// Two routers over one database are two replicas.
mod replicas {
    use std::{
        collections::HashMap,
        sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        },
    };

    use axa_web_session::store;
    use axum::{extract::Path, http::StatusCode};
    use axum_session::{DatabaseError, DatabasePool};
    use tokio::sync::Notify;

    use super::*;

    /// A session database in memory, whose reads and deletes can be made to fail.
    #[derive(Debug, Clone, Default)]
    struct Rows {
        held: Arc<Mutex<HashMap<String, String>>>,
        loads_to_fail: Arc<AtomicUsize>,
        checks_to_fail: Arc<AtomicUsize>,
        loads_to_hang: Arc<AtomicUsize>,
        deletes_to_fail: Arc<AtomicUsize>,
        /// The next so many writes wait, saying so on `holding`, until told to on `go_on`.
        stores_to_hold: Arc<AtomicUsize>,
        holding: Arc<Notify>,
        go_on: Arc<Notify>,
    }

    /// Let the other requests run, as waiting for a real database does, for longer some times
    /// than others.
    async fn answering() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        for _ in 0..CALLS.fetch_add(1, Ordering::SeqCst) % 7 {
            tokio::task::yield_now().await;
        }
    }

    /// Take one from `left`, if there is one.
    fn take_one(left: &AtomicUsize) -> bool {
        let now = left.load(Ordering::SeqCst);
        if let Some(fewer) = now.checked_sub(1) {
            left.store(fewer, Ordering::SeqCst);
        }
        now > 0
    }

    fn down() -> DatabaseError {
        DatabaseError::GenericSelectError("the database is down".to_string())
    }

    impl Rows {
        /// Every row, those that mark a session ended among them.
        fn raw(&self) -> HashMap<String, String> {
            self.held.lock().unwrap().clone()
        }

        /// The rows that hold a session.
        fn all(&self) -> HashMap<String, String> {
            let mut rows = self.raw();
            rows.retain(|id, _| id.rsplit_once('.').is_none_or(|(_, mark)| mark != "ended"));
            rows
        }
    }

    #[async_trait::async_trait]
    impl DatabasePool for Rows {
        async fn initiate(&self, _: &str) -> Result<(), DatabaseError> {
            Ok(())
        }
        async fn count(&self, _: &str) -> Result<i64, DatabaseError> {
            Ok(i64::try_from(self.all().len()).unwrap())
        }
        async fn store(
            &self,
            id: &str,
            session: &str,
            _: i64,
            _: &str,
        ) -> Result<(), DatabaseError> {
            answering().await;
            if take_one(&self.stores_to_hold) {
                self.holding.notify_one();
                self.go_on.notified().await;
            }
            self.held
                .lock()
                .unwrap()
                .insert(id.to_string(), session.to_string());
            Ok(())
        }
        async fn load(&self, id: &str, table: &str) -> Result<Option<String>, DatabaseError> {
            assert_eq!(table, "crm_sessions");
            if take_one(&self.loads_to_hang) {
                std::future::pending::<()>().await;
            }
            answering().await;
            if take_one(&self.loads_to_fail) {
                return Err(down());
            }
            Ok(self.raw().get(id).cloned())
        }
        async fn delete_one_by_id(&self, id: &str, table: &str) -> Result<(), DatabaseError> {
            assert_eq!(table, "crm_sessions");
            answering().await;
            if take_one(&self.deletes_to_fail) {
                return Err(down());
            }
            self.held.lock().unwrap().remove(id);
            Ok(())
        }
        async fn exists(&self, id: &str, table: &str) -> Result<bool, DatabaseError> {
            assert_eq!(table, "crm_sessions");
            answering().await;
            if take_one(&self.checks_to_fail) {
                return Err(down());
            }
            Ok(self.raw().contains_key(id))
        }
        async fn delete_by_expiry(&self, _: &str) -> Result<Vec<String>, DatabaseError> {
            Ok(Vec::new())
        }
        async fn delete_all(&self, _: &str) -> Result<(), DatabaseError> {
            self.held.lock().unwrap().clear();
            Ok(())
        }
        async fn get_ids(&self, _: &str) -> Result<Vec<String>, DatabaseError> {
            Ok(self.all().into_keys().collect())
        }
        fn auto_handles_expiry(&self) -> bool {
            false
        }
    }

    /// What `/slow` waits on: it says it has begun, then waits to be let go. The `signed`
    /// and `finish` pair does the same for `/sign-in-slow`, once it has signed in.
    #[derive(Clone, Default)]
    struct Gate {
        begun: Arc<Notify>,
        go: Arc<Notify>,
        signed: Arc<Notify>,
        finish: Arc<Notify>,
    }

    async fn replica<T>(client: Option<T>, options: &SessionOptions, gate: &Gate) -> Router
    where
        T: DatabasePool + Clone + std::fmt::Debug + Send + Sync + 'static,
    {
        let gate = gate.clone();
        let signing = gate.clone();
        Router::new()
            .route(
                "/sign-in-slow",
                get(move |session: Session<T>| async move {
                    sign_in(&session);
                    session.set("name", "ada");
                    signing.signed.notify_one();
                    signing.finish.notified().await;
                }),
            )
            .route(
                "/put",
                get(|session: Session<T>| async move {
                    sign_in(&session);
                    session.set("name", "ada");
                }),
            )
            .route(
                "/read",
                get(|session: Session<T>| async move {
                    session.get::<String>("name").unwrap_or(String::new())
                }),
            )
            .route(
                "/rename",
                get(|session: Session<T>| async move { session.set("name", "grace") }),
            )
            .route(
                "/sign-out",
                get(|session: Session<T>| async move { sign_out(&session) }),
            )
            .route(
                "/add/{key}",
                get(|session: Session<T>, Path(key): Path<String>| async move {
                    session.set(&key, true);
                }),
            )
            .route(
                "/has/{key}",
                get(|session: Session<T>, Path(key): Path<String>| async move {
                    session.get::<bool>(&key).unwrap_or(false).to_string()
                }),
            )
            .route(
                "/raw",
                get(|session: Session<T>| async move {
                    session.set_store(true);
                    session.set("name", "raw");
                }),
            )
            .route(
                "/slow",
                get(move |session: Session<T>| async move {
                    gate.begun.notify_one();
                    gate.go.notified().await;
                    (
                        [(header::SET_COOKIE, "theme=blue")],
                        session.get::<String>("name").unwrap_or_else(String::new),
                    )
                }),
            )
            .layer(layer(store(client, options).await.unwrap(), options))
    }

    fn options() -> SessionOptions {
        production().table_name("crm_sessions")
    }

    /// Start `/slow` as `browser`, and answer once its handler is running.
    async fn start_slow(
        app: &Router,
        browser: &Browser,
        gate: &Gate,
    ) -> tokio::task::JoinHandle<Response<Body>> {
        let (app, browser) = (app.clone(), browser.clone());
        let slow = tokio::spawn(async move { browser.send(&app, "/slow").await });
        gate.begun.notified().await;
        slow
    }

    /// `first` stores the session. A visitor's requests run one at a time in a process, so
    /// only one already signed in can have a request running at a sign-in beside it.
    async fn sign_in_during_request(app: &Router, login: &Router, gate: &Gate, first: &str) {
        let mut browser = Browser::new();
        browser.get(app, first).await;
        assert_ne!(browser.get(app, "/read").await, "");
        let mut old = browser.clone();
        let slow = start_slow(app, &browser, gate).await;
        browser.get(login, "/put").await;
        gate.go.notify_one();
        let response = slow.await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let cookies: Vec<_> = response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .collect();
        assert_eq!(cookies, ["theme=blue"]);
        assert_eq!(browser.get(app, "/read").await, "ada");
        // A request already sent by the browser can reach a replica after
        // sign-in has completed, still carrying the previous cookie.
        let late = old.send(app, "/read").await;
        assert!(!late.headers().contains_key(header::SET_COOKIE));
        assert_eq!(old.get(app, "/read").await, "");
        // The old cookie must not prevent an explicit new sign-in either.
        old.get(login, "/put").await;
        assert_eq!(old.get(app, "/read").await, "ada");
    }

    #[tokio::test]
    async fn a_request_running_at_sign_in_leaves_the_new_cookie_alone() {
        let gate = Gate::default();
        let options = options().cookie_name("crm");
        let memory = replica(None::<SessionNullPool>, &options, &gate).await;
        sign_in_during_request(&memory, &memory, &gate, "/put").await;

        let rows = Rows::default();
        let first = replica(Some(rows.clone()), &options, &gate).await;
        let second = replica(Some(rows), &options, &gate).await;
        sign_in_during_request(&first, &first, &gate, "/put").await;
        sign_in_during_request(&first, &second, &gate, "/raw").await;
    }

    /// Start `/sign-in-slow` as `browser`, and answer once it has signed in.
    async fn start_sign_in(
        app: &Router,
        browser: &Browser,
        gate: &Gate,
    ) -> tokio::task::JoinHandle<Browser> {
        let (app, mut browser) = (app.clone(), browser.clone());
        let login = tokio::spawn(async move {
            browser.get(&app, "/sign-in-slow").await;
            browser
        });
        gate.signed.notified().await;
        login
    }

    /// Start `/read` as `browser`, and give it time to answer, if nothing holds it back.
    async fn start_read(
        app: &Router,
        browser: &Browser,
    ) -> tokio::task::JoinHandle<(String, Browser)> {
        let (app, mut browser) = (app.clone(), browser.clone());
        let read = tokio::spawn(async move {
            let body = browser.get(&app, "/read").await;
            (body, browser)
        });
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        read
    }

    /// Whoever planted a visitor's session holds its cookie, and sends it while the victim
    /// signs in. They must get neither what sign-in stores, nor the new cookie.
    async fn planted_session_at_sign_in<T>(client: Option<T>)
    where
        T: DatabasePool + Clone + std::fmt::Debug + Send + Sync + 'static,
    {
        let gate = Gate::default();
        let app = replica(client, &options(), &gate).await;
        let mut planted = Browser::new();
        planted.get(&app, "/raw").await;
        // Sent twice over, the same cookie names the same session another way.
        let mut doubled = planted.clone();
        doubled.cookies.extend(planted.cookies.clone());
        for attacker in [planted.clone(), doubled] {
            let login = start_sign_in(&app, &planted, &gate).await;
            let read = start_read(&app, &attacker).await;
            gate.finish.notify_one();
            let mut victim = login.await.unwrap();
            let (body, mut attacker) = read.await.unwrap();
            assert_ne!(body, "ada", "read during sign-in");
            assert_ne!(attacker.get(&app, "/read").await, "ada", "kept a session");
            assert_eq!(victim.get(&app, "/read").await, "ada", "lost the sign-in");
            planted = Browser::new();
            planted.get(&app, "/raw").await;
        }
    }

    #[tokio::test]
    async fn a_planted_session_gains_nothing_from_a_sign_in() {
        planted_session_at_sign_in(None::<SessionNullPool>).await;
        planted_session_at_sign_in(Some(Rows::default())).await;
    }

    /// A sign-in that never answers must not leave the identifier it began with signed in,
    /// for those waiting on it or those who come after.
    async fn dropped_sign_in<T>(client: Option<T>)
    where
        T: DatabasePool + Clone + std::fmt::Debug + Send + Sync + 'static,
    {
        let gate = Gate::default();
        let app = replica(client, &options(), &gate).await;
        for first in ["/raw", "/add/basket"] {
            let mut planted = Browser::new();
            planted.get(&app, first).await;
            let login = start_sign_in(&app, &planted, &gate).await;
            let read = start_read(&app, &planted).await;
            login.abort();
            assert!(login.await.unwrap_err().is_cancelled());
            let (body, mut attacker) = read.await.unwrap();
            assert_ne!(body, "ada", "read by one waiting");
            assert_ne!(attacker.get(&app, "/read").await, "ada", "left signed in");
            assert_ne!(planted.get(&app, "/read").await, "ada", "left signed in");
        }
    }

    #[tokio::test]
    async fn a_dropped_sign_in_signs_nobody_in() {
        dropped_sign_in(None::<SessionNullPool>).await;
        dropped_sign_in(Some(Rows::default())).await;
    }

    /// The same where the planted session is signed in already, so its requests run beside
    /// the sign-in. One that ends first must not take the new cookie with it, nor keep what
    /// the sign-in stored under the old identifier.
    async fn planted_signed_in_session<T>(client: Option<T>)
    where
        T: DatabasePool + Clone + std::fmt::Debug + Send + Sync + 'static,
    {
        let gate = Gate::default();
        let app = replica(client, &options(), &gate).await;
        for finishes in [true, false] {
            let mut planted = Browser::new();
            planted.get(&app, "/put").await;
            planted.get(&app, "/rename").await;
            let slow = start_slow(&app, &planted, &gate).await;
            let login = start_sign_in(&app, &planted, &gate).await;
            gate.go.notify_one();
            let response = slow.await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let cookies: Vec<_> = response
                .headers()
                .get_all(header::SET_COOKIE)
                .iter()
                .collect();
            assert_eq!(cookies, ["theme=blue"]);
            if finishes {
                gate.finish.notify_one();
                let mut victim = login.await.unwrap();
                assert_eq!(victim.get(&app, "/read").await, "ada");
                assert_eq!(planted.get(&app, "/read").await, "");
            } else {
                login.abort();
                assert!(login.await.unwrap_err().is_cancelled());
                assert_ne!(planted.get(&app, "/read").await, "ada");
            }
        }
    }

    #[tokio::test]
    async fn a_sign_out_beside_a_sign_in_still_deletes_the_row() {
        let (rows, gate) = (Rows::default(), Gate::default());
        let app = replica(Some(rows.clone()), &options(), &gate).await;
        let mut browser = Browser::new();
        browser.get(&app, "/put").await;
        let mut stolen = browser.clone();
        let login = start_sign_in(&app, &browser, &gate).await;
        browser.get(&app, "/sign-out").await;
        assert_eq!(rows.all().len(), 0);
        login.abort();
        assert!(login.await.unwrap_err().is_cancelled());
        assert_eq!(stolen.get(&app, "/read").await, "");
        assert_eq!(rows.all().len(), 0);
    }

    #[tokio::test]
    async fn a_request_beside_a_sign_in_takes_neither_its_cookie_nor_its_data() {
        planted_signed_in_session(None::<SessionNullPool>).await;
        planted_signed_in_session(Some(Rows::default())).await;
    }

    #[cfg(feature = "postgres")]
    #[tokio::test]
    #[ignore = "needs AXA_TEST_DB_URL"]
    async fn sign_in_replaces_the_cookie_across_postgres_replicas() {
        let url = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        let gate = Gate::default();
        let options = production().table_name("axa_test_sign_in");
        let client = axa_web_session::SessionPgPool::from(pool.clone());
        let first = replica(Some(client.clone()), &options, &gate).await;
        let second = replica(Some(client), &options, &gate).await;
        sign_in_during_request(&first, &second, &gate, "/raw").await;
        sqlx::query("DROP TABLE axa_test_sign_in")
            .execute(&pool)
            .await
            .unwrap();
    }

    /// The store is named `crm_sessions`, as the other tests of these scenarios have it.
    #[cfg(feature = "postgres")]
    #[tokio::test]
    #[ignore = "needs AXA_TEST_DB_URL"]
    async fn a_sign_in_is_kept_to_its_own_request_on_postgres() {
        let url = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        let client = axa_web_session::SessionPgPool::from(pool.clone());
        planted_session_at_sign_in(Some(client.clone())).await;
        dropped_sign_in(Some(client.clone())).await;
        planted_signed_in_session(Some(client)).await;
        sqlx::query("DROP TABLE crm_sessions")
            .execute(&pool)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn signing_out_on_one_replica_signs_out_on_all() {
        let (rows, gate) = (Rows::default(), Gate::default());
        let first = replica(Some(rows.clone()), &options(), &gate).await;
        let second = replica(Some(rows.clone()), &options(), &gate).await;
        let mut browser = Browser::new();
        browser.get(&first, "/put").await;
        assert_eq!(browser.get(&second, "/read").await, "ada");
        let mut stolen = browser.clone();
        browser.get(&first, "/sign-out").await;
        assert_eq!(stolen.get(&second, "/read").await, "");
        assert_eq!(rows.all().len(), 0);
    }

    /// Send `rounds` lots of eight requests at once with one cookie, as a page does, each lot
    /// while the one before may still be ending.
    async fn requests_at_once(rounds: usize) {
        let (rows, gate) = (Rows::default(), Gate::default());
        let app = replica(Some(rows.clone()), &options(), &gate).await;
        let mut browser = Browser::new();
        browser.get(&app, "/put").await;
        for round in 0..rounds {
            let sent: Vec<_> = (0_i32..8_i32)
                .map(|_| {
                    let (app, mut browser) = (app.clone(), browser.clone());
                    tokio::spawn(async move { browser.get(&app, "/read").await })
                })
                .collect();
            for request in sent {
                assert_eq!(request.await.unwrap(), "ada", "round {round}");
            }
            assert_eq!(rows.all().len(), 1, "round {round}");
        }
        assert_eq!(browser.get(&app, "/read").await, "ada");
    }

    #[tokio::test]
    async fn requests_at_once_share_a_session_and_do_not_end_it() {
        requests_at_once(5).await;
    }

    /// The same with sessions in memory alone.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn requests_at_once_do_not_end_a_session_in_memory() {
        let app = replica(None::<SessionNullPool>, &options(), &Gate::default()).await;
        let mut browser = Browser::new();
        browser.get(&app, "/put").await;
        for _ in 0_i32..50_i32 {
            send_at_once(&app, &browser, vec!["/read".to_string(); 8]).await;
            assert_eq!(browser.get(&app, "/read").await, "ada");
        }
    }

    /// On several threads, where one request can come between any two steps of another.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn requests_at_once_on_several_threads_do_not_end_a_session() {
        requests_at_once(200).await;
    }

    /// Send each of `paths` at once with the cookies of `browser`, and wait for them all.
    async fn send_at_once(app: &Router, browser: &Browser, paths: Vec<String>) {
        let sent: Vec<_> = paths
            .into_iter()
            .map(|path| {
                let (app, browser) = (app.clone(), browser.clone());
                tokio::spawn(async move { browser.send(&app, &path).await })
            })
            .collect();
        for request in sent {
            assert_eq!(request.await.unwrap().status(), StatusCode::OK);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn requests_at_once_that_change_a_session_keep_each_others_changes() {
        let (rows, gate) = (Rows::default(), Gate::default());
        let app = replica(Some(rows.clone()), &options(), &gate).await;
        let mut browser = Browser::new();
        browser.get(&app, "/put").await;
        for round in 0_i32..50_i32 {
            let keys: Vec<_> = (0_i32..8_i32).map(|key| format!("{round}-{key}")).collect();
            let adds = keys.iter().map(|key| format!("/add/{key}")).collect();
            send_at_once(&app, &browser, adds).await;
            for key in keys {
                let held = browser.get(&app, &format!("/has/{key}")).await;
                assert_eq!(held, "true", "{key}");
            }
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_sign_out_among_requests_at_once_ends_the_session() {
        let (rows, gate) = (Rows::default(), Gate::default());
        let app = replica(Some(rows.clone()), &options(), &gate).await;
        for round in 0_i32..100_i32 {
            let mut browser = Browser::new();
            browser.get(&app, "/put").await;
            let mut paths = vec!["/read".to_string(); 7];
            paths.insert(3, "/sign-out".to_string());
            send_at_once(&app, &browser, paths).await;
            assert_eq!(rows.all().len(), 0, "round {round}");
            assert_eq!(browser.get(&app, "/read").await, "");
        }
    }

    #[tokio::test]
    async fn a_request_dropped_as_it_loads_does_not_hold_up_the_next() {
        let (rows, gate) = (Rows::default(), Gate::default());
        let app = replica(Some(rows.clone()), &options(), &gate).await;
        let mut browser = Browser::new();
        browser.get(&app, "/put").await;
        rows.loads_to_hang.store(1, Ordering::SeqCst);
        let hung = {
            let (app, browser) = (app.clone(), browser.clone());
            tokio::spawn(async move { browser.send(&app, "/read").await })
        };
        while rows.loads_to_hang.load(Ordering::SeqCst) > 0 {
            tokio::task::yield_now().await;
        }
        let next = {
            let (app, mut browser) = (app.clone(), browser.clone());
            tokio::spawn(async move { browser.get(&app, "/read").await })
        };
        answering().await;
        hung.abort();
        assert!(hung.await.unwrap_err().is_cancelled());
        let read = tokio::time::timeout(std::time::Duration::from_secs(5), next).await;
        assert_eq!(read.expect("held up").unwrap(), "ada");
        assert_eq!(rows.all().len(), 1);
    }

    #[tokio::test]
    async fn a_production_row_shows_nothing_of_its_session() {
        let in_the_clear = SessionOptions::development().table_name("crm_sessions");
        for (options, readable) in [(options(), false), (in_the_clear, true)] {
            let (rows, gate) = (Rows::default(), Gate::default());
            let app = replica(Some(rows.clone()), &options, &gate).await;
            let mut browser = Browser::new();
            browser.get(&app, "/put").await;
            assert_eq!(rows.all().len(), 1);
            assert!(
                rows.all()
                    .values()
                    .all(|row| row.contains("ada") == readable)
            );
            assert_eq!(browser.get(&app, "/read").await, "ada");
        }
    }

    /// A cookie whose session is gone makes no visitor less than one with no cookie.
    #[tokio::test]
    async fn a_visitor_with_an_old_cookie_is_stored_only_when_every_visitor_is() {
        for (options, name) in [(options(), ""), (options().store_every_visitor(), "grace")] {
            let (rows, gate) = (Rows::default(), Gate::default());
            let app = replica(Some(rows.clone()), &options, &gate).await;
            let mut browser = Browser::new();
            browser.get(&app, "/put").await;
            rows.held.lock().unwrap().clear();
            browser.get(&app, "/rename").await;
            assert_eq!(browser.get(&app, "/read").await, name);
            assert_eq!(rows.all().len(), usize::from(!name.is_empty()));
        }
    }

    #[tokio::test]
    async fn a_change_on_one_replica_is_seen_on_all() {
        let (rows, gate) = (Rows::default(), Gate::default());
        let first = replica(Some(rows.clone()), &options(), &gate).await;
        let second = replica(Some(rows.clone()), &options(), &gate).await;
        let mut browser = Browser::new();
        browser.get(&first, "/put").await;
        assert_eq!(browser.get(&second, "/read").await, "ada");
        browser.get(&first, "/rename").await;
        assert_eq!(browser.get(&second, "/read").await, "grace");
    }

    /// Drop a request while its handler runs, then sign out.
    async fn sign_out_after_a_dropped_request<T>(client: Option<T>)
    where
        T: DatabasePool + Clone + std::fmt::Debug + Send + Sync + 'static,
    {
        let gate = Gate::default();
        let app = replica(client, &options(), &gate).await;
        let mut browser = Browser::new();
        browser.get(&app, "/put").await;
        let slow = start_slow(&app, &browser, &gate).await;
        slow.abort();
        assert!(slow.await.unwrap_err().is_cancelled());
        assert_eq!(browser.get(&app, "/read").await, "ada");
        let mut stolen = browser.clone();
        browser.get(&app, "/sign-out").await;
        assert_eq!(stolen.get(&app, "/read").await, "");
    }

    #[tokio::test]
    async fn a_dropped_request_does_not_stop_a_later_sign_out() {
        let rows = Rows::default();
        sign_out_after_a_dropped_request(Some(rows.clone())).await;
        assert_eq!(rows.all().len(), 0);
        sign_out_after_a_dropped_request(None::<SessionNullPool>).await;
    }

    /// The same, with another request still running, so the store they share is kept.
    #[tokio::test]
    async fn a_sign_out_beside_dropped_and_running_requests_deletes_the_row() {
        let (rows, gate) = (Rows::default(), Gate::default());
        let app = replica(Some(rows.clone()), &options(), &gate).await;
        let mut browser = Browser::new();
        browser.get(&app, "/put").await;
        let running = start_slow(&app, &browser, &gate).await;
        let dropped = start_slow(&app, &browser, &gate).await;
        dropped.abort();
        assert!(dropped.await.unwrap_err().is_cancelled());
        let mut stolen = browser.clone();
        browser.get(&app, "/sign-out").await;
        assert_eq!(rows.all().len(), 0);
        assert_eq!(stolen.get(&app, "/read").await, "");
        gate.go.notify_waiters();
        running.await.unwrap();
        assert_eq!(rows.all().len(), 0);
        assert_eq!(stolen.get(&app, "/read").await, "");
    }

    #[tokio::test]
    async fn a_request_running_at_sign_out_does_not_bring_the_session_back() {
        let (rows, gate) = (Rows::default(), Gate::default());
        let first = replica(Some(rows.clone()), &options(), &gate).await;
        let second = replica(Some(rows.clone()), &options(), &gate).await;
        let mut browser = Browser::new();
        browser.get(&first, "/put").await;
        let mut stolen = browser.clone();
        let slow = start_slow(&second, &browser, &gate).await;
        browser.get(&first, "/sign-out").await;
        gate.go.notify_one();
        let response = slow.await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(rows.all().len(), 0);
        assert_eq!(stolen.get(&second, "/read").await, "");
    }

    #[tokio::test]
    async fn a_request_that_joins_a_running_one_leaves_it_its_session() {
        let (rows, gate) = (Rows::default(), Gate::default());
        let app = replica(Some(rows.clone()), &options(), &gate).await;
        let mut browser = Browser::new();
        browser.get(&app, "/put").await;
        let slow = start_slow(&app, &browser, &gate).await;
        assert_eq!(browser.get(&app, "/read").await, "ada");
        browser.get(&app, "/rename").await;
        gate.go.notify_one();
        let body = to_bytes(slow.await.unwrap().into_body(), 4096).await;
        assert_eq!(body.unwrap(), "grace");
        assert_eq!(browser.get(&app, "/read").await, "grace");
    }

    /// A long request keeps its session in memory, and one that joins it must not be
    /// answered from there once the session has ended elsewhere.
    #[tokio::test]
    async fn a_request_beside_a_running_one_sees_a_sign_out_on_another_replica() {
        let (rows, gate) = (Rows::default(), Gate::default());
        let first = replica(Some(rows.clone()), &options(), &gate).await;
        let second = replica(Some(rows.clone()), &options(), &gate).await;
        let mut browser = Browser::new();
        browser.get(&first, "/put").await;
        let mut stolen = browser.clone();
        let slow = start_slow(&second, &browser, &gate).await;
        assert_eq!(stolen.get(&second, "/read").await, "ada");
        browser.get(&first, "/sign-out").await;
        assert_eq!(stolen.clone().get(&second, "/read").await, "");
        gate.go.notify_one();
        assert_eq!(slow.await.unwrap().status(), StatusCode::OK);
        assert_eq!(rows.all().len(), 0);
        assert_eq!(stolen.get(&second, "/read").await, "");
    }

    /// The sign-out lands between a request on another replica finding the row there and
    /// writing it.
    #[tokio::test]
    async fn a_write_that_follows_a_sign_out_does_not_bring_the_session_back() {
        let (rows, gate) = (Rows::default(), Gate::default());
        let first = replica(Some(rows.clone()), &options(), &gate).await;
        let second = replica(Some(rows.clone()), &options(), &gate).await;
        let mut browser = Browser::new();
        browser.get(&first, "/put").await;
        let mut stolen = browser.clone();
        rows.stores_to_hold.store(1, Ordering::SeqCst);
        let read = {
            let (app, browser) = (second.clone(), browser.clone());
            tokio::spawn(async move { browser.send(&app, "/read").await })
        };
        rows.holding.notified().await;
        browser.get(&first, "/sign-out").await;
        rows.go_on.notify_one();
        assert_eq!(read.await.unwrap().status(), StatusCode::OK);
        assert_eq!(stolen.clone().get(&first, "/read").await, "");
        assert_eq!(stolen.get(&second, "/read").await, "");
    }

    /// A request that only reads must not undo what another replica changed meanwhile,
    /// nor must one that joins it and is answered from what it read.
    #[tokio::test]
    async fn a_request_that_changes_nothing_does_not_undo_a_change_on_another_replica() {
        let (rows, gate) = (Rows::default(), Gate::default());
        let first = replica(Some(rows.clone()), &options(), &gate).await;
        let second = replica(Some(rows.clone()), &options(), &gate).await;
        for joining in [false, true] {
            let mut browser = Browser::new();
            browser.get(&first, "/put").await;
            let slow = start_slow(&second, &browser, &gate).await;
            browser.get(&first, "/rename").await;
            if joining {
                browser.get(&second, "/read").await;
                assert_eq!(browser.get(&first, "/read").await, "grace", "joined");
            }
            gate.go.notify_one();
            assert_eq!(slow.await.unwrap().status(), StatusCode::OK);
            assert_eq!(browser.get(&first, "/read").await, "grace");
        }
    }

    #[tokio::test]
    async fn a_session_that_cannot_be_read_is_kept() {
        let (rows, gate) = (Rows::default(), Gate::default());
        let app = replica(Some(rows.clone()), &options(), &gate).await;
        let mut browser = Browser::new();
        browser.get(&app, "/put").await;
        // One failure is made up for by reading again.
        rows.loads_to_fail.store(1, Ordering::SeqCst);
        assert_eq!(browser.get(&app, "/read").await, "ada");
        // More are not, and the row stays as it was.
        let before = rows.all();
        rows.loads_to_fail.store(2, Ordering::SeqCst);
        let response = browser.send(&app, "/read").await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.headers()[header::RETRY_AFTER], "1");
        assert!(response.headers().get(header::SET_COOKIE).is_none());
        assert_eq!(rows.all(), before);
        assert_eq!(browser.get(&app, "/read").await, "ada");
    }

    #[tokio::test]
    async fn a_failed_session_check_neither_writes_nor_clears_cookies() {
        let (rows, gate) = (Rows::default(), Gate::default());
        let app = replica(Some(rows.clone()), &options(), &gate).await;
        let mut browser = Browser::new();
        browser.get(&app, "/put").await;
        let before = rows.all();

        // First fail while settling an update, then while joining another request.
        let failed_update = async || {
            rows.checks_to_fail.store(1, Ordering::SeqCst);
            let response = browser.send(&app, "/rename").await;
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(response.headers()[header::RETRY_AFTER], "1");
            assert!(!response.headers().contains_key(header::SET_COOKIE));
            assert_eq!(rows.all(), before);
        };
        failed_update().await;
        let running = start_slow(&app, &browser, &gate).await;
        failed_update().await;
        gate.go.notify_one();
        assert_eq!(running.await.unwrap().status(), StatusCode::OK);
        assert_eq!(browser.get(&app, "/read").await, "ada");
    }

    #[tokio::test]
    async fn a_sign_out_the_database_refuses_says_so() {
        let (rows, gate) = (Rows::default(), Gate::default());
        let app = replica(Some(rows.clone()), &options(), &gate).await;
        let mut browser = Browser::new();
        browser.get(&app, "/put").await;
        rows.deletes_to_fail.store(1, Ordering::SeqCst);
        let response = browser.send(&app, "/sign-out").await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        // The session goes on, and signing out again ends it.
        assert_eq!(browser.get(&app, "/read").await, "ada");
        browser.get(&app, "/sign-out").await;
        assert_eq!(rows.all().len(), 0);
    }

    /// A row `axum_session` was told to keep, without this crate's functions, as an
    /// earlier version wrote it.
    #[tokio::test]
    async fn a_row_with_no_mark_is_still_read() {
        let (rows, gate) = (Rows::default(), Gate::default());
        let options = SessionOptions::development().table_name("crm_sessions");
        let app = replica(Some(rows.clone()), &options, &gate).await;
        let mut browser = Browser::new();
        browser.get(&app, "/raw").await;
        for row in rows.held.lock().unwrap().values_mut() {
            assert!(row.contains("axa.kept"), "{row}");
            *row = row.replace("\"axa.kept\":\"true\"", "\"other\":\"true\"");
            assert!(!row.contains("axa.kept"), "{row}");
        }
        assert_eq!(browser.get(&app, "/read").await, "raw");
    }

    #[tokio::test]
    async fn the_layer_shows_no_cookie_or_session() {
        let rows = Rows::default();
        let store = store(Some(rows), &options()).await.unwrap();
        let shown = format!("{:?}", layer(store, &options()));
        assert!(shown.contains("SessionScope { .. }"), "{shown}");
        assert!(!shown.contains("crm_sessions"), "{shown}");
    }

    #[tokio::test]
    async fn an_expired_session_with_store_every_visitor_renews_its_session() {
        let options = SessionOptions::development()
            .store_every_visitor()
            .sign_in_lifetime(std::time::Duration::from_millis(120));
        let app = app(&options).await;
        let mut browser = Browser::new();
        browser.get(&app, "/put").await;
        assert_eq!(browser.get(&app, "/read").await, "ada");
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert_eq!(browser.get(&app, "/read").await, "");
    }
}
