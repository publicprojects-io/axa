#![allow(clippy::unwrap_used, reason = "RCA-SCOPE-4: tests may unwrap")]
//! What reaches a log, against a real Postgres. It has its own binary because `tracing`
//! caches per process whether a log site is on. Ignored by default: run it with
//! `AXA_TEST_DB_URL=postgres://... cargo test -p axa-transactional-outbox -- --ignored`.

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axa_transactional_outbox::{
    Attempt, Claimed, Decision, Event, Failure, Outbox, OutboxOptions, decide, record, write,
};
use serde_json::json;
use sqlx::{PgConnection, PgPool, postgres::PgPoolOptions};
use tokio::sync::watch;

fn outbox_options() -> OutboxOptions {
    OutboxOptions {
        max_attempts: 2,
        poll_interval: Duration::from_millis(10),
        retry_backoff: Duration::ZERO,
        hold_interval: Duration::from_millis(25),
        ..OutboxOptions::default()
    }
}

/// Text a test can read, written by a `tracing` subscriber.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn no_log_line_holds_a_payload_a_key_or_a_failure_text() {
    let log = Captured::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let uri = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    let pool = PgPoolOptions::new().connect(&uri).await.unwrap();
    // The record refuses to be emptied, so this starts from new tables.
    sqlx::query(
        "DROP TABLE IF EXISTS axa_outbox_attempts, axa_outbox_payloads, axa_outbox_owed,
         axa_outbox_leases, axa_outbox_events CASCADE",
    )
    .execute(&pool)
    .await
    .unwrap();
    let outbox = Outbox::connect(&uri, outbox_options()).await.unwrap();

    let event = Event::new(
        "person",
        "updated",
        "ada@example.com",
        json!({ "name": "Ada Lovelace" }),
    );
    let mut transaction = pool.begin().await.unwrap();
    write(&mut transaction, &event).await.unwrap();
    transaction.commit().await.unwrap();

    let (stop, stopped) = watch::channel(false);
    let relay = tokio::spawn(outbox.clone().run(
        decide::deliver_all,
        // A publisher that wrongly quotes the payload in its reason.
        |event| async move { Err(Failure::rejected(format!("quoted {}", event.payload))) },
        record::nothing,
        stopped,
    ));
    let until = Instant::now() + Duration::from_secs(20);
    while outbox.stats().await.unwrap().failed != 1 {
        assert!(Instant::now() < until, "the row did not fail");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    stop.send(true).unwrap();
    relay.await.unwrap();

    callback_errors(&outbox, &pool).await;

    let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert!(log.contains("failed for good"), "{log}");
    assert!(log.contains("will be retried"), "{log}");
    assert!(log.contains("decision or record failed"), "{log}");
    assert!(log.contains("22P02"), "{log}");
    assert!(log.contains("outbox relay error"), "{log}");
    assert!(log.contains("recovery or its record failed"), "{log}");
    assert!(!log.contains("Ada"), "{log}");
    assert!(!log.contains("ada@example.com"), "{log}");
    assert!(!log.contains("quoted"), "{log}");
}

/// A database error can quote a bound key. A service's record error can
/// include the publisher's reason or details from the attempt.
async fn callback_errors(outbox: &Outbox, pool: &PgPool) {
    let event = Event::new(
        "person",
        "updated",
        "ada@example.com",
        json!({"name": "Ada"}),
    );
    let mut tx = pool.begin().await.unwrap();
    write(&mut tx, &event).await.unwrap();
    tx.commit().await.unwrap();
    let decide = async |event: &Claimed, conn: &mut PgConnection| {
        sqlx::query("SELECT $1::text::integer")
            .bind(&event.key)
            .execute(conn)
            .await?;
        Ok(Decision::Deliver)
    };
    assert_eq!(
        outbox.claim(decide, record::nothing).await.unwrap().len(),
        0
    );

    let (stop, stopped) = watch::channel(false);
    let broken = async |attempt: &Attempt, _: &mut PgConnection| {
        stop.send(true).unwrap();
        Err(sqlx::Error::Protocol(format!(
            "quoted {:?}",
            attempt.reason
        )))
    };
    let run = outbox.clone().run(
        decide::deliver_all,
        |event| async move { Err(Failure::rejected(format!("quoted {}", event.payload))) },
        broken,
        stopped,
    );
    tokio::time::timeout(Duration::from_secs(20), run)
        .await
        .unwrap();

    sqlx::query("UPDATE axa_outbox_leases SET heard_at = now() - interval '1 hour'")
        .execute(pool)
        .await
        .unwrap();
    let broken = async |attempt: &Attempt, _: &mut PgConnection| {
        Err(sqlx::Error::Protocol(format!("quoted {}", attempt.key)))
    };
    assert_eq!(outbox.recover(broken).await.unwrap(), 0);
}
