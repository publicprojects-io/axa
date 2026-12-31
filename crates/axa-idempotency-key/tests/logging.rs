#![allow(clippy::unwrap_used, reason = "RCA-SCOPE-4: tests may unwrap")]
//! What the layer writes to the log. In its own binary, as `tracing` caches per process
//! whether a log site is on.
//!
//! ```sh
//! AXA_TEST_DB_URL=postgres://... cargo test -p axa-idempotency-key -- --ignored --test-threads=1
//! ```

use std::sync::{Arc, Mutex};

use axa_idempotency_key::{HEADER, Idempotency, idempotent, setup};
use axum::{
    Router, body::Body, extract::Request, http::header, middleware::from_fn_with_state,
    routing::post,
};
use sqlx::PgPool;
use tower::ServiceExt;

/// A log writer that can be read afterwards.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn keys(pool: &PgPool) -> Idempotency {
    Idempotency::new(pool.clone(), |_| Some("caller-ana".to_string()))
}

fn app(keys: Idempotency) -> Router {
    Router::new()
        .route(
            "/encoded",
            post(|| async { ([(header::CONTENT_ENCODING, "gzip")], "answer-text") }),
        )
        .layer(from_fn_with_state(keys, idempotent))
}

fn write() -> Request {
    Request::post("/encoded")
        .header(HEADER, "key-to-a-secret")
        .body(Body::from("body-text"))
        .unwrap()
}

async fn assert_lost_claim_logs(pool: &PgPool, log: &Log) {
    // 1) Losing the claim before settlement logs `idempotency_claim_lost` from `log_settled`.
    let drop_fast = Router::new()
        .route(
            "/drop-fast",
            post({
                let pool = pool.clone();
                move || {
                    let pool = pool.clone();
                    async move {
                        sqlx::query("DELETE FROM axa_idempotency WHERE key = 'drop-fast-key'")
                            .execute(&pool)
                            .await
                            .unwrap();
                        "ok"
                    }
                }
            }),
        )
        .layer(from_fn_with_state(keys(pool), idempotent));
    drop_fast
        .oneshot(
            Request::post("/drop-fast")
                .header(HEADER, "drop-fast-key")
                .body(Body::from("x"))
                .unwrap(),
        )
        .await
        .unwrap();
    let after_drop_fast = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert_eq!(
        after_drop_fast.matches("idempotency_claim_lost").count(),
        1,
        "lost claim at settlement must log once: {after_drop_fast}"
    );

    // 2) Losing the claim during a slow handler logs `idempotency_claim_lost` from `renew`
    //    before settlement runs, and stops further heartbeat ticks.
    let log_for_handler = log.clone();
    let drop_beat = Router::new()
        .route(
            "/drop-beat",
            post({
                let pool = pool.clone();
                move || {
                    let pool = pool.clone();
                    let log_for_handler = log_for_handler.clone();
                    async move {
                        sqlx::query("DELETE FROM axa_idempotency WHERE key = 'drop-beat-key'")
                            .execute(&pool)
                            .await
                            .unwrap();
                        tokio::time::sleep(std::time::Duration::from_millis(450)).await;
                        let during =
                            String::from_utf8(log_for_handler.0.lock().unwrap().clone()).unwrap();
                        assert_eq!(
                            during.matches("idempotency_claim_lost").count(),
                            2,
                            "heartbeat must log claim loss while handler runs: {during}"
                        );
                        tokio::time::sleep(std::time::Duration::from_millis(450)).await;
                        let later =
                            String::from_utf8(log_for_handler.0.lock().unwrap().clone()).unwrap();
                        assert_eq!(
                            later.matches("idempotency_claim_lost").count(),
                            2,
                            "heartbeat must stop after detecting lost claim: {later}"
                        );
                        "ok"
                    }
                }
            }),
        )
        .layer(from_fn_with_state(
            keys(pool)
                .rerun_abandoned_after(std::time::Duration::from_millis(600))
                .unwrap(),
            idempotent,
        ));
    drop_beat
        .oneshot(
            Request::post("/drop-beat")
                .header(HEADER, "drop-beat-key")
                .body(Body::from("x"))
                .unwrap(),
        )
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_log_line_holds_no_key_caller_or_body() {
    let url = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    let pool = PgPool::connect(&url).await.expect("connect");
    setup(&pool).await.expect("setup");
    sqlx::query("TRUNCATE axa_idempotency")
        .execute(&pool)
        .await
        .expect("truncate");

    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_max_level(tracing::Level::TRACE)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    app(keys(&pool)).oneshot(write()).await.unwrap();
    let after_kept = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert!(
        after_kept.contains("idempotency_answer_not_kept"),
        "{after_kept}"
    );
    assert!(
        !after_kept.contains("idempotency_claim_lost"),
        "normal settlement must not log claim loss: {after_kept}"
    );

    let closed = PgPool::connect(&url).await.expect("connect");
    closed.close().await;
    app(keys(&closed)).oneshot(write()).await.unwrap();

    assert_lost_claim_logs(&pool, &log).await;

    let text = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert!(text.contains("idempotency_answer_not_kept"), "{text}");
    assert!(text.contains("idempotency_store_failed"), "{text}");
    for secret in ["key-to-a-secret", "caller-ana", "body-text", "answer-text"] {
        assert!(!text.contains(secret), "{text}");
    }
}
