#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "RCA-SCOPE-4: integration tests may unwrap and expect"
)]
//! Live Postgres integration tests for `axa-audit-log`.

use axa_audit_log::{AuditError, AuditLog, ChainHead, MacKeyRing, NewEntry};
use axa_postgres_sqlx::{Pool, PoolConfig, connect};
use serde_json::json;
use sqlx::AssertSqlSafe;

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

/// Row 1 of `s1` predates the key and row 2 is signed.
async fn assert_unsigned_rows_need_a_start(
    conn: &mut sqlx::PgConnection,
    plain_log: &AuditLog,
    keyed_log: &AuditLog,
    head1: &ChainHead,
) {
    // So the log verifies once it is told where MACs begin.
    let rep_unsigned = keyed_log.verify_scope(conn, "s1", None).await.unwrap();
    assert!(!rep_unsigned.verified);
    for (from, verified) in [(1_i64, false), (2_i64, true), (3_i64, true)] {
        let report = keyed_log
            .clone()
            .with_macs_required_from(from)
            .verify_scope(conn, "s1", None)
            .await
            .unwrap();
        assert_eq!(report.verified, verified, "{from}: {report:?}");
    }
    let since = keyed_log
        .clone()
        .with_macs_required_from(2)
        .verify_since(conn, head1, None)
        .await
        .unwrap();
    assert!(since.verified, "{since:?}");
    assert!(
        !keyed_log
            .verify_since(conn, head1, None)
            .await
            .unwrap()
            .verified
    );
    // With no ring, a required MAC cannot be checked.
    let unringed = plain_log
        .clone()
        .with_macs_required_from(2)
        .verify_scope(conn, "s1", None)
        .await
        .unwrap();
    assert!(!unringed.verified, "{unringed:?}");
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn audit_log_handles_custom_schema_blank_inputs_mac_states_and_chain_gaps() {
    let uri = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    let pool = connect(&PoolConfig::new(uri)).await.unwrap();
    sqlx::query("DROP SCHEMA IF EXISTS axa_audit_s CASCADE")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("CREATE SCHEMA axa_audit_s")
        .execute(&pool)
        .await
        .unwrap();

    let plain_log = AuditLog::new()
        .in_schema("axa_audit_s")
        .unwrap()
        .in_table("events")
        .unwrap();
    plain_log.setup(&pool).await.unwrap();

    let detail = json!({"k": "v"});
    let mut tx = pool.begin().await.unwrap();
    let blank = NewEntry {
        scope: "   ",
        actor: "u",
        action: "a",
        subject: "s",
        detail: &detail,
        at_micros: None,
    };
    assert!(plain_log.append(&mut tx, &blank).await.is_err());
    let first = NewEntry {
        scope: "s1",
        actor: "u1",
        action: "act",
        subject: "sub/1",
        detail: &detail,
        at_micros: None,
    };
    let head1 = plain_log.append(&mut tx, &first).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(head1.seq, 1);
    assert!(head1.mac.is_none());
    let stored_at: i64 = sqlx::query_scalar(
        "SELECT at_micros FROM axa_audit_s.events WHERE scope = 's1' AND seq = 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(stored_at > 1_700_000_000_000_000_i64, "{stored_at}");

    let keyed_log = plain_log
        .clone()
        .with_mac_keys(MacKeyRing::new("svc", "k1", KEY_1).unwrap());
    let second = NewEntry {
        scope: "s1",
        actor: "u2",
        action: "act2",
        subject: "sub/2",
        detail: &detail,
        at_micros: Some(5_000),
    };
    let head2 = append_committed(&pool, &keyed_log, &second).await.unwrap();
    assert_eq!(head2.seq, 2);

    let mut conn = pool.acquire().await.unwrap();
    assert!(plain_log.verify_scope(&mut conn, "  ", None).await.is_err());

    let rep_plain = plain_log.verify_scope(&mut conn, "s1", None).await.unwrap();
    assert!(rep_plain.verified);
    assert_eq!(
        (
            rep_plain.mac_absent,
            rep_plain.mac_unverifiable,
            rep_plain.mac_valid
        ),
        (1, 1, 0)
    );

    let other_ring = plain_log
        .clone()
        .with_mac_keys(MacKeyRing::new("svc", "k2", KEY_2).unwrap());
    let rep_unknown = other_ring
        .verify_scope(&mut conn, "s1", None)
        .await
        .unwrap();
    assert!(!rep_unknown.verified);
    assert_eq!(
        (rep_unknown.mac_absent, rep_unknown.mac_unverifiable),
        (1, 1)
    );

    assert_unsigned_rows_need_a_start(&mut conn, &plain_log, &keyed_log, &head1).await;

    sqlx::query("ALTER TABLE axa_audit_s.events DISABLE TRIGGER events_no_mutate")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE axa_audit_s.events SET seq = 3 WHERE scope = 's1' AND seq = 2")
        .execute(&pool)
        .await
        .unwrap();
    let broken = keyed_log.verify_scope(&mut conn, "s1", None).await.unwrap();
    assert!(!broken.verified);
    assert_eq!(broken.chain_breaks, [3]);

    sqlx::query("DROP SCHEMA axa_audit_s CASCADE")
        .execute(&pool)
        .await
        .unwrap();
}

async fn run_concurrent_setups(pool: &Pool, log: &AuditLog) {
    let mut setups = Vec::new();
    for _ in 0_i32..6_i32 {
        let p = pool.clone();
        let l = log.clone();
        setups.push(tokio::spawn(async move { l.setup(&p).await.unwrap() }));
    }
    for task in setups {
        task.await.unwrap();
    }
}

async fn assert_invalid_verify_since_inputs_fail(conn: &mut sqlx::PgConnection, log: &AuditLog) {
    for (bad_seq, bad_page) in [
        (0_i64, 2_i64),
        (-1_i64, 2_i64),
        (1_i64, 0_i64),
        (1_i64, -1_i64),
    ] {
        let head = ChainHead {
            scope: "acme".into(),
            seq: bad_seq,
            hash: "h".into(),
            mac: None,
        };
        assert!(
            log.verify_since_paged(conn, &head, None, bad_page)
                .await
                .is_err()
        );
    }
    let blank = ChainHead {
        scope: String::new(),
        seq: 1,
        hash: "h".into(),
        mac: None,
    };
    assert!(log.verify_since(conn, &blank, None).await.is_err());
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn verify_since_streams_across_pages_detects_anchor_tampering_and_concurrent_setup_succeeds()
{
    let uri = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    let pool = connect(&PoolConfig::new(uri)).await.unwrap();
    sqlx::query("DROP TABLE IF EXISTS axa_test_audit_inc CASCADE")
        .execute(&pool)
        .await
        .unwrap();

    let log = AuditLog::new()
        .in_table("axa_test_audit_inc")
        .unwrap()
        .with_mac_keys(MacKeyRing::new("inc-svc", "k1", KEY_1).unwrap());
    run_concurrent_setups(&pool, &log).await;

    let detail = json!({"step": 1_i64});
    let mut heads = Vec::new();
    for idx in 1_i64..=5_i64 {
        let head = append_committed(&pool, &log, &mk_entry("u1", "ev", "s/1", &detail, idx))
            .await
            .unwrap();
        heads.push(head);
    }

    let mut conn = pool.acquire().await.unwrap();
    assert_invalid_verify_since_inputs_fail(&mut conn, &log).await;

    let first_anchor = heads.first().unwrap().clone();
    let anchor = heads.get(1).unwrap().clone();
    let latest = heads.get(4).unwrap().clone();

    // Anchor at seq 1 verifies GENESIS_HASH linkage and streams all 5 entries.
    let from_genesis = log
        .verify_since_paged(&mut conn, &first_anchor, Some(&latest), 2)
        .await
        .unwrap();
    assert!(from_genesis.verified && from_genesis.checkpoint_matched);
    assert_eq!(from_genesis.entries_checked, 5);

    // Incremental verification from seq 2 across 2-row pages up to seq 5.
    let inc = log
        .verify_since_paged(&mut conn, &anchor, Some(&latest), 2)
        .await
        .unwrap();
    assert!(inc.verified && inc.checkpoint_matched);
    assert_eq!(inc.entries_checked, 4); // seq 2 (anchor) + seq 3, 4, 5
    assert_eq!(inc.head.as_ref(), Some(&latest));

    // Wrong anchor hash or wrong anchor MAC fails closed.
    let mut forged_hash = anchor.clone();
    forged_hash.hash = "f".repeat(64);
    let rep_hash = log
        .verify_since(&mut conn, &forged_hash, None)
        .await
        .unwrap();
    assert!(!rep_hash.verified);
    assert_eq!(rep_hash.hash_mismatches, [2]);

    let mut forged_mac = anchor;
    forged_mac.mac = Some(format!("d1.k1:{}", "0".repeat(64)));
    let rep_mac = log
        .verify_since(&mut conn, &forged_mac, None)
        .await
        .unwrap();
    assert!(!rep_mac.verified);
    assert_eq!(rep_mac.mac_mismatches, [2]);

    // Missing anchor row (e.g. truncated past anchor) fails closed with chain_breaks.
    let missing_anchor = ChainHead {
        scope: "acme".to_string(),
        seq: 99,
        hash: "a".repeat(64),
        mac: None,
    };
    let rep_missing = log
        .verify_since(&mut conn, &missing_anchor, None)
        .await
        .unwrap();
    assert!(!rep_missing.verified);
    assert_eq!(rep_missing.chain_breaks, [99]);

    // Blank prev_hash on an anchor with seq > 1 fails closed.
    sqlx::query("ALTER TABLE axa_test_audit_inc DISABLE TRIGGER axa_test_audit_inc_no_mutate")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE axa_test_audit_inc SET prev_hash = '' WHERE scope = 'acme' AND seq = 2")
        .execute(&pool)
        .await
        .unwrap();
    let rep_blank_prev = log.verify_since(&mut conn, &heads[1], None).await.unwrap();
    assert!(!rep_blank_prev.verified);

    sqlx::query("DROP TABLE axa_test_audit_inc CASCADE")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DROP FUNCTION IF EXISTS axa_test_audit_inc_append_only()")
        .execute(&pool)
        .await
        .unwrap();
}

/// A keyed log of three rows in its own table, with the append-only guard off so that a
/// test can edit rows as a database administrator could.
async fn keyed_log_of_three(pool: &Pool, table: &str) -> (AuditLog, ChainHead) {
    sqlx::query(AssertSqlSafe(format!(
        "DROP TABLE IF EXISTS {table} CASCADE"
    )))
    .execute(pool)
    .await
    .unwrap();
    let log = AuditLog::new()
        .in_table(table)
        .unwrap()
        .with_mac_keys(MacKeyRing::new("mac-svc", "k1", KEY_1).unwrap());
    log.setup(pool).await.unwrap();
    let detail = json!({"step": 1_i64});
    let mut head = None;
    for idx in 1_i64..=3_i64 {
        let entry = mk_entry("u1", "ev", "s/1", &detail, idx);
        head = Some(append_committed(pool, &log, &entry).await.unwrap());
    }
    (log, head.unwrap())
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_keyed_log_does_not_verify_a_row_without_a_checkable_mac() {
    let uri = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    let pool = connect(&PoolConfig::new(uri)).await.unwrap();
    let table = "axa_test_audit_mac";
    let (log, witnessed) = keyed_log_of_three(&pool, table).await;
    let mut conn = pool.acquire().await.unwrap();

    // A writer with no key appends a row whose chain hash is correct.
    let keyless = AuditLog::new().in_table(table).unwrap();
    let detail = json!({});
    let forged = mk_entry("u1", "refund", "s/1", &detail, 4);
    append_committed(&pool, &keyless, &forged).await.unwrap();
    for report in [
        log.verify_scope(&mut conn, "acme", Some(&witnessed))
            .await
            .unwrap(),
        log.verify_since(&mut conn, &witnessed, None).await.unwrap(),
    ] {
        assert_eq!(report.mac_absent, 1, "{report:?}");
        assert!(!report.verified, "{report:?}");
    }

    // Tags that are removed, or that name a scheme or key the ring does not hold.
    sqlx::query(AssertSqlSafe(format!(
        "ALTER TABLE {table} DISABLE TRIGGER USER"
    )))
    .execute(&pool)
    .await
    .unwrap();
    for tag in ["NULL", "'d9.k1:00'", "'d1.k9:00'", "'not-a-tag'"] {
        sqlx::query(AssertSqlSafe(format!("UPDATE {table} SET mac = {tag}")))
            .execute(&pool)
            .await
            .unwrap();
        let report = log.verify_scope(&mut conn, "acme", None).await.unwrap();
        assert!(!report.verified, "{tag}: {report:?}");
    }

    sqlx::query(AssertSqlSafe(format!("DROP TABLE {table} CASCADE")))
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn the_audit_table_refuses_every_change() {
    let uri = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    let pool = connect(&PoolConfig::new(uri)).await.unwrap();
    let table = "axa_test_audit_guard";
    let (log, _) = keyed_log_of_three(&pool, table).await;
    // A table set up by an earlier version has its trigger on, but not always.
    sqlx::query(AssertSqlSafe(format!(
        "ALTER TABLE {table} ENABLE TRIGGER USER"
    )))
    .execute(&pool)
    .await
    .unwrap();
    log.setup(&pool).await.unwrap();

    let mut conn = pool.acquire().await.unwrap();
    for role in ["origin", "replica"] {
        sqlx::query(AssertSqlSafe(format!(
            "SET session_replication_role = {role}"
        )))
        .execute(&mut *conn)
        .await
        .unwrap();
        for sql in [
            format!("UPDATE {table} SET actor = 'mallory' WHERE seq = 1"),
            format!("DELETE FROM {table} WHERE seq = 3"),
            format!("TRUNCATE {table}"),
        ] {
            let refused = sqlx::query(AssertSqlSafe(sql.clone()))
                .execute(&mut *conn)
                .await;
            let error = refused.expect_err(&format!("{role}: {sql}"));
            assert!(error.to_string().contains("append-only"), "{error}");
        }
    }
    sqlx::query("RESET session_replication_role")
        .execute(&mut *conn)
        .await
        .unwrap();
    let report = log.verify_scope(&mut conn, "acme", None).await.unwrap();
    assert!(report.verified && report.entries_checked == 3, "{report:?}");

    sqlx::query(AssertSqlSafe(format!("DROP TABLE {table} CASCADE")))
        .execute(&pool)
        .await
        .unwrap();
}
