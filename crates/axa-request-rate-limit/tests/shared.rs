#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "RCA-SCOPE-4: tests may unwrap"
)]
//! Limits shared across replicas. The Postgres and Redis tests are ignored by default:
//!
//! ```sh
//! AXA_TEST_DB_URL=postgres://... AXA_TEST_REDIS_URL=redis://localhost:6379 \
//!   cargo test -p axa-request-rate-limit --all-features -- --ignored --test-threads=1
//! ```
#![cfg(all(feature = "postgres", feature = "redis"))]

use std::{net::IpAddr, num::NonZeroU32, time::Duration};

use axa_request_rate_limit::{
    Verdict,
    shared::{SetupError, SharedLimiter, Store, WhenDown, by_client_shared},
};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header::RETRY_AFTER},
    middleware::from_fn_with_state,
    routing::get,
};
use tower::ServiceExt;

const SECRET: [u8; 32] = [7; 32];

fn n(value: u32) -> NonZeroU32 {
    NonZeroU32::new(value).unwrap()
}

async fn postgres() -> Store {
    let url = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    let pool = sqlx::PgPool::connect(&url).await.unwrap();
    sqlx::query("DROP TABLE IF EXISTS axa_rate_limits")
        .execute(&pool)
        .await
        .unwrap();
    Store::postgres(pool).await.unwrap()
}

async fn redis_store() -> Store {
    let url = std::env::var("AXA_TEST_REDIS_URL").expect("AXA_TEST_REDIS_URL");
    let client = redis::Client::open(url).unwrap();
    let mut connection = redis::aio::ConnectionManager::new(client).await.unwrap();
    let _: () = redis::cmd("FLUSHDB")
        .query_async(&mut connection)
        .await
        .unwrap();
    Store::redis(connection)
}

/// Two replicas, three requests a minute, sharing one store.
async fn replicas_share_one_limit(store: Store) {
    let one =
        SharedLimiter::new(store.clone(), "api", n(3), n(60), &SECRET, WhenDown::Refuse).unwrap();
    let two = SharedLimiter::new(store, "api", n(3), n(60), &SECRET, WhenDown::Refuse).unwrap();
    let client = "203.0.113.7".parse::<IpAddr>().unwrap();
    for (replica, remaining) in [(&one, 2), (&two, 1), (&one, 0)] {
        let verdict = replica.check(Some(client)).await.unwrap();
        assert!(verdict.allowed);
        assert_eq!(verdict.remaining, remaining);
        assert!(verdict.reset_seconds >= 1 && verdict.reset_seconds <= 60);
    }
    let refused = two.check(Some(client)).await.unwrap();
    assert!(!refused.allowed && refused.first_refusal);
    let again = one.check(Some(client)).await.unwrap();
    assert!(!again.allowed && !again.first_refusal);
    let other = "203.0.113.8".parse::<IpAddr>().unwrap();
    assert!(
        one.check(Some(other)).await.unwrap().allowed,
        "another client"
    );
}

