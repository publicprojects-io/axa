//! End-to-end transactional composition of `axa::audit_log` + `axa::outbox` (`T-223`).
//!
//! Proves that an application mutation, its hash-chained + MAC-keyed audit row, and an
//! external-witness `ChainHead` outbox event commit atomically in one Postgres
//! transaction (P-9), and that `AuditLog::verify_since` detects subsequent tampering
//! against the witnessed checkpoint.

#![cfg(all(feature = "audit-log", feature = "outbox"))]

use axa::{
    audit_log::{AuditLog, ChainHead, MacKeyRing, NewEntry},
    outbox::{self, Event, SETUP_STATEMENTS},
};
use serde_json::json;
use sqlx::PgPool;

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn audit_log_and_outbox_witness_checkpoint_commit_atomically_and_verify_since() {
    let url = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    let pool = PgPool::connect(&url).await.unwrap();

    // Ensure both schemas are installed cleanly on a dedicated audit table.
    for stmt in SETUP_STATEMENTS {
        sqlx::raw_sql(stmt).execute(&pool).await.unwrap();
    }
    sqlx::query("DROP TABLE IF EXISTS axa_audit_outbox_witness_test")
        .execute(&pool)
        .await
        .unwrap();

    let ring = MacKeyRing::new(
        "audit-outbox-test",
        "k1",
        b"0123456789abcdef0123456789abcdef_witness_k1",
    )
    .unwrap();
    let audit = AuditLog::new()
        .in_table("axa_audit_outbox_witness_test")
        .unwrap()
        .with_mac_keys(ring);
    audit.setup(&pool).await.unwrap();

    // Append entry 1 and publish its ChainHead witness event in ONE transaction.
    let detail_1 = json!({ "amount_cents": 5_000_i64 });
    let mut tx = pool.begin().await.unwrap();
    let checkpoint_1 = audit
        .append(
            &mut tx,
            &NewEntry {
                scope: "tenant:acme",
                actor: "user-1",
                action: "invoice.approve",
                subject: "inv-1",
                detail: &detail_1,
                at_micros: None,
            },
        )
        .await
        .unwrap();
    let witness_event = Event::new(
        "audit.checkpoint",
        "recorded",
        &checkpoint_1.scope,
        serde_json::to_value(&checkpoint_1).unwrap(),
    );
    let witness_id = witness_event.event_id;
    outbox::write(&mut tx, &witness_event).await.unwrap();
    tx.commit().await.unwrap();

    // Confirm the outbox event carries the exact witnessed ChainHead.
    let stored_payload: serde_json::Value =
        sqlx::query_scalar("SELECT payload FROM axa_outbox_payloads WHERE event_id = $1")
            .bind(witness_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let witnessed: ChainHead = serde_json::from_value(stored_payload).unwrap();
    assert_eq!(witnessed, checkpoint_1);

    // Append a second entry later and verify incrementally from the witnessed checkpoint.
    let detail_2 = json!({ "paid": true });
    let mut tx2 = pool.begin().await.unwrap();
    let second = audit
        .append(
            &mut tx2,
            &NewEntry {
                scope: "tenant:acme",
                actor: "user-2",
                action: "invoice.pay",
                subject: "inv-1",
                detail: &detail_2,
                at_micros: None,
            },
        )
        .await
        .unwrap();
    tx2.commit().await.unwrap();

    let mut conn = pool.acquire().await.unwrap();
    let delta_ok = audit
        .verify_since(&mut conn, &witnessed, None)
        .await
        .unwrap();
    assert!(delta_ok.verified, "{delta_ok:?}");
    // Checks the witnessed anchor row (seq 1) plus the new entry (seq 2).
    assert_eq!(delta_ok.entries_checked, 2);
    assert_eq!(delta_ok.head.as_ref().map(|h| h.seq), Some(second.seq));

    // A tampered/mismatched witness checkpoint fails verification immediately.
    let forged = ChainHead {
        scope: witnessed.scope.clone(),
        seq: witnessed.seq,
        hash: "f".repeat(64),
        mac: witnessed.mac.clone(),
    };
    let delta_bad = audit.verify_since(&mut conn, &forged, None).await.unwrap();
    assert!(!delta_bad.verified, "{delta_bad:?}");

    // Clean up our dedicated audit table (outbox tables are append-only by design).
    sqlx::query("DROP TABLE axa_audit_outbox_witness_test")
        .execute(&pool)
        .await
        .unwrap();
}
