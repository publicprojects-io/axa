//! Live Postgres integration tests for `axa-audit-log`.

use axa_audit_log::{AuditError, AuditLog, ChainHead, MacKeyRing, NewEntry};
use axa_postgres_sqlx::{Pool, PoolConfig, connect};
use serde_json::json;

const KEY_1: &[u8] = b"0123456789abcdef0123456789abcdef_live_k1";
const KEY_2: &[u8] = b"fedcba9876543210fedcba9876543210_live_k2";

async fn append_committed(
    pool: &Pool,
    log: &AuditLog,
    entry: &NewEntry<'_>,
) -> Result<ChainHead, AuditError> {
    let mut tx = pool.begin().await?;
    let head = log.append(&mut tx, entry).await?;
    tx.commit().await?;
    Ok(head)
}

fn mk_entry<'a>(
    actor: &'a str,
    action: &'a str,
    subject: &'a str,
    detail: &'a serde_json::Value,
    at_micros: i64,
) -> NewEntry<'a> {
    NewEntry {
        scope: "acme",
        actor,
        action,
        subject,
        detail,
        at_micros: Some(at_micros),
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn audit_log_chains_enforces_append_only_rotates_mac_and_catches_tampering_and_truncation() {
    let uri = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    let pool = connect(&PoolConfig::new(uri)).await.unwrap();
    sqlx::query("DROP TABLE IF EXISTS axa_test_audit_log CASCADE")
        .execute(&pool)
        .await
        .unwrap();

    let log_v1 = AuditLog::new()
        .in_table("axa_test_audit_log")
        .unwrap()
        .with_mac_keys(MacKeyRing::new("test-svc", "k1", KEY_1).unwrap());
    log_v1.setup(&pool).await.unwrap();
    log_v1.setup(&pool).await.unwrap();

    // Same-transaction rollback leaves no audit entry (P-9).
    let d0 = json!({ "rolled_back": true });
    let mut rolled = pool.begin().await.unwrap();
    let _ = log_v1
        .append(
            &mut rolled,
            &mk_entry("u1", "item.create", "item/0", &d0, 1_000),
        )
        .await
        .unwrap();
    rolled.rollback().await.unwrap();

    // Entry 1 under k1, then rotate to k2 (keeping k1 retired) and append entry 2.
    let d1 = json!({ "z": 1.0_f64, "a": "ok" });
    let head1 = append_committed(
        &pool,
        &log_v1,
        &mk_entry("u1", "item.create", "item/1", &d1, 2_000),
    )
    .await
    .unwrap();
    assert_eq!(head1.seq, 1);
    assert!(head1.mac.as_deref().unwrap().starts_with("d1.k1:"));

    let ring_v2 = MacKeyRing::new("test-svc", "k2", KEY_2)
        .unwrap()
        .with_retired("k1", KEY_1)
        .unwrap();
    let log_v2 = AuditLog::new()
        .in_table("axa_test_audit_log")
        .unwrap()
        .with_mac_keys(ring_v2);
    let d2 = json!({ "reason": "resolved" });
    let head2 = append_committed(
        &pool,
        &log_v2,
        &mk_entry("u2", "item.close", "item/1", &d2, 3_000),
    )
    .await
    .unwrap();
    assert_eq!(head2.seq, 2);
    assert!(head2.mac.as_deref().unwrap().starts_with("d1.k2:"));

    // Append-only trigger refuses UPDATE and DELETE (P-7).
    for sql in [
        "UPDATE axa_test_audit_log SET actor = 'mallory' WHERE scope = 'acme' AND seq = 1",
        "DELETE FROM axa_test_audit_log WHERE scope = 'acme' AND seq = 2",
    ] {
        let err = sqlx::query(sql).execute(&pool).await.unwrap_err();
        assert!(err.to_string().contains("append-only"), "{err}");
    }

    // Verify rotated keys + external witness checkpoint, then simulate truncation & edit.
    let mut conn = pool.acquire().await.unwrap();
    let ok = log_v2
        .verify_scope(&mut conn, "acme", Some(&head2))
        .await
        .unwrap();
    assert!(ok.verified && ok.checkpoint_matched);
    assert_eq!((ok.entries_checked, ok.mac_valid, ok.mac_absent), (2, 2, 0));
    assert_ne!(ok.caveat, "");

    for sql in [
        "ALTER TABLE axa_test_audit_log DISABLE TRIGGER axa_test_audit_log_no_mutate",
        "DELETE FROM axa_test_audit_log WHERE scope = 'acme' AND seq = 2",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    assert!(
        log_v2
            .verify_scope(&mut conn, "acme", None)
            .await
            .unwrap()
            .verified
    );
    let truncated = log_v2
        .verify_scope(&mut conn, "acme", Some(&head2))
        .await
        .unwrap();
    assert!(!truncated.verified && !truncated.checkpoint_matched);

    sqlx::query("UPDATE axa_test_audit_log SET actor = 'mallory' WHERE scope = 'acme' AND seq = 1")
        .execute(&pool)
        .await
        .unwrap();
    let tampered = log_v2.verify_scope(&mut conn, "acme", None).await.unwrap();
    assert!(!tampered.verified);
    assert_eq!(tampered.hash_mismatches, [1]);
    assert_eq!(tampered.mac_mismatches, [1]);

    for sql in [
        "DROP TABLE axa_test_audit_log CASCADE",
        "DROP FUNCTION IF EXISTS axa_test_audit_log_append_only()",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
}