async fn a_window_ends(store: Store) {
    let limiter =
        SharedLimiter::new(store, "short", n(1), n(1), &SECRET, WhenDown::Refuse).unwrap();
    assert!(limiter.check("k").await.unwrap().allowed);
    let mut refused = false;
    for _ in 0_i32..5_i32 {
        if !limiter.check("k").await.unwrap().allowed {
            refused = true;
            break;
        }
    }
    assert!(refused, "the second in a window is refused");
    tokio::time::sleep(Duration::from_millis(2100)).await;
    assert!(limiter.check("k").await.unwrap().allowed, "a new window");
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn postgres_replicas_share_one_limit_and_store_no_address() {
    let store = postgres().await;
    // Windows are fixed, from the epoch, so a minute that ends during the test would
    // rightly be purged too. Start with time enough left in this minute.
    let into_minute = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        % 60;
    if into_minute > 40 {
        tokio::time::sleep(Duration::from_secs(61 - into_minute)).await;
    }
    replicas_share_one_limit(store.clone()).await;
    let Store::Postgres(pool) = &store else {
        panic!("a Postgres store")
    };
    let keys: Vec<String> = sqlx::query_scalar("SELECT key FROM axa_rate_limits")
        .fetch_all(pool)
        .await
        .unwrap();
    assert_eq!(keys.len(), 2);
    assert!(
        keys.iter()
            .all(|key| key.starts_with("api:") && !key.contains("203.0.113")),
        "{keys:?}"
    );
    a_window_ends(store.clone()).await;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert_eq!(
        store.purge(n(1)).await.unwrap(),
        1,
        "the ended one-second window is purged, and the open minute windows kept"
    );
    assert_eq!(
        store.purge(n(1)).await.unwrap(),
        0,
        "nothing is left to purge"
    );
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_purge_keeps_a_longer_limit_s_open_window() {
    let store = postgres().await;
    let hourly = SharedLimiter::new(
        store.clone(),
        "login",
        n(2),
        n(3600),
        &SECRET,
        WhenDown::Refuse,
    )
    .unwrap();
    let short = SharedLimiter::new(
        store.clone(),
        "short",
        n(1),
        n(1),
        &SECRET,
        WhenDown::Refuse,
    )
    .unwrap();
    assert_eq!(hourly.check("k").await.unwrap().remaining, 1);
    assert!(short.check("k").await.unwrap().allowed);
    tokio::time::sleep(Duration::from_millis(2100)).await;
    assert_eq!(
        store.purge(n(1)).await.unwrap(),
        1,
        "only the ended short window"
    );
    assert_eq!(
        hourly.check("k").await.unwrap().remaining,
        0,
        "the hourly count survived the purge"
    );
}

/// A request through `by_client_shared`: its status, and its `RateLimit-Remaining`.
async fn through(app: &Router) -> (StatusCode, Option<String>) {
    let response = app
        .clone()
        .oneshot(Request::get("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let remaining = response
        .headers()
        .get("ratelimit-remaining")
        .map(|value| value.to_str().unwrap().to_string());
    (response.status(), remaining)
}

#[tokio::test]
#[ignore = "needs AXA_TEST_REDIS_URL"]
async fn the_middleware_lets_a_request_through_within_the_limit_and_refuses_past_it() {
    let limiter = SharedLimiter::new(
        redis_store().await,
        "mw",
        n(1),
        n(60),
        &SECRET,
        WhenDown::Refuse,
    )
    .unwrap();
    let app = Router::new()
        .route("/", get(|| async { "ok" }))
        .layer(from_fn_with_state(limiter, by_client_shared));
    assert_eq!(through(&app).await, (StatusCode::OK, Some("0".to_string())));
    assert_eq!(
        through(&app).await,
        (StatusCode::TOO_MANY_REQUESTS, Some("0".to_string()))
    );
}

#[tokio::test]
#[ignore = "needs AXA_TEST_REDIS_URL"]
async fn an_outer_shared_limiter_leaves_an_inner_refusal_as_it_was() {
    let shared = |store, name: &str, limit| {
        SharedLimiter::new(store, name, n(limit), n(60), &SECRET, WhenDown::Refuse).unwrap()
    };
    let store = redis_store().await;
    let app = Router::new()
        .route("/", get(|| async { "ok" }))
        .layer(from_fn_with_state(
            shared(store.clone(), "inner", 1),
            by_client_shared,
        ))
        .layer(from_fn_with_state(
            shared(store, "outer", 100),
            by_client_shared,
        ));
    let ask = || Request::get("/").body(Body::empty()).unwrap();
    let served = app.clone().oneshot(ask()).await.unwrap();
    assert_eq!(served.extensions().get::<Verdict>().unwrap().limit, 100);
    let refused = app.oneshot(ask()).await.unwrap();
    assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
    let verdict = refused.extensions().get::<Verdict>().unwrap();
    assert!(!verdict.allowed, "{verdict:?}");
    assert_eq!(verdict.limit, 1);
    assert_eq!(refused.headers()["ratelimit-limit"], "1");
}

#[tokio::test]
#[ignore = "needs AXA_TEST_REDIS_URL"]
async fn redis_replicas_share_one_limit_and_a_window_ends() {
    replicas_share_one_limit(redis_store().await).await;
    a_window_ends(redis_store().await).await;
}

fn unreachable_store() -> Store {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(200))
        .connect_lazy("postgres://axa:axa@127.0.0.1:1/axa")
        .unwrap();
    Store::Postgres(pool)
}

async fn status_when_down(when_down: WhenDown) -> (StatusCode, Option<String>, String) {
    let limiter =
        SharedLimiter::new(unreachable_store(), "api", n(3), n(60), &SECRET, when_down).unwrap();
    let app = Router::new()
        .route("/", get(|| async { "ok" }))
        .layer(from_fn_with_state(limiter, by_client_shared));
    let response = app
        .oneshot(Request::get("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let retry = response
        .headers()
        .get(RETRY_AFTER)
        .map(|value| value.to_str().unwrap().to_string());
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    (status, retry, String::from_utf8(body.to_vec()).unwrap())
}

#[tokio::test]
async fn the_service_chooses_what_a_store_outage_does() {
    let (status, _, body) = status_when_down(WhenDown::Allow).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "ok"));
    let (status, retry, body) = status_when_down(WhenDown::Refuse).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(retry.as_deref(), Some("5"));
    assert!(body.contains("rate_limit_unavailable"), "{body}");
}

/// A store that is down, or that takes a connection and never answers, with its client's
/// own time limits as they come.
#[tokio::test]
async fn a_store_that_does_not_answer_holds_a_request_a_second() {
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = silent.local_addr().unwrap().port();
    let lazy =
        |port: u16| sqlx::PgPool::connect_lazy(&format!("postgres://axa@127.0.0.1:{port}/axa"));
    for (what, store) in [
        (
            "redis down",
            Store::connect_redis("redis://127.0.0.1:1").unwrap(),
        ),
        (
            "redis silent",
            Store::connect_redis(&format!("redis://127.0.0.1:{port}")).unwrap(),
        ),
        ("postgres down", Store::Postgres(lazy(1).unwrap())),
        ("postgres silent", Store::Postgres(lazy(port).unwrap())),
    ] {
        let limiter =
            SharedLimiter::new(store, "api", n(3), n(60), &SECRET, WhenDown::Allow).unwrap();
        let began = std::time::Instant::now();
        assert!(limiter.check("k").await.is_err(), "{what}");
        let took = began.elapsed();
        assert!(took < Duration::from_secs(3), "{what} took {took:?}");
    }
}

#[tokio::test]
async fn a_short_secret_or_a_bad_name_is_refused() {
    let short = SharedLimiter::new(
        unreachable_store(),
        "api",
        n(1),
        n(1),
        &[1; 31],
        WhenDown::Allow,
    );
    assert_eq!(short.unwrap_err(), SetupError::ShortSecret);
    for name in ["", "a b", "a:b", &"x".repeat(65)] {
        let bad = SharedLimiter::new(
            unreachable_store(),
            name,
            n(1),
            n(1),
            &SECRET,
            WhenDown::Allow,
        );
        assert_eq!(bad.unwrap_err(), SetupError::BadName, "{name}");
    }
}

/// A statement that waits for the row's lock from one window into the next.
#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_count_that_waited_for_its_row_does_not_reset_the_next_window() {
    let store = postgres().await;
    let url = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    let pool = sqlx::PgPool::connect(&url).await.unwrap();
    let limiter =
        SharedLimiter::new(store, "late", n(100), n(2), &SECRET, WhenDown::Refuse).unwrap();
    assert!(limiter.check("k").await.unwrap().allowed);
    // Hold the row, in the window after this one and with 50 counted in it.
    let mut held = pool.begin().await.unwrap();
    sqlx::query("UPDATE axa_rate_limits SET window_index = window_index + 1, count = 50")
        .execute(&mut *held)
        .await
        .unwrap();
    let ends: i64 = sqlx::query_scalar("SELECT window_index * 2 FROM axa_rate_limits")
        .fetch_one(&mut *held)
        .await
        .unwrap();
    // Ask just before that window opens, as a count waits a second at most, and let go once
    // it is open.
    let until = "SELECT pg_sleep(greatest($1 - extract(epoch FROM clock_timestamp()), 0) + $2)";
    let mut late = None;
    for past in [-0.3_f64, 0.2_f64] {
        sqlx::query(until)
            .bind(ends)
            .bind(past)
            .execute(&mut *held)
            .await
            .unwrap();
        let limiter = limiter.clone();
        late.get_or_insert_with(|| tokio::spawn(async move { limiter.check("k").await.unwrap() }));
    }
    held.commit().await.unwrap();
    let late = late.unwrap();
    let verdict = late.await.unwrap();
    assert_eq!(verdict.remaining, 49, "{verdict:?}");
    assert!((1..=2).contains(&verdict.reset_seconds), "{verdict:?}");
}
