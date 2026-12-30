#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "RCA-SCOPE-4: tests may unwrap"
)]
#![allow(
    clippy::arithmetic_side_effects,
    reason = "RCA-SCOPE-4: tests may use plain operators"
)]
//! The outbox against a real Postgres. These are ignored by default. Run them with
//! `AXA_TEST_DB_URL=postgres://... cargo test -p axa-transactional-outbox --all-features -- --ignored`.
//!
//! An event's record is the point of most of these, so each one reads the tables rather
//! than trusting what the API says. They share the tables, and each starts by dropping
//! them, as the tables refuse to be emptied.

use std::{
    collections::{HashMap, HashSet},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicI64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use axa_transactional_outbox::{
    Attempt, Claimed, Decision, Event, Failure, IMPORT_STATEMENTS, Order, Outbox, OutboxOptions,
    Outcome, REBUILD_OWED_STATEMENTS, Refused, SETUP_STATEMENTS, Stats, WriteOptions, Writer,
    decide, erase, inbox, record, release, write,
};
use serde_json::json;
use sqlx::{PgConnection, PgPool, postgres::PgPoolOptions};
use tokio::sync::{Notify, watch};
use uuid::Uuid;

/// Held for a whole test: these tests share the tables.
static TABLE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Being set makes a process the relay that gets killed.
const ROLE: &str = "AXA_OUTBOX_TEST_ROLE";

/// How long a test waits for anything, after which it fails.
const DEADLINE: Duration = Duration::from_secs(20);

const TABLES: &str = "DROP TABLE IF EXISTS axa_outbox_attempts, axa_outbox_payloads,
    axa_outbox_owed, axa_outbox_leases, axa_outbox_events, axa_outbox_test_audit CASCADE";

fn uri() -> String {
    std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL")
}

/// Quick to poll, and retrying at once.
fn quick() -> OutboxOptions {
    OutboxOptions {
        poll_interval: Duration::from_millis(10),
        retry_backoff: Duration::ZERO,
        hold_interval: Duration::from_millis(10),
        ..OutboxOptions::default()
    }
}

async fn admin() -> PgPool {
    PgPoolOptions::new().connect(&uri()).await.unwrap()
}

/// An outbox on empty tables, and a pool for looking at them.
async fn fresh(options: OutboxOptions) -> (Outbox, PgPool) {
    let pool = admin().await;
    sqlx::query(TABLES).execute(&pool).await.unwrap();
    let outbox = Outbox::connect(&uri(), options).await.unwrap();
    sqlx::query(
        "CREATE TABLE axa_outbox_test_audit (
            attempt BIGINT NOT NULL, event_id UUID NOT NULL, outcome TEXT NOT NULL)",
    )
    .execute(&pool)
    .await
    .unwrap();
    (outbox, pool)
}

/// Write an event in its own committed transaction, returning it.
async fn add(pool: &PgPool, key: &str) -> Event {
    add_to(pool, "person", key).await
}

async fn add_to(pool: &PgPool, topic: &str, key: &str) -> Event {
    let event = Event::new(topic, "updated", key, json!({ "key": key }));
    let mut transaction = pool.begin().await.unwrap();
    write(&mut transaction, &event).await.unwrap();
    transaction.commit().await.unwrap();
    event
}

/// Every attempt of an event, in order.
async fn outcomes(pool: &PgPool, event: &Event) -> Vec<String> {
    sqlx::query_scalar("SELECT outcome FROM axa_outbox_attempts WHERE event_id = $1 ORDER BY id")
        .bind(event.event_id)
        .fetch_all(pool)
        .await
        .unwrap()
}

/// An event's latest attempt, and its reason, which together are its state.
async fn latest(pool: &PgPool, event: &Event) -> Option<(String, Option<String>)> {
    sqlx::query_as(
        "SELECT outcome, reason FROM axa_outbox_attempts WHERE event_id = $1
         ORDER BY id DESC LIMIT 1",
    )
    .bind(event.event_id)
    .fetch_optional(pool)
    .await
    .unwrap()
}

async fn state(pool: &PgPool, event: &Event) -> String {
    latest(pool, event)
        .await
        .map_or_else(|| "written".to_string(), |(outcome, _)| outcome)
}

/// How many times an event has been claimed.
async fn claims_of(pool: &PgPool, event: &Event) -> usize {
    outcomes(pool, event)
        .await
        .iter()
        .filter(|outcome| *outcome == "claimed")
        .count()
}

async fn count(pool: &PgPool, table: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn skip_write(pool: &PgPool, trigger: &'static str) {
    sqlx::query(
        "CREATE OR REPLACE FUNCTION skip_test_write() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN RETURN NULL; END $$",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(trigger).execute(pool).await.unwrap();
}

/// RETURN OLD counts as a successful update, even though nothing was changed.
async fn keep_previous(pool: &PgPool, trigger: &'static str) {
    sqlx::query(
        "CREATE OR REPLACE FUNCTION keep_previous() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN RETURN OLD; END $$",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(trigger).execute(pool).await.unwrap();
}

/// As if every relay had gone quiet an hour ago, which is how `stale_minutes` passes.
async fn go_quiet(pool: &PgPool) {
    sqlx::query("UPDATE axa_outbox_leases SET heard_at = now() - interval '1 hour'")
        .execute(pool)
        .await
        .unwrap();
}

async fn wait_for_blocked_relay(pool: &PgPool, blocker: i32) {
    until("the relay never waited for the lock", async || {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)))",
        )
        .bind(blocker)
        .fetch_one(pool)
        .await
        .unwrap()
    })
    .await;
}

/// Claimed events, and how many of those have gone quiet.
async fn claims(pool: &PgPool) -> (i64, i64) {
    sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE NOT EXISTS (
             SELECT 1 FROM axa_outbox_leases l
             WHERE l.claim = o.claim AND l.heard_at >= now() - interval '1 minute'))
         FROM axa_outbox_owed o WHERE o.state = 'claimed'",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Wait until a relay holds something.
async fn until_claimed(pool: &PgPool) {
    let until = Instant::now() + DEADLINE;
    while claims(pool).await.0 == 0 {
        assert!(Instant::now() < until, "the relay claimed nothing");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Wait until every claim that [`go_quiet`] aged has been heard from again.
async fn until_reported_in(pool: &PgPool) {
    let until = Instant::now() + DEADLINE;
    loop {
        let (claimed, quiet) = claims(pool).await;
        assert!(claimed > 0, "the claim ended before it reported in");
        if quiet == 0 {
            return;
        }
        assert!(Instant::now() < until, "the relay never reported in");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Wait until nothing pending or claimed is left.
async fn drained(outbox: &Outbox) -> Stats {
    let until = Instant::now() + DEADLINE;
    loop {
        let stats = outbox.stats().await.unwrap();
        if stats.pending == 0 && stats.claimed == 0 {
            return stats;
        }
        assert!(Instant::now() < until, "not drained: {stats:?}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Wait until `done` says so.
async fn until<F: AsyncFn() -> bool>(what: &str, done: F) {
    let until = Instant::now() + DEADLINE;
    while !done().await {
        assert!(Instant::now() < until, "{what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Claim with no rule and no audit.
async fn take(outbox: &Outbox) -> Vec<Claimed> {
    outbox
        .claim(decide::deliver_all, record::nothing)
        .await
        .unwrap()
}

/// Record `events` as delivered, each in a transaction of its own.
async fn deliver(outbox: &Outbox, pool: &PgPool, events: &[Claimed]) -> usize {
    let mut transaction = pool.begin().await.unwrap();
    let written = outbox.delivered(&mut transaction, events).await.unwrap();
    transaction.commit().await.unwrap();
    written.len()
}

async fn fail(outbox: &Outbox, pool: &PgPool, event: &Claimed, reason: &str) -> Option<Attempt> {
    let mut transaction = pool.begin().await.unwrap();
    let written = outbox
        .failed(&mut transaction, event, reason)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    written
}

async fn give_back(outbox: &Outbox, pool: &PgPool, events: &[Claimed]) -> u64 {
    let mut transaction = pool.begin().await.unwrap();
    let returned = outbox.returned(&mut transaction, events).await.unwrap();
    transaction.commit().await.unwrap();
    returned
}

async fn release_as(pool: &PgPool, event: &Event, by: &str) -> bool {
    let mut transaction = pool.begin().await.unwrap();
    let released = release(&mut transaction, event.event_id, by, "cause_fixed")
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    released
}

/// A record closure writing the service's audit row.
async fn audit(attempt: &Attempt, transaction: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO axa_outbox_test_audit (attempt, event_id, outcome) VALUES ($1, $2, $3)",
    )
    .bind(attempt.id)
    .bind(attempt.event_id)
    .bind(attempt.outcome.as_str())
    .execute(&mut *transaction)
    .await?;
    Ok(())
}

/// What a broker took, in order, shared with a publisher.
#[derive(Clone, Default)]
struct Broker(Arc<Mutex<Vec<Claimed>>>);

impl Broker {
    fn take(&self, event: Claimed) {
        self.0.lock().unwrap().push(event);
    }

    fn event_ids(&self) -> Vec<Uuid> {
        self.0.lock().unwrap().iter().map(|e| e.event_id).collect()
    }

    fn len(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    /// How many times each event arrived.
    fn counts(&self) -> HashMap<Uuid, usize> {
        let mut counts = HashMap::new();
        for id in self.event_ids() {
            *counts.entry(id).or_default() += 1;
        }
        counts
    }
}

/// A publisher that always works.
fn taking(
    broker: &Broker,
) -> impl Fn(Claimed) -> std::future::Ready<Result<(), Failure>> + Send + Sync + 'static {
    let broker = broker.clone();
    move |event| {
        broker.take(event);
        std::future::ready(Ok(()))
    }
}

/// A relay running in the background, stopped when asked.
struct Relay {
    stop: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl Relay {
    /// A relay with no rule and no audit.
    fn start<P, F>(outbox: &Outbox, publish: P) -> Self
    where
        P: Fn(Claimed) -> F + Send + Sync + 'static,
        F: Future<Output = Result<(), Failure>> + Send + 'static,
    {
        let outbox = outbox.clone();
        Self::spawn(|stopped| outbox.run(decide::deliver_all, publish, record::nothing, stopped))
    }

    /// Any relay. The caller builds the run, so that its closures are known types
    /// where it is spawned.
    fn spawn<G, R>(go: G) -> Self
    where
        G: FnOnce(watch::Receiver<bool>) -> R,
        R: Future<Output = ()> + Send + 'static,
    {
        let (stop, stopped) = watch::channel(false);
        let task = tokio::spawn(go(stopped));
        Self { stop, task }
    }

    async fn stop(self) {
        self.stop.send(true).unwrap();
        tokio::time::timeout(DEADLINE, self.task)
            .await
            .expect("the relay did not stop")
            .unwrap();
    }
}

// OBX-1: an event commits or rolls back with the change.

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn an_event_rolls_back_with_its_transaction() {
    let _table = TABLE.lock().await;
    let (_outbox, pool) = fresh(quick()).await;
    let mut transaction = pool.begin().await.unwrap();
    write(
        &mut transaction,
        &Event::new("person", "updated", "1", json!({})),
    )
    .await
    .unwrap();
    assert_eq!(count(&pool, "axa_outbox_events").await, 0, "seen early");
    transaction.rollback().await.unwrap();
    assert_eq!(count(&pool, "axa_outbox_events").await, 0);
    assert_eq!(count(&pool, "axa_outbox_payloads").await, 0);
    assert_eq!(count(&pool, "axa_outbox_owed").await, 0);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn an_event_commits_with_its_transaction() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let event = add(&pool, "1").await;
    assert_eq!(state(&pool, &event).await, "written");
    assert_eq!(outbox.stats().await.unwrap().pending, 1);
    let payload: serde_json::Value =
        sqlx::query_scalar("SELECT payload FROM axa_outbox_payloads WHERE event_id = $1")
            .bind(event.event_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(payload, json!({ "key": "1" }));
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_skipped_payload_insert_fails_the_write() {
    let _table = TABLE.lock().await;
    let (_, pool) = fresh(quick()).await;
    skip_payload_change(&pool).await;
    let event = Event::new("person", "updated", "skip", json!({"name": "Ada"}));
    let mut tx = pool.begin().await.unwrap();
    assert!(write(&mut tx, &event).await.is_err());
    tx.rollback().await.unwrap();
    #[cfg(feature = "seaorm")]
    {
        use sea_orm::{Database, TransactionTrait};
        let db = Database::connect(uri()).await.unwrap();
        let tx = db.begin().await.unwrap();
        assert!(
            axa_transactional_outbox::write_seaorm(&tx, &event)
                .await
                .is_err()
        );
        tx.rollback().await.unwrap();
    }
    assert_eq!(count(&pool, "axa_outbox_events").await, 0);
    assert_eq!(count(&pool, "axa_outbox_owed").await, 0);
}

async fn skip_payload_change(pool: &PgPool) {
    skip_write(
        pool,
        "CREATE TRIGGER skip_payload BEFORE INSERT OR UPDATE ON axa_outbox_payloads
         FOR EACH ROW EXECUTE FUNCTION skip_test_write()",
    )
    .await;
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_skipped_payload_update_rolls_back_the_erasure() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let event = add(&pool, "skipped").await;
    skip_payload_change(&pool).await;
    // First suppress the attempt, then just the update. Neither may erase
    // anything even when the caller handles the failure and commits.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "CREATE TRIGGER skip_attempt BEFORE INSERT ON axa_outbox_attempts
                 FOR EACH ROW EXECUTE FUNCTION skip_test_write()",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    assert!(matches!(
        erase(&mut tx, event.event_id, "ops", "cleanup").await,
        Err(sqlx::Error::RowNotFound)
    ));
    sqlx::query("DROP TRIGGER skip_attempt ON axa_outbox_attempts")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(outcomes(&pool, &event).await, Vec::<String>::new());
    assert!(payload_of(&pool, &event).await.0.is_some());
    let mut tx = pool.begin().await.unwrap();
    let result = erase(&mut tx, event.event_id, "ops", "cleanup").await;
    tx.commit().await.unwrap();
    assert_eq!(outcomes(&pool, &event).await, Vec::<String>::new());
    assert!(result.is_err());
    assert!(payload_of(&pool, &event).await.0.is_some());
    assert_eq!(take(&outbox).await.len(), 1);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn an_erasure_cannot_leave_the_old_payload_in_place() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let event = add(&pool, "retained").await;
    keep_previous(
        &pool,
        "CREATE TRIGGER keep_payload BEFORE UPDATE ON axa_outbox_payloads
         FOR EACH ROW EXECUTE FUNCTION keep_previous()",
    )
    .await;
    let mut tx = pool.begin().await.unwrap();
    let result = erase(&mut tx, event.event_id, "ops", "cleanup").await;
    // Handling the error and committing unrelated changes is safe.
    tx.commit().await.unwrap();
    assert!(
        matches!(result, Err(sqlx::Error::RowNotFound)),
        "{result:?}"
    );
    assert_eq!(outcomes(&pool, &event).await, Vec::<String>::new());
    assert!(payload_of(&pool, &event).await.0.is_some());
    assert_eq!(take(&outbox).await[0].event_id, event.event_id);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn dropping_an_erasure_mid_write_leaves_no_partial_record() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let event = add(&pool, "interrupted").await;
    // Pause the INSERT before it returns to Rust. The UPDATE has not been sent.
    sqlx::query(
        "CREATE OR REPLACE FUNCTION pause_erasure() RETURNS trigger LANGUAGE plpgsql AS $$
                 BEGIN PERFORM pg_advisory_xact_lock(73182); RETURN NULL; END $$",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER pause_erase AFTER INSERT ON axa_outbox_attempts
                 FOR EACH ROW WHEN (NEW.outcome = 'erased') EXECUTE FUNCTION pause_erasure()",
    )
    .execute(&pool)
    .await
    .unwrap();
    let mut gate = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(73182)")
        .execute(&mut *gate)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    tokio::select! {
        result = erase(&mut tx, event.event_id, "ops", "cleanup") => panic!("unexpected completion: {result:?}"),
        () = until("the erasure never reached its insert", async || {
            sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT FROM pg_locks
                WHERE pid = $1 AND locktype = 'advisory' AND NOT granted)")
                .bind(pid).fetch_one(&pool).await.unwrap()
        }) => {}
    }
    gate.rollback().await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(outcomes(&pool, &event).await, Vec::<String>::new());
    assert!(payload_of(&pool, &event).await.0.is_some());
    assert_eq!(take(&outbox).await.len(), 1);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_repeated_event_id_fails_the_write() {
    let _table = TABLE.lock().await;
    let (_outbox, pool) = fresh(quick()).await;
    let event = add(&pool, "1").await;
    let mut transaction = pool.begin().await.unwrap();
    assert!(write(&mut transaction, &event).await.is_err());
}

#[cfg(feature = "seaorm")]
#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_seaorm_transaction_carries_an_event_too() {
    use sea_orm::{Database, TransactionTrait};
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let db = Database::connect(uri()).await.unwrap();

    let dropped = Event::new("person", "updated", "1", json!({ "name": "gone" }));
    let transaction = db.begin().await.unwrap();
    axa_transactional_outbox::write_seaorm(&transaction, &dropped)
        .await
        .unwrap();
    transaction.rollback().await.unwrap();
    assert_eq!(count(&pool, "axa_outbox_events").await, 0);

    let kept = Event::new("person", "updated", "1", json!({ "name": "Ada" }));
    let transaction = db.begin().await.unwrap();
    axa_transactional_outbox::write_seaorm(&transaction, &kept)
        .await
        .unwrap();
    transaction.commit().await.unwrap();

    // A refused payload fails a SeaORM write too.
    let writer = Writer::new(WriteOptions {
        max_payload_bytes: 4,
        ..WriteOptions::default()
    })
    .unwrap();
    let transaction = db.begin().await.unwrap();
    let large = Event::new("person", "updated", "1", json!({ "name": "Ada" }));
    assert!(writer.write_seaorm(&transaction, &large).await.is_err());
    transaction.rollback().await.unwrap();

    let batch = take(&outbox).await;
    assert_eq!(batch.len(), 1);
    assert_eq!(batch[0].event_id, kept.event_id);
    assert_eq!(batch[0].payload, json!({ "name": "Ada" }));
    assert_eq!(batch[0].key, "1");
}

// OBX-2 and OBX-3: nothing committed is lost, and delivered means the broker has it.

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn an_event_committed_before_a_crash_is_still_published() {
    let _table = TABLE.lock().await;
    let (_outbox, pool) = fresh(quick()).await;
    // The commit happened, and no relay ever heard of it. A later one finds the event.
    let event = add(&pool, "1").await;
    let outbox = Outbox::connect_existing(&uri(), quick()).await.unwrap();
    let broker = Broker::default();
    let relay = Relay::start(&outbox, taking(&broker));
    drained(&outbox).await;
    relay.stop().await;
    assert_eq!(broker.event_ids(), [event.event_id]);
    assert_eq!(outcomes(&pool, &event).await, ["claimed", "delivered"]);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_failed_publish_is_not_delivered() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        max_attempts: 5,
        ..quick()
    })
    .await;
    let event = add(&pool, "1").await;
    let relay = Relay::start(&outbox, |_| async {
        Err(Failure::rejected("broker_said_no"))
    });
    until("not tried twice", async || {
        claims_of(&pool, &event).await >= 2
    })
    .await;
    relay.stop().await;
    let all = outcomes(&pool, &event).await;
    assert!(!all.contains(&"delivered".to_string()), "{all:?}");
    let reason: Option<String> = sqlx::query_scalar(
        "SELECT reason FROM axa_outbox_attempts WHERE event_id = $1 AND outcome = 'rejected'
         LIMIT 1",
    )
    .bind(event.event_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(reason.as_deref(), Some("broker_said_no"));
}

/// The child's part: publish to a table, as a broker that outlives the relay, and hang
/// on the third event after the broker has it, as a crash before the ack does.
async fn relay_until_killed() {
    let pool = admin().await;
    let outbox = Outbox::connect_existing(
        &uri(),
        OutboxOptions {
            batch_size: 10,
            ..quick()
        },
    )
    .await
    .unwrap();
    let seen = Arc::new(AtomicUsize::new(0));
    let (_stop, stopped) = watch::channel(false);
    outbox
        .run(
            decide::deliver_all,
            move |event| {
                let (pool, seen) = (pool.clone(), seen.clone());
                async move {
                    sqlx::query("INSERT INTO axa_outbox_test_broker (event_id) VALUES ($1)")
                        .bind(event.event_id)
                        .execute(&pool)
                        .await
                        .map_err(|_| Failure::unavailable("broker_down"))?;
                    if seen.fetch_add(1, Ordering::SeqCst) == 2 {
                        std::future::pending::<()>().await;
                    }
                    Ok(())
                }
            },
            record::nothing,
            stopped,
        )
        .await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_relay_killed_mid_batch_loses_nothing() {
    const TEST: &str = "a_relay_killed_mid_batch_loses_nothing";
    if std::env::var_os(ROLE).is_some() {
        relay_until_killed().await;
        return;
    }
    let _table = TABLE.lock().await;
    let (_outbox, pool) = fresh(quick()).await;
    sqlx::query("DROP TABLE IF EXISTS axa_outbox_test_broker")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("CREATE TABLE axa_outbox_test_broker (event_id UUID NOT NULL)")
        .execute(&pool)
        .await
        .unwrap();
    let mut events = Vec::new();
    for number in 0_i32..20_i32 {
        events.push(add(&pool, &number.to_string()).await);
    }
    let broker = async |pool: &PgPool| -> Vec<Uuid> {
        sqlx::query_scalar("SELECT event_id FROM axa_outbox_test_broker")
            .fetch_all(pool)
            .await
            .unwrap()
    };

    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([TEST, "--exact", "--nocapture", "--include-ignored"])
        .env(ROLE, "relay")
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let until = Instant::now() + DEADLINE;
    while broker(&pool).await.len() < 3 {
        assert!(Instant::now() < until, "the relay published nothing");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // SIGKILL: no unwinding, no return, and no chance to say anything.
    child.kill().unwrap();
    child.wait().unwrap();

    // Two acknowledged, one taken and not acknowledged, seven claimed and never tried,
    // and ten never claimed.
    let mut states: HashMap<String, usize> = HashMap::new();
    for event in &events {
        *states.entry(state(&pool, event).await).or_default() += 1;
    }
    assert_eq!(states["delivered"], 2, "{states:?}");
    assert_eq!(states["claimed"], 8, "{states:?}");
    assert_eq!(states["written"], 10, "{states:?}");

    // Events in a live claim are left alone until it goes quiet.
    let replacement = Outbox::connect_existing(&uri(), quick()).await.unwrap();
    assert_eq!(replacement.recover(record::nothing).await.unwrap(), 0);
    go_quiet(&pool).await;
    // Once it has, the eight claimed with the dead relay go back, and are counted.
    assert_eq!(replacement.recover(record::nothing).await.unwrap(), 8);
    assert_eq!(replacement.recover(record::nothing).await.unwrap(), 0);

    let pool_for_publisher = pool.clone();
    let relay = Relay::start(&replacement, move |event| {
        let pool = pool_for_publisher.clone();
        async move {
            sqlx::query("INSERT INTO axa_outbox_test_broker (event_id) VALUES ($1)")
                .bind(event.event_id)
                .execute(&pool)
                .await
                .map_err(|_| Failure::unavailable("broker_down"))?;
            Ok(())
        }
    });
    drained(&replacement).await;
    relay.stop().await;

    let arrived = broker(&pool).await;
    let mut counts: HashMap<Uuid, usize> = HashMap::new();
    for id in &arrived {
        *counts.entry(*id).or_default() += 1;
    }
    for event in &events {
        assert_eq!(state(&pool, event).await, "delivered");
        assert!(counts.contains_key(&event.event_id), "lost an event");
    }
    // Exactly the event caught between the broker and the ack came twice.
    assert_eq!(arrived.len(), 21);
    assert_eq!(counts.values().filter(|count| **count == 2).count(), 1);
    // The eight lost with the relay are on record as lost.
    let lost: i64 =
        sqlx::query_scalar("SELECT count(*) FROM axa_outbox_attempts WHERE outcome = 'lost'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(lost, 8);
    sqlx::query("DROP TABLE axa_outbox_test_broker")
        .execute(&pool)
        .await
        .unwrap();
}

// OBX-4: several relays.

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn several_relays_publish_each_event_once() {
    let _table = TABLE.lock().await;
    let options = OutboxOptions {
        batch_size: 20,
        ..quick()
    };
    let (outbox, pool) = fresh(options.clone()).await;
    let mut events = HashSet::new();
    let mut transaction = pool.begin().await.unwrap();
    for number in 0_i32..400_i32 {
        let event = Event::new("person", "updated", number.to_string(), json!({}));
        write(&mut transaction, &event).await.unwrap();
        events.insert(event.event_id);
    }
    transaction.commit().await.unwrap();

    let broker = Broker::default();
    let mut relays = Vec::new();
    for _ in 0_i32..8_i32 {
        // Separate connections, as separate processes would have.
        let relay = Outbox::connect_existing(&uri(), options.clone())
            .await
            .unwrap();
        let broker = broker.clone();
        relays.push(Relay::start(&relay, move |event| {
            let broker = broker.clone();
            async move {
                tokio::task::yield_now().await;
                broker.take(event);
                Ok(())
            }
        }));
    }
    drained(&outbox).await;
    for relay in relays {
        relay.stop().await;
    }
    assert_eq!(broker.len(), 400);
    let counts = broker.counts();
    assert_eq!(counts.keys().copied().collect::<HashSet<_>>(), events);
    assert!(counts.values().all(|count| *count == 1), "a repeat");
    let claimed: i64 =
        sqlx::query_scalar("SELECT count(*) FROM axa_outbox_attempts WHERE outcome = 'claimed'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(claimed, 400, "an event claimed twice");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn two_claims_at_once_share_nothing() {
    let _table = TABLE.lock().await;
    let options = OutboxOptions {
        batch_size: 5,
        ..quick()
    };
    let (_outbox, pool) = fresh(options.clone()).await;
    for number in 0_i32..40_i32 {
        add(&pool, &number.to_string()).await;
    }
    let mut claims = Vec::new();
    for _ in 0_i32..8_i32 {
        let outbox = Outbox::connect_existing(&uri(), options.clone())
            .await
            .unwrap();
        claims.push(tokio::spawn(async move { take(&outbox).await }));
    }
    let mut held = Vec::new();
    for claim in claims {
        held.extend(claim.await.unwrap().into_iter().map(|event| event.id));
    }
    let unique: HashSet<_> = held.iter().collect();
    assert_eq!(held.len(), unique.len(), "one event in two claims");
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn an_incomplete_claim_rolls_back_the_whole_batch() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let first = add(&pool, "first").await;
    let second = add(&pool, "second").await;
    // Suppress only the second attempt. Checking for any write would miss it.
    skip_write(
        &pool,
        "CREATE TRIGGER skip_claim BEFORE INSERT ON axa_outbox_attempts
        FOR EACH ROW WHEN (NEW.id = 2) EXECUTE FUNCTION skip_test_write()",
    )
    .await;
    let result = outbox.claim(decide::deliver_all, record::nothing).await;
    assert!(result.is_err(), "{result:?}");
    assert_eq!(count(&pool, "axa_outbox_leases").await, 0);
    assert_eq!(count(&pool, "axa_outbox_attempts").await, 0);
    assert_eq!(outbox.stats().await.unwrap().pending, 2);
    sqlx::query("DROP TRIGGER skip_claim ON axa_outbox_attempts")
        .execute(&pool)
        .await
        .unwrap();
    let batch = take(&outbox).await;
    assert_eq!(
        [batch[0].event_id, batch[1].event_id],
        [first.event_id, second.event_id]
    );
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_skipped_lease_leaves_no_claim() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let event = add(&pool, "one").await;
    skip_write(
        &pool,
        "CREATE TRIGGER skip_lease BEFORE INSERT ON axa_outbox_leases
        FOR EACH ROW EXECUTE FUNCTION skip_test_write()",
    )
    .await;
    let result = outbox.claim(decide::deliver_all, record::nothing).await;
    assert!(result.is_err(), "{result:?}");
    assert_eq!(state(&pool, &event).await, "written");
    assert_eq!(outbox.recover(record::nothing).await.unwrap(), 0);
    sqlx::query("DROP TRIGGER skip_lease ON axa_outbox_leases")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(take(&outbox).await[0].attempts, 1_i32);
}

// OBX-5: a claim whose relay died is recovered from its attempts.

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_claim_not_heard_from_comes_back() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let event = add(&pool, "1").await;
    assert_eq!(take(&outbox).await.len(), 1);
    assert_eq!(take(&outbox).await.len(), 0, "taken twice");
    go_quiet(&pool).await;
    // Nothing else has to run: the next claim recovers it, and edits nothing.
    let again = take(&outbox).await;
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].event_id, event.event_id);
    assert_eq!(again[0].attempts, 2_i32);
    assert_eq!(
        outcomes(&pool, &event).await,
        ["claimed", "lost", "claimed"]
    );
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn an_event_that_keeps_killing_relays_is_abandoned() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        max_attempts: 2,
        ..quick()
    })
    .await;
    let event = add(&pool, "1").await;
    take(&outbox).await;
    go_quiet(&pool).await;
    assert_eq!(take(&outbox).await.len(), 1);
    go_quiet(&pool).await;
    assert_eq!(take(&outbox).await.len(), 0);
    assert_eq!(
        outcomes(&pool, &event).await,
        ["claimed", "lost", "claimed", "abandoned"]
    );
    assert_eq!(outbox.stats().await.unwrap().failed, 1);
    // No lease is left behind once its claims have ended.
    assert_eq!(count(&pool, "axa_outbox_leases").await, 0);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_slow_publish_that_reports_in_is_not_taken_for_lost() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        heartbeat_interval: Duration::from_millis(30),
        ..quick()
    })
    .await;
    let event = add(&pool, "1").await;
    // Sequence increments survive rollback. The initial lease succeeds, the first
    // heartbeat fails, and the next heartbeat can update the same lease.
    for sql in [
        "CREATE SEQUENCE axa_outbox_test_beats OWNED BY axa_outbox_leases.heard_at",
        "ALTER TABLE axa_outbox_leases ADD CONSTRAINT refuse_first_beat
         CHECK (nextval('axa_outbox_test_beats') <> 2)",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    // The publish lasts until the test lets it go, however slow the machine is.
    let gate = Arc::new(Notify::new());
    let held = gate.clone();
    let relay = Relay::start(&outbox, move |_| {
        let held = held.clone();
        async move {
            held.notified().await;
            Ok(())
        }
    });
    until_claimed(&pool).await;
    until(
        "heartbeat did not resume after database refusal",
        async || {
            sqlx::query_scalar::<_, bool>("SELECT last_value >= 3 FROM axa_outbox_test_beats")
                .fetch_one(&pool)
                .await
                .unwrap()
        },
    )
    .await;
    go_quiet(&pool).await;
    until_reported_in(&pool).await;
    assert_eq!(outbox.recover(record::nothing).await.unwrap(), 0);
    gate.notify_one();
    drained(&outbox).await;
    relay.stop().await;
    assert_eq!(outcomes(&pool, &event).await, ["claimed", "delivered"]);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_heartbeat_counts_only_the_leases_it_renewed() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let first = add(&pool, "first").await;
    let mut batch = take(&outbox).await;
    add(&pool, "second").await;
    batch.extend(take(&outbox).await);
    go_quiet(&pool).await;
    sqlx::raw_sql(
        "CREATE OR REPLACE FUNCTION miss_one_lease() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
             IF OLD.claim = (SELECT claim FROM axa_outbox_owed ORDER BY id LIMIT 1) THEN
                 RETURN OLD;
             END IF;
             RETURN NEW;
         END $$;
         CREATE TRIGGER miss_one_lease BEFORE UPDATE ON axa_outbox_leases
         FOR EACH ROW EXECUTE FUNCTION miss_one_lease()",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(outbox.heartbeat(&batch).await.unwrap(), 1);
    assert_eq!(claims(&pool).await, (2_i64, 1_i64));
    assert_eq!(outbox.recover(record::nothing).await.unwrap(), 1);
    assert_eq!(outcomes(&pool, &first).await, ["claimed", "lost"]);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_sub_millisecond_heartbeat_interval_connects_and_reports_in() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        heartbeat_interval: Duration::from_micros(200),
        ..quick()
    })
    .await;
    let event = add(&pool, "1").await;
    let gate = Arc::new(Notify::new());
    let held = gate.clone();
    let relay = Relay::start(&outbox, move |_| {
        let held = held.clone();
        async move {
            held.notified().await;
            Ok(())
        }
    });
    until_claimed(&pool).await;
    go_quiet(&pool).await;
    until_reported_in(&pool).await;
    assert_eq!(outbox.recover(record::nothing).await.unwrap(), 0);
    gate.notify_one();
    drained(&outbox).await;
    relay.stop().await;
    assert_eq!(outcomes(&pool, &event).await, ["claimed", "delivered"]);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_batch_of_quick_publishes_reports_in_too() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        heartbeat_interval: Duration::from_millis(50),
        ..quick()
    })
    .await;
    // Each publish is shorter than the heartbeat, and the batch is much longer.
    let mut events = Vec::new();
    for number in 0_i32..30_i32 {
        events.push(add(&pool, &number.to_string()).await);
    }
    // The last waits for the test, so that the batch is still held when it looks.
    let gate = Arc::new(Notify::new());
    let held = gate.clone();
    let relay = Relay::start(&outbox, move |event| {
        let held = held.clone();
        async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            if event.key == "29" {
                held.notified().await;
            }
            Ok(())
        }
    });
    until_claimed(&pool).await;
    go_quiet(&pool).await;
    until_reported_in(&pool).await;
    assert_eq!(outbox.recover(record::nothing).await.unwrap(), 0);
    gate.notify_one();
    drained(&outbox).await;
    relay.stop().await;
    for event in &events {
        assert_eq!(claims_of(&pool, event).await, 1, "published twice");
    }
}

// OBX-6: stale work.

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_late_failure_changes_nothing() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let event = add(&pool, "1").await;
    let first = take(&outbox).await;
    go_quiet(&pool).await;
    let second = take(&outbox).await;
    assert!(
        fail(&outbox, &pool, &first[0], "from_the_past")
            .await
            .is_none()
    );
    assert_eq!(state(&pool, &event).await, "claimed");
    assert_eq!(deliver(&outbox, &pool, &second).await, 1);
    assert_eq!(state(&pool, &event).await, "delivered");
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_late_return_changes_nothing() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let event = add(&pool, "1").await;
    let first = take(&outbox).await;
    go_quiet(&pool).await;
    let _second = take(&outbox).await;
    assert_eq!(give_back(&outbox, &pool, &first).await, 0);
    assert_eq!(state(&pool, &event).await, "claimed");
}

// OBX-29: every attempt names its relay and its claim.

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_late_success_is_kept_as_its_own_attempt() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let other = Outbox::connect_existing(&uri(), quick()).await.unwrap();
    let event = add(&pool, "1").await;
    let first = take(&outbox).await;
    go_quiet(&pool).await;
    // Another relay takes over, and both then succeed.
    let second = take(&other).await;
    assert_eq!(second.len(), 1);
    assert_eq!(deliver(&outbox, &pool, &first).await, 1, "a late success");
    assert_eq!(deliver(&other, &pool, &second).await, 1);
    assert_eq!(
        outcomes(&pool, &event).await,
        ["claimed", "lost", "claimed", "delivered", "delivered"]
    );
    // The duplicate is on record: two deliveries, each naming its own claim.
    let deliveries: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT relay, claim FROM axa_outbox_attempts
         WHERE event_id = $1 AND outcome = 'delivered' ORDER BY id",
    )
    .bind(event.event_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        deliveries,
        [
            (outbox.relay(), first[0].claim),
            (other.relay(), second[0].claim)
        ]
    );
    // Each success counts once.
    assert_eq!(deliver(&outbox, &pool, &first).await, 0);
    assert_eq!(take(&outbox).await.len(), 0);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn each_attempt_names_its_relay_and_claim() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        retry_backoff: Duration::ZERO,
        ..quick()
    })
    .await;
    let event = add(&pool, "1").await;
    let first = take(&outbox).await;
    fail(&outbox, &pool, &first[0], "broker_rejected")
        .await
        .unwrap();
    let second = take(&outbox).await;
    assert_ne!(first[0].claim, second[0].claim);
    deliver(&outbox, &pool, &second).await;
    let rows: Vec<(String, Uuid, Uuid)> = sqlx::query_as(
        "SELECT outcome, relay, claim FROM axa_outbox_attempts WHERE event_id = $1 ORDER BY id",
    )
    .bind(event.event_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    let relay = outbox.relay();
    assert_eq!(
        rows,
        [
            ("claimed".to_string(), relay, first[0].claim),
            ("rejected".to_string(), relay, first[0].claim),
            ("claimed".to_string(), relay, second[0].claim),
            ("delivered".to_string(), relay, second[0].claim),
        ]
    );
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn an_outcome_must_match_its_claim() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let other = Outbox::connect_existing(&uri(), quick()).await.unwrap();
    let event = add(&pool, "1").await;
    let batch = take(&outbox).await;
    // A made-up claim, or another relay's report of this one, writes nothing.
    let forged = Claimed {
        claim: Uuid::new_v4(),
        ..batch[0].clone()
    };
    assert_eq!(
        deliver(&outbox, &pool, std::slice::from_ref(&forged)).await,
        0
    );
    assert!(fail(&outbox, &pool, &forged, "forged").await.is_none());
    assert_eq!(give_back(&outbox, &pool, &[forged]).await, 0);
    let borrowed = Claimed {
        relay: other.relay(),
        ..batch[0].clone()
    };
    assert_eq!(deliver(&other, &pool, &[borrowed]).await, 0);
    assert_eq!(outcomes(&pool, &event).await, ["claimed"]);
    // The real claim still can.
    assert_eq!(deliver(&outbox, &pool, &batch).await, 1);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn returning_a_claim_twice_in_one_batch_records_it_once() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let event = add(&pool, "one").await;
    let other = add(&pool, "two").await;
    let batch = take(&outbox).await;
    let repeated = [batch[0].clone(), batch[1].clone(), batch[0].clone()];
    assert_eq!(give_back(&outbox, &pool, &repeated).await, 2);
    assert_eq!(give_back(&outbox, &pool, &batch).await, 0);
    for row in [&event, &other] {
        assert_eq!(outcomes(&pool, row).await, ["claimed", "returned"]);
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn only_the_claiming_relay_can_report_on_a_batch() {
    let _table = TABLE.lock().await;
    let (owner, pool) = fresh(quick()).await;
    let other = Outbox::connect_existing(&uri(), quick()).await.unwrap();
    let event = add(&pool, "one").await;
    let batch = take(&owner).await;
    let mut mislabeled = batch[0].clone();
    mislabeled.relay = other.relay();
    for (relay, item) in [
        (&other, &batch[0]),
        (&owner, &mislabeled),
        (&other, &mislabeled),
    ] {
        let items = std::slice::from_ref(item);
        assert!(!relay.publishing(item).await.unwrap());
        assert_eq!(relay.heartbeat(items).await.unwrap(), 0);
        let mut tx = pool.begin().await.unwrap();
        assert!(
            relay
                .failed(&mut tx, item, "reject")
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            relay
                .refused(&mut tx, item, "refuse")
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(relay.returned(&mut tx, items).await.unwrap(), 0);
        assert_eq!(relay.delivered(&mut tx, items).await.unwrap().len(), 0);
        tx.commit().await.unwrap();
    }
    assert_eq!(outcomes(&pool, &event).await, ["claimed"]);
    let same = owner.clone();
    assert_eq!(same.heartbeat(&batch).await.unwrap(), 1);
    assert!(same.publishing(&batch[0]).await.unwrap());
    assert_eq!(deliver(&same, &pool, &batch).await, 1);
}

// OBX-7: a poison event.

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_poison_event_does_not_hold_up_other_keys() {
    let _table = TABLE.lock().await;
    // Its retry is far off, so it never finishes during the test, and a round that
    // stopped at it would sleep past the end of the test too.
    let (outbox, pool) = fresh(OutboxOptions {
        retry_backoff: Duration::from_mins(10),
        poll_interval: Duration::from_hours(1),
        ..quick()
    })
    .await;
    let poison = add(&pool, "poison").await;
    let mut others = Vec::new();
    for number in 0_i32..10_i32 {
        others.push(add(&pool, &number.to_string()).await);
    }
    let broker = Broker::default();
    let publisher = broker.clone();
    let poison_id = poison.event_id;
    let relay = Relay::start(&outbox, move |event| {
        let broker = publisher.clone();
        async move {
            if event.event_id == poison_id {
                return Err(Failure::rejected("too_large"));
            }
            broker.take(event);
            Ok(())
        }
    });
    let until = Instant::now() + DEADLINE;
    while broker.len() < 10 {
        assert!(Instant::now() < until, "held up behind the poison event");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    relay.stop().await;
    for event in &others {
        assert_eq!(state(&pool, event).await, "delivered");
    }
    assert_eq!(
        latest(&pool, &poison).await,
        Some(("rejected".to_string(), Some("too_large".to_string())))
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn an_event_out_of_attempts_is_kept_and_frees_its_key() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        max_attempts: 3,
        ..quick()
    })
    .await;
    let poison = add(&pool, "1").await;
    let behind = add(&pool, "1").await;
    let broker = Broker::default();
    let publisher = broker.clone();
    let tries = Arc::new(AtomicUsize::new(0));
    let counted = tries.clone();
    let poison_id = poison.event_id;
    let relay = Relay::start(&outbox, move |event| {
        let broker = publisher.clone();
        let counted = counted.clone();
        async move {
            if event.event_id == poison_id {
                counted.fetch_add(1, Ordering::SeqCst);
                return Err(Failure::rejected("too_large"));
            }
            broker.take(event);
            Ok(())
        }
    });
    let stats = drained(&outbox).await;
    relay.stop().await;
    assert_eq!(tries.load(Ordering::SeqCst), 3);
    assert_eq!(stats.failed, 1);
    assert_eq!(
        outcomes(&pool, &poison).await,
        [
            "claimed", "rejected", "claimed", "rejected", "claimed", "failed"
        ]
    );
    assert_eq!(broker.event_ids(), [behind.event_id]);
    // Its payload is kept.
    assert_eq!(count(&pool, "axa_outbox_payloads").await, 2);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_failed_event_can_be_released_by_a_named_person() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        max_attempts: 1,
        ..quick()
    })
    .await;
    let event = add(&pool, "1").await;
    let batch = take(&outbox).await;
    let failed = fail(&outbox, &pool, &batch[0], "too_large").await.unwrap();
    assert_eq!(failed.outcome, Outcome::Failed);
    assert_eq!(take(&outbox).await.len(), 0);

    // Who and why must be codes, and a refused release changes nothing.
    let mut transaction = pool.begin().await.unwrap();
    let error = release(&mut transaction, event.event_id, "", "cause_fixed")
        .await
        .unwrap_err();
    assert!(matches!(&error, sqlx::Error::Encode(inner)
        if matches!(inner.downcast_ref::<Refused>(), Some(Refused::NotACode { what: "by" }))));
    drop(transaction);

    // A release rolled back with its transaction leaves the event failed.
    let mut transaction = pool.begin().await.unwrap();
    assert!(
        release(&mut transaction, event.event_id, "ops@example.com", "x")
            .await
            .unwrap()
    );
    transaction.rollback().await.unwrap();
    assert_eq!(state(&pool, &event).await, "failed");

    assert!(release_as(&pool, &event, "ops@example.com").await);
    assert!(!release_as(&pool, &event, "ops@example.com").await, "twice");
    let (by, reason): (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT by, reason FROM axa_outbox_attempts WHERE event_id = $1 AND outcome = 'released'",
    )
    .bind(event.event_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(by.as_deref(), Some("ops@example.com"));
    assert_eq!(reason.as_deref(), Some("cause_fixed"));
    let again = take(&outbox).await;
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].attempts, 1_i32, "attempts are cleared");
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_release_cannot_leave_the_working_row_failed() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        max_attempts: 1,
        ..quick()
    })
    .await;
    let event = add(&pool, "one").await;
    let batch = take(&outbox).await;
    fail(&outbox, &pool, &batch[0], "rejected").await.unwrap();
    keep_previous(
        &pool,
        "CREATE TRIGGER keep_failure BEFORE UPDATE OF state ON axa_outbox_owed
         FOR EACH ROW EXECUTE FUNCTION keep_previous()",
    )
    .await;
    let mut tx = pool.begin().await.unwrap();
    let result = release(&mut tx, event.event_id, "ops", "fixed").await;
    tx.rollback().await.unwrap();
    assert!(result.is_err(), "{result:?}");
    assert_eq!(outcomes(&pool, &event).await, ["claimed", "failed"]);
    assert_eq!(outbox.stats().await.unwrap().failed, 1);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_skipped_release_is_a_write_failure() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        max_attempts: 1,
        ..quick()
    })
    .await;
    let event = add(&pool, "one").await;
    let batch = take(&outbox).await;
    fail(&outbox, &pool, &batch[0], "bad").await.unwrap();
    skip_write(
        &pool,
        "CREATE TRIGGER skip_release BEFORE INSERT ON axa_outbox_attempts
        FOR EACH ROW WHEN (NEW.outcome = 'released') EXECUTE FUNCTION skip_test_write()",
    )
    .await;
    let mut tx = pool.begin().await.unwrap();
    let result = release(&mut tx, event.event_id, "ops", "fixed").await;
    tx.rollback().await.unwrap();
    assert!(result.is_err(), "{result:?}");
    assert_eq!(outcomes(&pool, &event).await, ["claimed", "failed"]);
    sqlx::query("DROP TRIGGER skip_release ON axa_outbox_attempts")
        .execute(&pool)
        .await
        .unwrap();
    assert!(release_as(&pool, &event, "ops").await);
    assert!(!release_as(&pool, &event, "ops").await);
}

// OBX-8: order.

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_key_goes_out_in_order_across_relays() {
    let _table = TABLE.lock().await;
    let options = OutboxOptions {
        batch_size: 7,
        ..quick()
    };
    let (outbox, pool) = fresh(options.clone()).await;
    let mut transaction = pool.begin().await.unwrap();
    for _ in 0_i32..40_i32 {
        for key in ["a", "b", "c", "d", "e"] {
            let event = Event::new("person", "updated", key, json!({}));
            write(&mut transaction, &event).await.unwrap();
        }
    }
    transaction.commit().await.unwrap();

    let broker = Broker::default();
    let mut relays = Vec::new();
    for _ in 0_i32..4_i32 {
        let relay = Outbox::connect_existing(&uri(), options.clone())
            .await
            .unwrap();
        let broker = broker.clone();
        relays.push(Relay::start(&relay, move |event| {
            let broker = broker.clone();
            async move {
                tokio::task::yield_now().await;
                broker.take(event);
                Ok(())
            }
        }));
    }
    drained(&outbox).await;
    for relay in relays {
        relay.stop().await;
    }
    let mut last: HashMap<String, i64> = HashMap::new();
    let arrivals = broker.0.lock().unwrap();
    assert_eq!(arrivals.len(), 200);
    for event in arrivals.iter() {
        let before = last.insert(event.key.clone(), event.id).unwrap_or(0);
        assert!(before < event.id, "{} out of order", event.key);
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn one_topic_and_key_is_one_line() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    add(&pool, "1").await;
    add(&pool, "1").await;
    let other_topic = add_to(&pool, "place", "1").await;
    // The second event waits for the first, and another topic does not.
    let batch = take(&outbox).await;
    assert_eq!(batch.len(), 2);
    assert_eq!(batch[1].event_id, other_topic.event_id);
    assert!(batch[0].id < batch[1].id);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_retry_holds_back_only_its_own_key() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        retry_backoff: Duration::from_mins(10),
        ..quick()
    })
    .await;
    let first = add(&pool, "1").await;
    let _second = add(&pool, "1").await;
    let other = add(&pool, "2").await;
    let batch = take(&outbox).await;
    assert_eq!(batch.len(), 2);
    fail(&outbox, &pool, &batch[0], "no").await.unwrap();
    deliver(&outbox, &pool, &batch[1..]).await;
    assert_eq!(state(&pool, &first).await, "rejected");
    assert_eq!(state(&pool, &other).await, "delivered");
    // The first is waiting for its retry, and the second must not pass it.
    assert_eq!(take(&outbox).await.len(), 0);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_recovered_event_goes_before_those_behind_it() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let first = add(&pool, "1").await;
    let second = add(&pool, "1").await;
    take(&outbox).await;
    go_quiet(&pool).await;
    let batch = take(&outbox).await;
    assert_eq!(batch.len(), 1);
    assert_eq!(batch[0].event_id, first.event_id);
    deliver(&outbox, &pool, &batch).await;
    let batch = take(&outbox).await;
    assert_eq!(batch[0].event_id, second.event_id);
}

// OBX-37: a topic with no order.

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_topic_with_no_order_is_not_held_back() {
    let _table = TABLE.lock().await;
    let mut options = OutboxOptions {
        retry_backoff: Duration::from_mins(10),
        ..quick()
    };
    options.topic_order.insert("audit".into(), Order::None);
    let (outbox, pool) = fresh(options).await;
    let stuck = add_to(&pool, "audit", "1").await;
    let behind = add_to(&pool, "audit", "1").await;
    let ordered = add_to(&pool, "person", "1").await;
    let _waits = add_to(&pool, "person", "1").await;
    // Both audit events are taken at once, and only the first person event.
    let batch = take(&outbox).await;
    let taken: HashSet<Uuid> = batch.iter().map(|event| event.event_id).collect();
    assert_eq!(
        taken,
        HashSet::from([stuck.event_id, behind.event_id, ordered.event_id])
    );
    // One stuck audit event holds back nothing.
    let stuck_claim = batch.iter().find(|e| e.event_id == stuck.event_id).unwrap();
    fail(&outbox, &pool, stuck_claim, "no").await.unwrap();
    let rest: Vec<Claimed> = batch
        .iter()
        .filter(|e| e.event_id != stuck.event_id)
        .cloned()
        .collect();
    deliver(&outbox, &pool, &rest).await;
    let audit = add_to(&pool, "audit", "1").await;
    let next = take(&outbox).await;
    assert!(
        next.iter().any(|e| e.event_id == audit.event_id),
        "held back"
    );
}

// OBX-9: an outage.

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn an_outage_charges_nothing_and_stops_the_round() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        max_attempts: 2,
        batch_size: 50,
        ..quick()
    })
    .await;
    let mut events = Vec::new();
    for number in 0_i32..50_i32 {
        events.push(add(&pool, &number.to_string()).await);
    }
    let tries = Arc::new(AtomicUsize::new(0));
    let counted = tries.clone();
    let relay = Relay::start(&outbox, move |_| {
        counted.fetch_add(1, Ordering::SeqCst);
        async { Err(Failure::unavailable("connection_refused")) }
    });
    until("too few rounds", async || tries.load(Ordering::SeqCst) >= 3).await;
    relay.stop().await;
    // Each round tried one event, and nothing was charged however many rounds ran.
    let stats = outbox.stats().await.unwrap();
    assert_eq!((stats.pending, stats.claimed, stats.failed), (50, 0, 0));
    let charged: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM axa_outbox_attempts
         WHERE outcome NOT IN ('claimed', 'returned')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(charged, 0, "charged for an outage");
    let rounds: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM axa_outbox_attempts WHERE reason = 'connection_refused'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        usize::try_from(rounds).unwrap(),
        tries.load(Ordering::SeqCst)
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn the_events_go_out_once_the_broker_is_back() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    for number in 0_i32..5_i32 {
        add(&pool, &number.to_string()).await;
    }
    let up = Arc::new(AtomicUsize::new(0));
    let calls = Arc::new(AtomicUsize::new(0));
    let broker = Broker::default();
    let (publisher, state, counted) = (broker.clone(), up.clone(), calls.clone());
    let relay = Relay::start(&outbox, move |event| {
        let (broker, state, counted) = (publisher.clone(), state.clone(), counted.clone());
        async move {
            counted.fetch_add(1, Ordering::SeqCst);
            if state.load(Ordering::SeqCst) == 0 {
                return Err(Failure::unavailable("down"));
            }
            broker.take(event);
            Ok(())
        }
    });
    until("never tried", async || calls.load(Ordering::SeqCst) >= 2).await;
    up.store(1, Ordering::SeqCst);
    drained(&outbox).await;
    relay.stop().await;
    assert_eq!(broker.len(), 5);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_refusal_called_an_outage_holds_up_only_its_key() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        retry_backoff: Duration::from_mins(10),
        ..quick()
    })
    .await;
    let poison = add(&pool, "poison").await;
    let behind = add(&pool, "poison").await;
    let mut others = Vec::new();
    for number in 0_i32..10_i32 {
        others.push(add(&pool, &number.to_string()).await);
    }
    let broker = Broker::default();
    let publisher = broker.clone();
    let poison_id = poison.event_id;
    let relay = Relay::start(&outbox, move |event| {
        let broker = publisher.clone();
        async move {
            if event.event_id == poison_id {
                return Err(Failure::unavailable("always"));
            }
            broker.take(event);
            Ok(())
        }
    });
    let until = Instant::now() + DEADLINE;
    while broker.len() < 10 {
        assert!(Instant::now() < until, "held up behind the poison event");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    relay.stop().await;
    assert_eq!(
        state(&pool, &poison).await,
        "returned",
        "charged for an outage"
    );
    assert_eq!(state(&pool, &behind).await, "written");
}

// OBX-10: retries.

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn waiting_for_the_working_row_does_not_spend_the_retry_backoff() {
    let _table = TABLE.lock().await;
    for outage in [false, true] {
        let (outbox, pool) = fresh(OutboxOptions {
            retry_backoff: Duration::from_mins(10),
            ..quick()
        })
        .await;
        let event = add(&pool, "busy").await;
        let started = Arc::new(Notify::new());
        let finish = Arc::new(Notify::new());
        let (sending, proceed) = (started.clone(), finish.clone());
        let relay = Relay::start(&outbox, move |_| {
            let (sending, proceed) = (sending.clone(), proceed.clone());
            async move {
                sending.notify_one();
                proceed.notified().await;
                Err(if outage {
                    Failure::unavailable("down")
                } else {
                    Failure::rejected("no")
                })
            }
        });
        tokio::time::timeout(DEADLINE, started.notified())
            .await
            .unwrap();
        // Block the outcome, after the relay has already marked the publish.
        let mut lock = pool.begin().await.unwrap();
        let blocker: i32 = sqlx::query_scalar(
            "SELECT pg_backend_pid() FROM axa_outbox_owed WHERE event_id = $1 FOR UPDATE",
        )
        .bind(event.event_id)
        .fetch_one(&mut *lock)
        .await
        .unwrap();
        finish.notify_one();
        wait_for_blocked_relay(&pool, blocker).await;
        let earliest: i64 = sqlx::query_scalar(
            "SELECT (extract(epoch FROM clock_timestamp() + interval '10 minutes') * 1000000)::bigint",
        )
        .fetch_one(&mut *lock)
        .await
        .unwrap();
        lock.rollback().await.unwrap();
        relay.stop().await;
        let outcome = if outage { "returned" } else { "rejected" };
        assert_eq!(outcomes(&pool, &event).await, ["claimed", outcome]);
        let retry: i64 = sqlx::query_scalar(
            "SELECT (extract(epoch FROM retry_at) * 1000000)::bigint FROM axa_outbox_owed WHERE event_id = $1",
        )
        .bind(event.event_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(
            retry >= earliest,
            "{outcome} spent its backoff waiting for a lock"
        );
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_retry_waits_for_its_backoff() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        retry_backoff: Duration::from_mins(10),
        ..quick()
    })
    .await;
    let event = add(&pool, "1").await;
    let batch = take(&outbox).await;
    fail(&outbox, &pool, &batch[0], "no").await.unwrap();
    assert_eq!(state(&pool, &event).await, "rejected");
    assert_eq!(take(&outbox).await.len(), 0);
    let wait: f64 = sqlx::query_scalar(
        "SELECT EXTRACT(EPOCH FROM retry_at - now())::float8 FROM axa_outbox_attempts
         WHERE outcome = 'rejected'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!((590.0_f64..=600.0_f64).contains(&wait), "{wait}");
}

// OBX-32: a reason is a code.

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_long_reason_is_kept_as_a_code() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let event = add(&pool, "1").await;
    let batch = take(&outbox).await;
    fail(&outbox, &pool, &batch[0], &"é".repeat(5000))
        .await
        .unwrap();
    assert_eq!(
        latest(&pool, &event).await.unwrap().1.as_deref(),
        Some("reason_too_long")
    );
    let batch = take(&outbox).await;
    fail(&outbox, &pool, &batch[0], "the broker said:\nno")
        .await
        .unwrap();
    assert_eq!(
        latest(&pool, &event).await.unwrap().1.as_deref(),
        Some("reason_not_a_code")
    );
    // The table refuses one too, whoever writes it.
    for reason in ["x".repeat(201), "a\nb".to_string()] {
        let refused = sqlx::query(
            "INSERT INTO axa_outbox_attempts (event_id, outcome, relay, claim, reason)
             VALUES ($1, 'returned', gen_random_uuid(), gen_random_uuid(), $2)",
        )
        .bind(event.event_id)
        .bind(reason)
        .execute(&pool)
        .await;
        assert!(refused.is_err());
    }
}

// OBX-11: a panic.

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_publisher_that_panics_fails_that_event_and_the_loop_carries_on() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        max_attempts: 1,
        ..quick()
    })
    .await;
    let bad = add(&pool, "1").await;
    let good = add(&pool, "2").await;
    let bad_id = bad.event_id;
    let relay = Relay::start(&outbox, move |event| async move {
        assert_ne!(event.event_id, bad_id, "the publisher's own bug");
        Ok(())
    });
    drained(&outbox).await;
    relay.stop().await;
    assert_eq!(
        latest(&pool, &bad).await,
        Some(("failed".to_string(), Some("publisher_panicked".to_string())))
    );
    assert_eq!(state(&pool, &good).await, "delivered");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_synchronous_publisher_panic_fails_that_event_and_the_loop_carries_on() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        max_attempts: 1,
        ..quick()
    })
    .await;
    let bad = add(&pool, "1").await;
    let good = add(&pool, "2").await;
    let bad_id = bad.event_id;
    let relay = Relay::start(
        &outbox,
        move |event| -> std::future::Ready<Result<(), Failure>> {
            assert_ne!(event.event_id, bad_id, "sync publisher panic before future");
            std::future::ready(Ok(()))
        },
    );
    drained(&outbox).await;
    relay.stop().await;
    assert_eq!(
        latest(&pool, &bad).await,
        Some(("failed".to_string(), Some("publisher_panicked".to_string())))
    );
    assert_eq!(state(&pool, &good).await, "delivered");
}

// OBX-12: a hang.

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_publish_past_its_limit_is_charged_and_stops_the_round() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        publish_timeout: Duration::from_millis(50),
        retry_backoff: Duration::from_mins(10),
        ..quick()
    })
    .await;
    let hung = add(&pool, "1").await;
    let next = add(&pool, "2").await;
    let hung_id = hung.event_id;
    let relay = Relay::start(&outbox, move |event| async move {
        if event.event_id == hung_id {
            std::future::pending::<()>().await;
        }
        Ok(())
    });
    until("the next event never went", async || {
        state(&pool, &next).await == "delivered"
    })
    .await;
    relay.stop().await;
    assert_eq!(
        latest(&pool, &hung).await,
        Some(("rejected".to_string(), Some("timed_out".to_string())))
    );
    // The round stopped and gave the next event back uncharged, and it then went out.
    assert_eq!(
        outcomes(&pool, &next).await,
        ["claimed", "returned", "claimed", "delivered"]
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_stalled_heartbeat_does_not_block_publish_timeout() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        heartbeat_interval: Duration::from_millis(20),
        publish_timeout: Duration::from_millis(120),
        retry_backoff: Duration::from_secs(60),
        ..quick()
    })
    .await;
    let event = add(&pool, "stalled-beat").await;
    let relay_id = outbox.relay();
    // Hold an exclusive lock on the lease row from another transaction while publish runs,
    // stalling the relay's HEARTBEAT query without blocking publish_timeout.
    let mut blocker = pool.begin().await.unwrap();
    let started = Arc::new(Notify::new());
    let started_clone = started.clone();
    let relay = Relay::start(&outbox, move |_| {
        let started = started_clone.clone();
        async move {
            started.notify_one();
            std::future::pending::<()>().await;
            Ok(())
        }
    });
    started.notified().await;
    let claim_id: Option<Uuid> =
        sqlx::query_scalar("SELECT claim FROM axa_outbox_leases WHERE relay = $1 LIMIT 1")
            .bind(relay_id)
            .fetch_optional(&pool)
            .await
            .unwrap();
    if let Some(claim_id) = claim_id {
        let _ = sqlx::query("SELECT 1 FROM axa_outbox_leases WHERE claim = $1 FOR UPDATE")
            .bind(claim_id)
            .execute(&mut *blocker)
            .await;
    }
    until("timed_out was not recorded in time", async || {
        latest(&pool, &event).await == Some(("rejected".to_string(), Some("timed_out".to_string())))
    })
    .await;
    blocker.rollback().await.unwrap();
    relay.stop().await;
}

// OBX-15 and OBX-22: the tables.

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn relays_booting_together_all_connect() {
    let _table = TABLE.lock().await;
    let pool = admin().await;
    // Setup only races when the tables are really missing.
    for _ in 0_i32..5_i32 {
        sqlx::query(TABLES).execute(&pool).await.unwrap();
        let boots: Vec<_> = (0_i32..8_i32)
            .map(|_| {
                tokio::spawn(async move { Outbox::connect(&uri(), quick()).await.map(|_| ()) })
            })
            .collect();
        for boot in boots {
            boot.await.unwrap().unwrap();
        }
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn connecting_to_existing_tables_changes_no_schema() {
    let _table = TABLE.lock().await;
    let (_outbox, pool) = fresh(quick()).await;
    assert!(Outbox::connect_existing(&uri(), quick()).await.is_ok());

    sqlx::query(TABLES).execute(&pool).await.unwrap();
    assert!(Outbox::connect_existing(&uri(), quick()).await.is_err());
    let tables: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM information_schema.tables WHERE table_name LIKE 'axa_outbox_%'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(tables, 0);

    // A migration running the statements is what `connect_existing` expects.
    for statement in SETUP_STATEMENTS {
        sqlx::query(statement).execute(&pool).await.unwrap();
    }
    assert!(Outbox::connect_existing(&uri(), quick()).await.is_ok());
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn connect_makes_the_triggers() {
    let _table = TABLE.lock().await;
    let (_outbox, pool) = fresh(quick()).await;
    let triggers: Vec<(String, String)> = sqlx::query_as(
        "SELECT tgname::text, tgenabled::text FROM pg_trigger
         WHERE NOT tgisinternal AND tgrelid IN (
             'axa_outbox_events'::regclass, 'axa_outbox_attempts'::regclass,
             'axa_outbox_payloads'::regclass, 'axa_outbox_owed'::regclass,
             'axa_outbox_leases'::regclass)
         ORDER BY tgname",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let expected: Vec<(String, String)> = [
        ("axa_outbox_attempts_follow", "O"),
        ("axa_outbox_attempts_refuse", "A"),
        ("axa_outbox_attempts_refuse_truncate", "A"),
        ("axa_outbox_events_owe", "O"),
        ("axa_outbox_events_refuse", "A"),
        ("axa_outbox_events_refuse_truncate", "A"),
        ("axa_outbox_leases_guard", "A"),
        ("axa_outbox_owed_guard", "A"),
        ("axa_outbox_owed_refuse_truncate", "A"),
        ("axa_outbox_payloads_guard", "A"),
        ("axa_outbox_payloads_refuse_truncate", "A"),
    ]
    .iter()
    .map(|(name, enabled)| ((*name).to_string(), (*enabled).to_string()))
    .collect();
    assert_eq!(triggers, expected);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_missing_trigger_stops_the_relay() {
    let _table = TABLE.lock().await;
    let (_outbox, pool) = fresh(quick()).await;
    let setup = async || {
        for statement in SETUP_STATEMENTS {
            sqlx::query(statement).execute(&pool).await.unwrap();
        }
    };
    let refused = async |change: &str, named: &str| {
        sqlx::query(sqlx::AssertSqlSafe(change.to_string()))
            .execute(&pool)
            .await
            .unwrap();
        let error = Outbox::connect_existing(&uri(), quick())
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains(named), "{change}: {error}");
    };
    refused(
        "DROP TRIGGER axa_outbox_attempts_refuse ON axa_outbox_attempts",
        "axa_outbox_attempts_refuse",
    )
    .await;
    setup().await;
    assert!(Outbox::connect_existing(&uri(), quick()).await.is_ok());
    refused(
        "ALTER TABLE axa_outbox_events DISABLE TRIGGER axa_outbox_events_refuse",
        "axa_outbox_events_refuse",
    )
    .await;
    // On, but not always: `session_replication_role` could turn it off.
    refused(
        "ALTER TABLE axa_outbox_payloads ENABLE TRIGGER axa_outbox_payloads_guard",
        "axa_outbox_payloads_guard",
    )
    .await;
    setup().await;
    refused(
        "DROP TRIGGER axa_outbox_attempts_follow ON axa_outbox_attempts",
        "axa_outbox_attempts_follow",
    )
    .await;
    setup().await;
    refused(
        "DROP TRIGGER axa_outbox_owed_guard ON axa_outbox_owed",
        "axa_outbox_owed_guard",
    )
    .await;
    setup().await;
    refused(
        "ALTER TABLE axa_outbox_leases DISABLE TRIGGER axa_outbox_leases_guard",
        "axa_outbox_leases_guard",
    )
    .await;
    setup().await;
    refused("DROP INDEX axa_outbox_owed_line", "axa_outbox_owed_line").await;
    setup().await;
    // Either form of the fingerprint, with a tenant or without.
    for function in [
        "axa_outbox_fingerprint(uuid, text, text, text, jsonb, bytea)",
        "axa_outbox_fingerprint(uuid, text, text, text, text, jsonb, bytea)",
    ] {
        refused(
            &format!("DROP FUNCTION {function}"),
            "axa_outbox_fingerprint",
        )
        .await;
        setup().await;
    }
    let outbox = Outbox::connect_existing(&uri(), quick()).await.unwrap();
    let shown = format!("{outbox:?}");
    assert!(shown.starts_with("Outbox { relay: "), "{shown}");
    assert!(shown.contains("options: OutboxOptions {"), "{shown}");
    assert!(!shown.contains("pool"), "{shown}");
}

// OBX-23: the record is only ever added to.

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn the_tables_refuse_every_change() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    add(&pool, "1").await;
    let batch = take(&outbox).await;
    deliver(&outbox, &pool, &batch).await;
    let changes = [
        "UPDATE axa_outbox_events SET kind = 'changed'",
        "DELETE FROM axa_outbox_events",
        "TRUNCATE axa_outbox_events CASCADE",
        "UPDATE axa_outbox_attempts SET outcome = 'refused'",
        "DELETE FROM axa_outbox_attempts",
        "TRUNCATE axa_outbox_attempts",
        "UPDATE axa_outbox_payloads SET payload = '{}'",
        "DELETE FROM axa_outbox_payloads",
        "TRUNCATE axa_outbox_payloads",
    ];
    // Whoever sends them, and with triggers for replication turned off too.
    for role in ["origin", "replica"] {
        let mut connection = pool.acquire().await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SET session_replication_role = {role}"
        )))
        .execute(&mut *connection)
        .await
        .unwrap();
        for change in changes {
            let result = sqlx::query(change).execute(&mut *connection).await;
            let error = result.expect_err(change).to_string();
            assert!(error.contains("refused"), "{change}: {error}");
        }
        sqlx::query("RESET session_replication_role")
            .execute(&mut *connection)
            .await
            .unwrap();
    }
    assert_eq!(count(&pool, "axa_outbox_events").await, 1);
    assert_eq!(count(&pool, "axa_outbox_attempts").await, 2);
    assert_eq!(count(&pool, "axa_outbox_payloads").await, 1);
}

// OBX-39: the working state follows the record, and nothing else.

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn an_event_cannot_commit_without_its_pending_row() {
    let _table = TABLE.lock().await;
    let (_, pool) = fresh(quick()).await;
    skip_write(
        &pool,
        "CREATE TRIGGER skip_new BEFORE INSERT ON axa_outbox_owed
        FOR EACH ROW EXECUTE FUNCTION skip_test_write()",
    )
    .await;
    let event = Event::new("person", "updated", "one", json!(1_i32));
    let mut tx = pool.begin().await.unwrap();
    let result = write(&mut tx, &event).await;
    tx.rollback().await.unwrap();
    assert!(result.is_err(), "{result:?}");
    assert_eq!(count(&pool, "axa_outbox_events").await, 0);
    assert_eq!(count(&pool, "axa_outbox_payloads").await, 0);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_claim_cannot_commit_without_its_working_state() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let event = add(&pool, "one").await;
    skip_write(
        &pool,
        "CREATE TRIGGER skip_transition BEFORE UPDATE ON axa_outbox_owed
        FOR EACH ROW WHEN (NEW.state = 'claimed') EXECUTE FUNCTION skip_test_write()",
    )
    .await;
    let result = outbox.claim(decide::deliver_all, record::nothing).await;
    assert!(result.is_err(), "{result:?}");
    assert_eq!(outcomes(&pool, &event).await, Vec::<String>::new());
    assert_eq!(count(&pool, "axa_outbox_leases").await, 0);
    assert_eq!(outbox.stats().await.unwrap().pending, 1);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn an_attempt_cannot_leave_the_old_working_state_in_place() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let event = add(&pool, "transition").await;
    keep_previous(
        &pool,
        "CREATE TRIGGER keep_state BEFORE UPDATE OF state ON axa_outbox_owed
         FOR EACH ROW EXECUTE FUNCTION keep_previous()",
    )
    .await;
    let result = outbox.claim(decide::deliver_all, record::nothing).await;
    assert!(result.is_err(), "{result:?}");
    assert_eq!(outcomes(&pool, &event).await, Vec::<String>::new());
    assert_eq!(count(&pool, "axa_outbox_leases").await, 0);
    assert_eq!(outbox.stats().await.unwrap().pending, 1);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn an_unchanged_outcome_leaves_the_claim_and_charge_intact() {
    let _table = TABLE.lock().await;
    for max_attempts in [1_i32, 2_i32] {
        let (outbox, pool) = fresh(OutboxOptions {
            max_attempts,
            ..quick()
        })
        .await;
        let event = add(&pool, "one").await;
        let batch = take(&outbox).await;
        keep_previous(
            &pool,
            "CREATE TRIGGER keep_state BEFORE UPDATE OF state ON axa_outbox_owed
             FOR EACH ROW EXECUTE FUNCTION keep_previous()",
        )
        .await;
        // A rejection with or without tries left, then a return without charge.
        let mut tx = pool.begin().await.unwrap();
        let result = outbox.failed(&mut tx, &batch[0], "rejected").await;
        tx.rollback().await.unwrap();
        assert!(result.is_err(), "{result:?}");
        let mut tx = pool.begin().await.unwrap();
        let result = outbox.returned(&mut tx, &batch).await;
        tx.rollback().await.unwrap();
        assert!(result.is_err(), "{result:?}");
        assert_eq!(outcomes(&pool, &event).await, ["claimed"]);
        assert_eq!(outbox.stats().await.unwrap().claimed, 1);
        sqlx::query("DROP TRIGGER keep_state ON axa_outbox_owed")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(give_back(&outbox, &pool, &batch).await, 1);
        assert_eq!(take(&outbox).await[0].attempts, 1_i32);
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_delivery_cannot_leave_its_event_owed() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let event = add(&pool, "one").await;
    let batch = take(&outbox).await;
    skip_write(
        &pool,
        "CREATE TRIGGER skip_removal BEFORE DELETE ON axa_outbox_owed
        FOR EACH ROW EXECUTE FUNCTION skip_test_write()",
    )
    .await;
    let mut tx = pool.begin().await.unwrap();
    let result = outbox.delivered(&mut tx, &batch).await;
    tx.rollback().await.unwrap();
    assert!(result.is_err(), "{result:?}");
    assert_eq!(outcomes(&pool, &event).await, ["claimed"]);
    sqlx::query("DROP TRIGGER skip_removal ON axa_outbox_owed")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(deliver(&outbox, &pool, &batch).await, 1);
    assert_eq!(count(&pool, "axa_outbox_owed").await, 0);
    // Erasure after delivery has no working row left to remove.
    let mut tx = pool.begin().await.unwrap();
    assert!(
        erase(&mut tx, event.event_id, "ops", "cleanup")
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    assert_eq!(
        outcomes(&pool, &event).await,
        ["claimed", "delivered", "erased"]
    );
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_row_count_alone_is_an_outdated_attempt_trigger() {
    let _table = TABLE.lock().await;
    let (_, pool) = fresh(quick()).await;
    // A previous setup only checked the number of updated rows.
    sqlx::query(
        "CREATE OR REPLACE FUNCTION axa_outbox_follow() RETURNS trigger LANGUAGE plpgsql AS $$
         DECLARE changed bigint;
         BEGIN
             GET DIAGNOSTICS changed = ROW_COUNT;
             IF changed <> 1 THEN RAISE EXCEPTION 'not updated'; END IF;
             RETURN NULL;
         END $$",
    )
    .execute(&pool)
    .await
    .unwrap();
    let error = Outbox::connect_existing(&uri(), quick()).await.unwrap_err();
    assert!(
        error.to_string().contains("axa_outbox_attempts_follow"),
        "{error}"
    );
    Outbox::connect(&uri(), quick()).await.unwrap();
    Outbox::connect_existing(&uri(), quick()).await.unwrap();
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn the_relay_requires_both_working_state_checks() {
    let _table = TABLE.lock().await;
    let (_, pool) = fresh(quick()).await;
    for (function, trigger) in [
        ("axa_outbox_owe", "axa_outbox_events_owe"),
        ("axa_outbox_follow", "axa_outbox_attempts_follow"),
    ] {
        // The trigger still exists and is enabled but no longer checks the write.
        let sql = format!(
            "CREATE OR REPLACE FUNCTION {function}() RETURNS trigger
            LANGUAGE plpgsql AS $$ BEGIN RETURN NULL; END $$"
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(&pool)
            .await
            .unwrap();
        let error = Outbox::connect_existing(&uri(), quick()).await.unwrap_err();
        assert!(error.to_string().contains(trigger), "{error}");
        Outbox::connect(&uri(), quick()).await.unwrap();
        Outbox::connect_existing(&uri(), quick()).await.unwrap();
    }
}

/// A row of `axa_outbox_owed`, leaving out its holds and times.
type OwedRow = (Uuid, String, Option<Uuid>, i32, Option<String>);

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn the_owed_table_changes_only_with_the_record() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        hold_interval: Duration::from_mins(10),
        ..quick()
    })
    .await;
    let event = add(&pool, "1").await;
    let other = add(&pool, "2").await;
    let changes = [
        "DELETE FROM axa_outbox_owed WHERE event_id = $1",
        "UPDATE axa_outbox_owed SET state = 'failed' WHERE event_id = $1",
        "UPDATE axa_outbox_owed SET claim = gen_random_uuid() WHERE event_id = $1",
        "UPDATE axa_outbox_owed SET charges = 99 WHERE event_id = $1",
        "UPDATE axa_outbox_owed SET retry_at = now() + interval '1 year' WHERE event_id = $1",
        // A hold set by hand may not stop an event for good.
        "UPDATE axa_outbox_owed SET recheck_at = now() + interval '1 year' WHERE event_id = $1",
        "UPDATE axa_outbox_owed SET held_since = now() + interval '1 hour' WHERE event_id = $1",
        "INSERT INTO axa_outbox_owed (event_id, id, topic, key)
         SELECT event_id, id + 1000, topic, key || 'x' FROM axa_outbox_events
         WHERE event_id = $1",
        "TRUNCATE axa_outbox_owed",
    ];
    for role in ["origin", "replica"] {
        let mut connection = pool.acquire().await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SET session_replication_role = {role}"
        )))
        .execute(&mut *connection)
        .await
        .unwrap();
        for change in changes {
            let error = sqlx::query(change)
                .bind(event.event_id)
                .execute(&mut *connection)
                .await
                .expect_err(change)
                .to_string();
            assert!(error.contains("refused"), "{change}: {error}");
        }
        sqlx::query("RESET session_replication_role")
            .execute(&mut *connection)
            .await
            .unwrap();
    }
    assert_eq!(count(&pool, "axa_outbox_owed").await, 2);
    // What the relay does still works: a hold, and the wait after a failed decision.
    let event_id = event.event_id;
    let decide = async move |claimed: &Claimed, tx: &mut PgConnection| {
        if claimed.event_id == event_id {
            return Ok(Decision::Hold);
        }
        sqlx::query("SELECT * FROM no_such_table")
            .execute(&mut *tx)
            .await?;
        Ok(Decision::Deliver)
    };
    assert_eq!(
        outbox.claim(decide, record::nothing).await.unwrap().len(),
        0
    );
    let waits: Vec<(Uuid, bool, bool)> = sqlx::query_as(
        "SELECT event_id, held_since IS NOT NULL, recheck_at > now()
         FROM axa_outbox_owed ORDER BY id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        waits,
        [(event.event_id, true, true), (other.event_id, false, true)]
    );
    // And so does everything the record's own triggers do.
    sqlx::query("UPDATE axa_outbox_owed SET recheck_at = NULL")
        .execute(&pool)
        .await
        .unwrap();
    let batch = take(&outbox).await;
    assert_eq!(batch.len(), 2);
    deliver(&outbox, &pool, &batch).await;
    assert_eq!(count(&pool, "axa_outbox_owed").await, 0);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_changed_lease_can_only_bring_a_recovery_which_is_recorded() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let event = add(&pool, "1").await;
    let batch = take(&outbox).await;
    // A lease cannot be dated ahead, to keep a dead relay's claim alive, nor moved.
    for change in [
        "UPDATE axa_outbox_leases SET heard_at = now() + interval '1 day'",
        "UPDATE axa_outbox_leases SET claim = gen_random_uuid()",
        "UPDATE axa_outbox_leases SET relay = gen_random_uuid()",
        "INSERT INTO axa_outbox_leases (claim, relay, heard_at)
         VALUES (gen_random_uuid(), gen_random_uuid(), now() + interval '1 day')",
    ] {
        assert!(
            sqlx::query(change).execute(&pool).await.is_err(),
            "{change}"
        );
    }
    // Dating one back, or deleting it, recovers its claim, and the record says so.
    sqlx::query("DELETE FROM axa_outbox_leases")
        .execute(&pool)
        .await
        .unwrap();
    let again = take(&outbox).await;
    assert_eq!(again.len(), 1);
    assert_eq!(
        outcomes(&pool, &event).await,
        ["claimed", "lost", "claimed"]
    );
    // The first claim's late success is still kept.
    assert_eq!(deliver(&outbox, &pool, &batch).await, 1);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn rebuilding_owed_restores_it_from_the_record() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        max_attempts: 2,
        retry_backoff: Duration::ZERO,
        hold_interval: Duration::from_mins(10),
        ..quick()
    })
    .await;
    // An event in each state the record leaves owed, and some it does not.
    let mut events = HashMap::new();
    for key in [
        "held",
        "claimed",
        "rejected",
        "failed",
        "released",
        "returned",
        "delivered",
        "refused",
        "erased",
    ] {
        events.insert(key, add(&pool, key).await);
    }
    let decide = async |event: &Claimed, _: &mut PgConnection| {
        Ok(match event.key.as_str() {
            "refused" => Decision::refuse("no_consent"),
            "held" => Decision::Hold,
            _ => Decision::Deliver,
        })
    };
    let first = outbox.claim(decide, record::nothing).await.unwrap();
    let pick = |batch: &[Claimed], key: &str| batch.iter().find(|e| e.key == key).unwrap().clone();
    for key in ["rejected", "failed", "released"] {
        fail(&outbox, &pool, &pick(&first, key), "no")
            .await
            .unwrap();
    }
    give_back(&outbox, &pool, &[pick(&first, "returned")]).await;
    deliver(&outbox, &pool, &[pick(&first, "delivered")]).await;
    let mut transaction = pool.begin().await.unwrap();
    erase(
        &mut transaction,
        events["erased"].event_id,
        "dpo",
        "erasure_request",
    )
    .await
    .unwrap();
    transaction.commit().await.unwrap();
    let second = take(&outbox).await;
    for key in ["failed", "released"] {
        fail(&outbox, &pool, &pick(&second, key), "no")
            .await
            .unwrap();
    }
    give_back(
        &outbox,
        &pool,
        &[pick(&second, "rejected"), pick(&second, "returned")],
    )
    .await;
    assert!(release_as(&pool, &events["released"], "ops@example.com").await);

    let snapshot = async || -> Vec<OwedRow> {
        sqlx::query_as(
            "SELECT event_id, state, claim, charges, reason FROM axa_outbox_owed ORDER BY id",
        )
        .fetch_all(&pool)
        .await
        .unwrap()
    };
    let before = snapshot().await;
    assert_eq!(before.len(), 6, "{before:?}");

    // Someone with the schema empties what is owed, leaving no trace in the record.
    let mut transaction = pool.begin().await.unwrap();
    for statement in [
        "ALTER TABLE axa_outbox_owed DISABLE TRIGGER axa_outbox_owed_guard",
        "DELETE FROM axa_outbox_owed",
        "ALTER TABLE axa_outbox_owed ENABLE ALWAYS TRIGGER axa_outbox_owed_guard",
    ] {
        sqlx::query(statement)
            .execute(&mut *transaction)
            .await
            .unwrap();
    }
    transaction.commit().await.unwrap();
    assert_eq!(outbox.stats().await.unwrap().pending, 0, "nothing is owed");

    let mut transaction = pool.begin().await.unwrap();
    for statement in REBUILD_OWED_STATEMENTS {
        sqlx::query(statement)
            .execute(&mut *transaction)
            .await
            .unwrap();
    }
    transaction.commit().await.unwrap();
    assert_eq!(snapshot().await, before);
    assert!(Outbox::connect_existing(&uri(), quick()).await.is_ok());
    // Holds are not kept, so the held event is decided again, with the rest owed.
    let again: HashSet<Uuid> = take(&outbox).await.iter().map(|e| e.event_id).collect();
    let owed: HashSet<Uuid> = ["held", "rejected", "released", "returned"]
        .iter()
        .map(|key| events[key].event_id)
        .collect();
    assert_eq!(again, owed);
}

// OBX-24: state is read from the attempts.

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn state_is_read_from_the_attempts() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        retry_backoff: Duration::ZERO,
        ..quick()
    })
    .await;
    // The event has no state of its own.
    let columns: Vec<String> = sqlx::query_scalar(
        "SELECT column_name::text FROM information_schema.columns
         WHERE table_name = 'axa_outbox_events' ORDER BY ordinal_position",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        columns,
        [
            "id",
            "event_id",
            "topic",
            "kind",
            "key",
            "fingerprint",
            "created_at",
            "tenant"
        ]
    );
    let event = add(&pool, "1").await;
    let counts = async || {
        let stats = outbox.stats().await.unwrap();
        (stats.pending, stats.claimed, stats.failed)
    };
    assert_eq!(counts().await, (1, 0, 0));
    let batch = take(&outbox).await;
    assert_eq!(counts().await, (0, 1, 0));
    fail(&outbox, &pool, &batch[0], "no").await.unwrap();
    assert_eq!(counts().await, (1, 0, 0));
    // An attempt added by hand is what the state then is.
    let batch = take(&outbox).await;
    sqlx::query(
        "INSERT INTO axa_outbox_attempts (event_id, outcome, relay, claim)
         VALUES ($1, 'delivered', $2, $3)",
    )
    .bind(event.event_id)
    .bind(batch[0].relay)
    .bind(batch[0].claim)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(counts().await, (0, 0, 0));
    assert_eq!(take(&outbox).await.len(), 0);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn stats_count_every_outcome() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        max_attempts: 1,
        batch_size: 10,
        hold_interval: Duration::from_mins(10),
        ..quick()
    })
    .await;
    let empty = outbox.stats().await.unwrap();
    assert_eq!(
        empty.pending + empty.claimed + empty.held + empty.failed + empty.delivered,
        0
    );
    assert_eq!(
        (empty.oldest, empty.oldest_held, empty.oldest_failed),
        (None, None, None)
    );

    // An hour-old event, written as a migration would.
    let old = Uuid::new_v4();
    sqlx::query(
        "WITH e AS (
             INSERT INTO axa_outbox_events (event_id, topic, kind, key, fingerprint, created_at)
             VALUES ($1, 'person', 'updated', 'old',
                 axa_outbox_fingerprint($1, 'person', 'updated', 'old', '{}', NULL),
                 now() - interval '1 hour')
             RETURNING event_id)
         INSERT INTO axa_outbox_payloads (event_id, payload) SELECT event_id, '{}' FROM e",
    )
    .bind(old)
    .execute(&pool)
    .await
    .unwrap();
    for key in ["deliver", "refuse", "fail", "hold", "claim"] {
        add(&pool, key).await;
    }
    let decide = async |event: &Claimed, _: &mut PgConnection| {
        Ok(match event.key.as_str() {
            "refuse" => Decision::refuse("no_consent"),
            "hold" => Decision::Hold,
            _ => Decision::Deliver,
        })
    };
    let batch = outbox.claim(decide, record::nothing).await.unwrap();
    let by_key = |key: &str| batch.iter().find(|e| e.key == key).unwrap().clone();
    deliver(&outbox, &pool, &[by_key("old"), by_key("deliver")]).await;
    fail(&outbox, &pool, &by_key("fail"), "no").await.unwrap();
    add(&pool, "new").await;
    let stats = outbox.stats().await.unwrap();
    assert_eq!(
        (
            stats.pending,
            stats.claimed,
            stats.held,
            stats.failed,
            stats.delivered,
            stats.refused
        ),
        (1, 1, 1, 1, 2, 1)
    );
    assert_eq!(stats.tampered, 0);
    // The hour-old event went out, so this is the age of what is left.
    assert!(stats.oldest.unwrap() < Duration::from_mins(1));
    assert!(stats.oldest_held.is_some());
    assert!(stats.oldest_failed.is_some());
}

// OBX-25: a refusal is final.

/// A decision that refuses whatever has the key `no`.
async fn refuse_no(event: &Claimed, _: &mut PgConnection) -> Result<Decision, sqlx::Error> {
    Ok(if event.key == "no" {
        Decision::refuse("no_consent")
    } else {
        Decision::Deliver
    })
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_refusal_is_final() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let refused = add(&pool, "no").await;
    assert_eq!(outbox.claim(refuse_no, audit).await.unwrap().len(), 0);
    assert_eq!(
        latest(&pool, &refused).await,
        Some(("refused".to_string(), Some("no_consent".to_string())))
    );
    // Asked again, even with a decision that would deliver it, it is never claimed.
    assert_eq!(take(&outbox).await.len(), 0);
    go_quiet(&pool).await;
    assert_eq!(take(&outbox).await.len(), 0);
    assert_eq!(outcomes(&pool, &refused).await, ["refused"]);
    let stats = outbox.stats().await.unwrap();
    assert_eq!((stats.pending, stats.failed, stats.refused), (0, 0, 1));
    // The refusal was recorded, in the claim's transaction.
    assert_eq!(count(&pool, "axa_outbox_test_audit").await, 1);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_refusal_cannot_be_released() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let refused = add(&pool, "no").await;
    outbox.claim(refuse_no, record::nothing).await.unwrap();
    assert!(!release_as(&pool, &refused, "ops@example.com").await);
    assert_eq!(outcomes(&pool, &refused).await, ["refused"]);
    assert_eq!(take(&outbox).await.len(), 0);
    // Nor can a refusal after the claim, from a service's own loop.
    let later = add(&pool, "later").await;
    let batch = take(&outbox).await;
    let mut transaction = pool.begin().await.unwrap();
    let attempt = outbox
        .refused(&mut transaction, &batch[0], "no_consent")
        .await
        .unwrap()
        .unwrap();
    transaction.commit().await.unwrap();
    assert_eq!(attempt.outcome, Outcome::Refused);
    assert!(!release_as(&pool, &later, "ops@example.com").await);
    assert_eq!(take(&outbox).await.len(), 0);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_refusal_frees_its_key() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let refused = add(&pool, "1").await;
    let behind = add(&pool, "1").await;
    // The first is refused, and the second, behind it on the same key, goes next.
    let refused_id = refused.event_id;
    let decide_first = async move |event: &Claimed, _: &mut PgConnection| {
        Ok(if event.event_id == refused_id {
            Decision::refuse("no_consent")
        } else {
            Decision::Deliver
        })
    };
    assert_eq!(
        outbox
            .claim(decide_first, record::nothing)
            .await
            .unwrap()
            .len(),
        0
    );
    let batch = take(&outbox).await;
    assert_eq!(batch.len(), 1);
    assert_eq!(batch[0].event_id, behind.event_id);
}

// OBX-26: a hold.

/// Read the database clock after the service's work, even if its savepoint rolls back.
async fn slow_work(tx: &mut PgConnection, finished: &AtomicI64) -> Result<(), sqlx::Error> {
    let micros = sqlx::query_scalar(
        "SELECT (extract(epoch FROM clock_timestamp()) * 1000000)::bigint FROM pg_sleep(0.02)",
    )
    .fetch_one(tx)
    .await?;
    finished.store(micros, Ordering::SeqCst);
    Ok(())
}

async fn check_full_delay(pool: &PgPool, event: &Event, finished: &AtomicI64, held: bool) {
    let end = finished.load(Ordering::SeqCst);
    assert!(end > 0);
    let (since, start): (Option<i64>, i64) = sqlx::query_as(
        "SELECT (extract(epoch FROM held_since) * 1000000)::bigint,
                (extract(epoch FROM recheck_at - interval '24 hours') * 1000000)::bigint
         FROM axa_outbox_owed WHERE event_id = $1",
    )
    .bind(event.event_id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(
        start >= end,
        "the delay started before the service finished"
    );
    assert_eq!(since, held.then_some(start));
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_slow_decision_gets_the_full_hold_interval() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        batch_size: 1,
        hold_interval: Duration::from_hours(24),
        ..quick()
    })
    .await;
    let first = add(&pool, "first").await;
    let other = add(&pool, "other").await;
    let finished = AtomicI64::new(0);
    let hold = async |_: &Claimed, tx: &mut PgConnection| {
        slow_work(tx, &finished).await?;
        Ok(Decision::Hold)
    };
    assert_eq!(outbox.claim(hold, record::nothing).await.unwrap().len(), 0);
    check_full_delay(&pool, &first, &finished, true).await;
    assert_eq!(take(&outbox).await[0].event_id, other.event_id);

    // Make the hold due again. Its age still runs from the first decision.
    let original: i64 = sqlx::query_scalar(
        "UPDATE axa_outbox_owed SET recheck_at = NULL WHERE event_id = $1
         RETURNING (extract(epoch FROM held_since) * 1000000)::bigint",
    )
    .bind(first.event_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(outbox.claim(hold, record::nothing).await.unwrap().len(), 0);
    let renewed: bool = sqlx::query_scalar(
        "SELECT (extract(epoch FROM held_since) * 1000000)::bigint = $2
             AND (extract(epoch FROM recheck_at - interval '24 hours') * 1000000)::bigint >= $3
         FROM axa_outbox_owed WHERE event_id = $1",
    )
    .bind(first.event_id)
    .bind(original)
    .bind(finished.load(Ordering::SeqCst))
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(renewed);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_hold_charges_nothing() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        hold_interval: Duration::from_millis(1),
        ..quick()
    })
    .await;
    let event = add(&pool, "1").await;
    let hold = async |_: &Claimed, _: &mut PgConnection| Ok(Decision::Hold);
    for _ in 0_i32..5_i32 {
        assert_eq!(outbox.claim(hold, audit).await.unwrap().len(), 0);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // Nothing written, nothing recorded, and the stats say it is held.
    assert_eq!(outcomes(&pool, &event).await, Vec::<String>::new());
    assert_eq!(count(&pool, "axa_outbox_test_audit").await, 0);
    let stats = outbox.stats().await.unwrap();
    assert_eq!((stats.held, stats.pending), (1, 0));
    // Once it goes, it is on its first attempt, with no backoff grown.
    let batch = take(&outbox).await;
    assert_eq!(batch.len(), 1);
    assert_eq!(batch[0].attempts, 1_i32);
    assert_eq!(outbox.stats().await.unwrap().held, 0);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_hold_lasts_as_long_as_it_is_given() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let event = add(&pool, "1").await;
    // A standing hold, such as a report of death, that the service lifts.
    let standing = Arc::new(AtomicUsize::new(1));
    let asked = Arc::new(AtomicUsize::new(0));
    let (holding, asking) = (standing.clone(), asked.clone());
    let broker = Broker::default();
    let publish = taking(&broker);
    let relay = Relay::spawn(|stopped| {
        outbox.clone().run(
            async move |_: &Claimed, _: &mut PgConnection| {
                asking.fetch_add(1, Ordering::SeqCst);
                Ok(if holding.load(Ordering::SeqCst) == 1 {
                    Decision::Hold
                } else {
                    Decision::Deliver
                })
            },
            publish,
            record::nothing,
            stopped,
        )
    });
    until("not decided again", async || {
        asked.load(Ordering::SeqCst) >= 5
    })
    .await;
    assert_eq!(broker.len(), 0);
    assert_eq!(outbox.stats().await.unwrap().held, 1);
    standing.store(0, Ordering::SeqCst);
    until("not delivered once the hold was lifted", async || {
        state(&pool, &event).await == "delivered"
    })
    .await;
    relay.stop().await;
    assert_eq!(broker.event_ids(), [event.event_id]);
    assert_eq!(outcomes(&pool, &event).await, ["claimed", "delivered"]);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_hold_holds_back_only_its_key() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        hold_interval: Duration::from_mins(10),
        ..quick()
    })
    .await;
    let held = add(&pool, "1").await;
    let _behind = add(&pool, "1").await;
    let other = add(&pool, "2").await;
    let held_id = held.event_id;
    let decide = async move |event: &Claimed, _: &mut PgConnection| {
        Ok(if event.event_id == held_id {
            Decision::Hold
        } else {
            Decision::Deliver
        })
    };
    let batch = outbox.claim(decide, record::nothing).await.unwrap();
    assert_eq!(batch.len(), 1);
    assert_eq!(batch[0].event_id, other.event_id);
    deliver(&outbox, &pool, &batch).await;
    // The held event waits, and the one behind it on its key waits too.
    assert_eq!(take(&outbox).await.len(), 0);
}

// OBX-27: the decision comes before the publisher.

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_refused_event_never_reaches_the_publisher() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let refused = add(&pool, "no").await;
    let allowed = add(&pool, "yes").await;
    let broker = Broker::default();
    let publish = taking(&broker);
    let relay = Relay::spawn(|stopped| outbox.clone().run(refuse_no, publish, audit, stopped));
    drained(&outbox).await;
    relay.stop().await;
    assert_eq!(broker.event_ids(), [allowed.event_id]);
    assert_eq!(outcomes(&pool, &refused).await, ["refused"]);
    // The decision ran in the claim's transaction, and could read and write in it.
    let audited: Vec<String> =
        sqlx::query_scalar("SELECT outcome FROM axa_outbox_test_audit ORDER BY attempt")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(audited, ["refused", "delivered"]);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_failed_decision_waits_from_the_failure() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        hold_interval: Duration::from_hours(24),
        ..quick()
    })
    .await;
    let event = add(&pool, "broken").await;
    let finished = AtomicI64::new(0);
    let broken = async |_: &Claimed, tx: &mut PgConnection| {
        slow_work(tx, &finished).await?;
        Err(sqlx::Error::RowNotFound)
    };
    assert_eq!(
        outbox.claim(broken, record::nothing).await.unwrap().len(),
        0
    );
    check_full_delay(&pool, &event, &finished, false).await;
    assert_eq!(take(&outbox).await.len(), 0);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_failed_decision_leaves_the_event_as_it_was() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        hold_interval: Duration::from_mins(10),
        ..quick()
    })
    .await;
    let broken = add(&pool, "1").await;
    let fine = add(&pool, "2").await;
    let broken_id = broken.event_id;
    let decide = async move |event: &Claimed, tx: &mut PgConnection| {
        if event.event_id == broken_id {
            // A query that fails aborts the savepoint, and only that.
            sqlx::query("SELECT * FROM no_such_table")
                .execute(&mut *tx)
                .await?;
        }
        Ok(Decision::Deliver)
    };
    let batch = outbox.claim(decide, record::nothing).await.unwrap();
    assert_eq!(batch.len(), 1);
    assert_eq!(batch[0].event_id, fine.event_id);
    assert_eq!(outcomes(&pool, &broken).await, Vec::<String>::new());
    // It is not decided again at once.
    assert_eq!(take(&outbox).await.len(), 0);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_skipped_hold_rolls_back_its_decision_and_waits() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        hold_interval: Duration::from_mins(5),
        ..quick()
    })
    .await;
    let event = add(&pool, "hold").await;
    skip_write(
        &pool,
        "CREATE TRIGGER skip_hold BEFORE UPDATE ON axa_outbox_owed
        FOR EACH ROW WHEN (NEW.held_since IS NOT NULL) EXECUTE FUNCTION skip_test_write()",
    )
    .await;
    let hold = async |_: &Claimed, conn: &mut PgConnection| {
        sqlx::query("INSERT INTO axa_outbox_test_audit VALUES (1, gen_random_uuid(), 'hold')")
            .execute(conn)
            .await?;
        Ok(Decision::Hold)
    };
    assert_eq!(outbox.claim(hold, record::nothing).await.unwrap().len(), 0);
    assert_eq!(count(&pool, "axa_outbox_test_audit").await, 0);
    assert_eq!(state(&pool, &event).await, "written");
    assert_eq!(take(&outbox).await.len(), 0);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn an_unchanged_hold_rolls_back_the_decision() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        hold_interval: Duration::from_mins(5),
        ..quick()
    })
    .await;
    let event = add(&pool, "hold").await;
    keep_previous(
        &pool,
        "CREATE TRIGGER keep_hold BEFORE UPDATE OF held_since ON axa_outbox_owed
         FOR EACH ROW WHEN (NEW.held_since IS NOT NULL) EXECUTE FUNCTION keep_previous()",
    )
    .await;
    let hold = async |_: &Claimed, conn: &mut PgConnection| {
        sqlx::query("INSERT INTO axa_outbox_test_audit VALUES (1, gen_random_uuid(), 'hold')")
            .execute(conn)
            .await?;
        Ok(Decision::Hold)
    };
    assert_eq!(outbox.claim(hold, record::nothing).await.unwrap().len(), 0);
    assert_eq!(count(&pool, "axa_outbox_test_audit").await, 0);
    assert_eq!(state(&pool, &event).await, "written");
    // The service's decision rolled back, so the event is deferred, not held.
    assert_eq!(outbox.stats().await.unwrap().held, 0);
    assert_eq!(take(&outbox).await.len(), 0);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_skipped_decision_delay_fails_the_claim() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    add(&pool, "wait").await;
    skip_write(
        &pool,
        "CREATE TRIGGER skip_delay BEFORE UPDATE ON axa_outbox_owed
        FOR EACH ROW WHEN (NEW.recheck_at IS NOT NULL) EXECUTE FUNCTION skip_test_write()",
    )
    .await;
    let broken = async |_: &Claimed, _: &mut PgConnection| Err(sqlx::Error::RowNotFound);
    assert!(outbox.claim(broken, record::nothing).await.is_err());
    assert_eq!(count(&pool, "axa_outbox_attempts").await, 0);
    assert_eq!(take(&outbox).await.len(), 1);
}

// OBX-28: an outcome commits with its audit.

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn an_outcome_and_its_audit_commit_together() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        max_attempts: 2,
        ..quick()
    })
    .await;
    let delivered = add(&pool, "1").await;
    let rejected = add(&pool, "2").await;
    let rejected_id = rejected.event_id;
    let relay = Relay::spawn(|stopped| {
        outbox.clone().run(
            decide::deliver_all,
            move |event| async move {
                if event.event_id == rejected_id {
                    return Err(Failure::rejected("no"));
                }
                Ok(())
            },
            audit,
            stopped,
        )
    });
    drained(&outbox).await;
    relay.stop().await;
    // Every outcome has its audit row, naming the same attempt.
    let unaudited: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM axa_outbox_attempts a
         WHERE a.outcome NOT IN ('claimed', 'returned')
           AND NOT EXISTS (SELECT 1 FROM axa_outbox_test_audit t
                           WHERE t.attempt = a.id AND t.outcome = a.outcome)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(unaudited, 0);
    assert_eq!(count(&pool, "axa_outbox_test_audit").await, 3);
    assert_eq!(state(&pool, &delivered).await, "delivered");
    assert_eq!(state(&pool, &rejected).await, "failed");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_failed_record_rolls_back_the_outcome() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let event = add(&pool, "1").await;
    let behind = add(&pool, "2").await;
    // Stop from the first publish so a second poll cannot reclaim the
    // returned event while the test is waiting to be scheduled.
    let (stop, stopped) = watch::channel(false);
    tokio::time::timeout(
        DEADLINE,
        outbox.clone().run(
            decide::deliver_all,
            move |_| {
                stop.send(true).unwrap();
                std::future::ready(Ok(()))
            },
            // The audit row is written, and then the audit fails.
            async |attempt: &Attempt, tx: &mut PgConnection| {
                audit(attempt, tx).await?;
                Err(sqlx::Error::Protocol("the audit is down".into()))
            },
            stopped,
        ),
    )
    .await
    .expect("the relay did not stop");
    // Neither the outcome nor the audit row is there, and the event stays claimed, to
    // be recovered. The rest of the batch went back.
    assert_eq!(outcomes(&pool, &event).await, ["claimed"]);
    assert_eq!(count(&pool, "axa_outbox_test_audit").await, 0);
    assert_eq!(outbox.stats().await.unwrap().claimed, 1);
    assert_eq!(outcomes(&pool, &behind).await, ["claimed", "returned"]);
    // The same in a service's own loop: the outcome and the audit roll back together.
    go_quiet(&pool).await;
    let batch = take(&outbox).await;
    let mut transaction = pool.begin().await.unwrap();
    let written = outbox.delivered(&mut transaction, &batch).await.unwrap();
    for attempt in &written {
        audit(attempt, &mut transaction).await.unwrap();
    }
    transaction.rollback().await.unwrap();
    assert_eq!(state(&pool, &event).await, "claimed");
    assert_eq!(count(&pool, "axa_outbox_test_audit").await, 0);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_batch_is_recovered_when_both_settlement_and_return_fail() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let sent = add(&pool, "1").await;
    let waiting = add(&pool, "2").await;
    // The broker accepts the first event, but Postgres refuses both its outcome
    // and the relay's attempt to give the unpublished event back.
    sqlx::query(
        "ALTER TABLE axa_outbox_attempts ADD CONSTRAINT refuse_outcomes
         CHECK (outcome NOT IN ('delivered', 'returned'))",
    )
    .execute(&pool)
    .await
    .unwrap();
    let broker = Broker::default();
    let relay = Relay::start(&outbox, taking(&broker));
    until("never published", async || broker.len() > 0).await;
    relay.stop().await;
    assert_eq!(broker.event_ids(), [sent.event_id]);
    for event in [&sent, &waiting] {
        assert_eq!(outcomes(&pool, event).await, ["claimed"]);
    }

    sqlx::query("ALTER TABLE axa_outbox_attempts DROP CONSTRAINT refuse_outcomes")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(take(&outbox).await.len(), 0);
    go_quiet(&pool).await;
    let relay = Relay::start(&outbox, taking(&broker));
    until("batch never recovered", async || {
        state(&pool, &waiting).await == "delivered"
    })
    .await;
    relay.stop().await;
    // Delivery is at least once. Only the uncertain send can be duplicated.
    assert_eq!(
        broker.event_ids(),
        [sent.event_id, sent.event_id, waiting.event_id]
    );
    for event in [&sent, &waiting] {
        assert_eq!(
            outcomes(&pool, event).await,
            ["claimed", "lost", "claimed", "delivered"]
        );
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_skipped_outcome_is_not_an_expired_claim() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let event = add(&pool, "one").await;
    let batch = take(&outbox).await;
    skip_write(
        &pool,
        "CREATE TRIGGER skip_outcome BEFORE INSERT ON axa_outbox_attempts
        FOR EACH ROW EXECUTE FUNCTION skip_test_write()",
    )
    .await;
    let mut tx = pool.begin().await.unwrap();
    assert!(outbox.delivered(&mut tx, &batch).await.is_err());
    tx.rollback().await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    assert!(outbox.failed(&mut tx, &batch[0], "error").await.is_err());
    tx.rollback().await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    assert!(outbox.refused(&mut tx, &batch[0], "policy").await.is_err());
    tx.rollback().await.unwrap();
    assert_eq!(outcomes(&pool, &event).await, ["claimed"]);
    sqlx::query("DROP TRIGGER skip_outcome ON axa_outbox_attempts")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(deliver(&outbox, &pool, &batch).await, 1);
    assert_eq!(deliver(&outbox, &pool, &batch).await, 0);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn an_incomplete_return_reports_a_write_failure() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    add(&pool, "one").await;
    add(&pool, "two").await;
    let batch = take(&outbox).await;
    // The two claims take ids 1 and 2. Skip only the second return.
    skip_write(
        &pool,
        "CREATE TRIGGER skip_return BEFORE INSERT ON axa_outbox_attempts
        FOR EACH ROW WHEN (NEW.id = 4) EXECUTE FUNCTION skip_test_write()",
    )
    .await;
    let mut tx = pool.begin().await.unwrap();
    let result = outbox.returned(&mut tx, &batch).await;
    tx.rollback().await.unwrap();
    assert!(result.is_err(), "{result:?}");
    assert_eq!(claims(&pool).await, (2, 0));
    assert_eq!(give_back(&outbox, &pool, &batch).await, 2);
}

// OBX-30: nothing is swept, and an erasure is a recorded act.

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn nothing_is_swept() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let event = add(&pool, "1").await;
    let broker = Broker::default();
    let relay = Relay::start(&outbox, taking(&broker));
    drained(&outbox).await;
    // Many empty rounds later, the delivered event and its payload are all still there.
    for _ in 0_i32..20_i32 {
        take(&outbox).await;
    }
    relay.stop().await;
    assert_eq!(count(&pool, "axa_outbox_events").await, 1);
    assert_eq!(count(&pool, "axa_outbox_payloads").await, 1);
    assert_eq!(outcomes(&pool, &event).await, ["claimed", "delivered"]);
    // And the code has no way to: no statement here deletes from the record.
    for source in [
        include_str!("../src/lib.rs"),
        include_str!("../src/relay.rs"),
    ] {
        for table in [
            "DELETE FROM axa_outbox_events",
            "DELETE FROM axa_outbox_attempts",
            "DELETE FROM axa_outbox_payloads",
        ] {
            assert!(!source.contains(table), "{table}");
        }
    }
}

async fn payload_of(pool: &PgPool, event: &Event) -> (Option<serde_json::Value>, Option<Vec<u8>>) {
    sqlx::query_as("SELECT payload, sealed FROM axa_outbox_payloads WHERE event_id = $1")
        .bind(event.event_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn fingerprint_of(pool: &PgPool, event: &Event) -> String {
    sqlx::query_scalar("SELECT fingerprint FROM axa_outbox_events WHERE event_id = $1")
        .bind(event.event_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn an_erasure_blanks_only_the_payload_and_is_kept() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let event = add(&pool, "1").await;
    let batch = take(&outbox).await;
    deliver(&outbox, &pool, &batch).await;
    let before: (String, String, String, String) = sqlx::query_as(
        "SELECT topic, kind, key, fingerprint FROM axa_outbox_events WHERE event_id = $1",
    )
    .bind(event.event_id)
    .fetch_one(&pool)
    .await
    .unwrap();

    // An erasure rolled back with its transaction changes nothing.
    let mut transaction = pool.begin().await.unwrap();
    assert!(
        erase(
            &mut transaction,
            event.event_id,
            "dpo@example.com",
            "erasure_request"
        )
        .await
        .unwrap()
    );
    transaction.rollback().await.unwrap();
    assert!(payload_of(&pool, &event).await.0.is_some());

    let mut transaction = pool.begin().await.unwrap();
    assert!(
        erase(
            &mut transaction,
            event.event_id,
            "dpo@example.com",
            "erasure_request"
        )
        .await
        .unwrap()
    );
    transaction.commit().await.unwrap();
    assert_eq!(payload_of(&pool, &event).await, (None, None));
    let after: (String, String, String, String) = sqlx::query_as(
        "SELECT topic, kind, key, fingerprint FROM axa_outbox_events WHERE event_id = $1",
    )
    .bind(event.event_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(before, after);
    assert_eq!(
        outcomes(&pool, &event).await,
        ["claimed", "delivered", "erased"]
    );
    let (by, reason): (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT by, reason FROM axa_outbox_attempts WHERE event_id = $1 AND outcome = 'erased'",
    )
    .bind(event.event_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(by.as_deref(), Some("dpo@example.com"));
    assert_eq!(reason.as_deref(), Some("erasure_request"));
    // Once is enough, and nothing more is written.
    let mut transaction = pool.begin().await.unwrap();
    assert!(
        !erase(&mut transaction, event.event_id, "dpo@example.com", "again")
            .await
            .unwrap()
    );
    transaction.commit().await.unwrap();
    assert_eq!(outcomes(&pool, &event).await.len(), 3);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn nothing_else_can_blank_a_payload() {
    let _table = TABLE.lock().await;
    let (_outbox, pool) = fresh(quick()).await;
    let event = add(&pool, "1").await;
    let other = add(&pool, "2").await;
    let try_change = async |change: &str| {
        sqlx::query(sqlx::AssertSqlSafe(change.to_string()))
            .bind(event.event_id)
            .bind(other.event_id)
            .execute(&pool)
            .await
    };
    // No erased attempt yet.
    let blank = "UPDATE axa_outbox_payloads SET payload = NULL
                 WHERE event_id = $1 AND $2::uuid IS NOT NULL";
    assert!(try_change(blank).await.is_err());
    // An erased attempt makes blanking possible, and nothing else.
    sqlx::query(
        "INSERT INTO axa_outbox_attempts (event_id, outcome, relay, claim, reason, by)
         VALUES ($1, 'erased', gen_random_uuid(), gen_random_uuid(), 'test', 'test')",
    )
    .bind(event.event_id)
    .execute(&pool)
    .await
    .unwrap();
    for change in [
        "UPDATE axa_outbox_payloads SET payload = '{}' WHERE event_id = $1 AND $2::uuid IS NOT NULL",
        "UPDATE axa_outbox_payloads SET payload = NULL, sealed = '\\x00'
         WHERE event_id = $1 AND $2::uuid IS NOT NULL",
        "UPDATE axa_outbox_payloads SET payload = NULL, event_id = $2 WHERE event_id = $1",
        // Another event's payload has no erased attempt.
        "UPDATE axa_outbox_payloads SET payload = NULL WHERE event_id = $2 AND $1::uuid IS NOT NULL",
        "DELETE FROM axa_outbox_payloads WHERE event_id = $1 AND $2::uuid IS NOT NULL",
    ] {
        assert!(try_change(change).await.is_err(), "{change}");
    }
    assert!(payload_of(&pool, &event).await.0.is_some());
    assert!(try_change(blank).await.is_ok());
    // A payload already blank cannot be changed again, even to blank.
    assert!(try_change(blank).await.is_err());
    assert!(payload_of(&pool, &other).await.0.is_some());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_temporary_table_cannot_stand_in_for_the_attempts() {
    let _table = TABLE.lock().await;
    let (_outbox, pool) = fresh(quick()).await;
    let event = add(&pool, "1").await;
    // On one connection, as a temporary table is seen by no other.
    let mut connection = pool.acquire().await.unwrap();
    sqlx::query("CREATE TEMPORARY TABLE axa_outbox_attempts (event_id uuid, outcome text)")
        .execute(&mut *connection)
        .await
        .unwrap();
    sqlx::query("INSERT INTO pg_temp.axa_outbox_attempts VALUES ($1, 'erased')")
        .bind(event.event_id)
        .execute(&mut *connection)
        .await
        .unwrap();
    let blanked = sqlx::query("UPDATE axa_outbox_payloads SET payload = NULL WHERE event_id = $1")
        .bind(event.event_id)
        .execute(&mut *connection)
        .await;
    sqlx::query("DROP TABLE pg_temp.axa_outbox_attempts")
        .execute(&mut *connection)
        .await
        .unwrap();
    assert!(blanked.is_err());
    assert!(payload_of(&pool, &event).await.0.is_some());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn an_erased_event_is_not_published_and_is_not_tampered() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let erased = add(&pool, "1").await;
    let behind = add(&pool, "1").await;
    let fingerprint = fingerprint_of(&pool, &erased).await;
    let mut transaction = pool.begin().await.unwrap();
    erase(
        &mut transaction,
        erased.event_id,
        "dpo@example.com",
        "erasure_request",
    )
    .await
    .unwrap();
    transaction.commit().await.unwrap();
    let broker = Broker::default();
    let relay = Relay::start(&outbox, taking(&broker));
    let stats = drained(&outbox).await;
    relay.stop().await;
    // The erased event is no longer owed: it is never claimed, never checked, and
    // frees its key. Its fingerprint stays, as the record of what was there.
    assert_eq!(broker.event_ids(), [behind.event_id]);
    assert_eq!(outcomes(&pool, &erased).await, ["erased"]);
    assert_eq!((stats.failed, stats.tampered), (0, 0));
    assert_eq!(fingerprint_of(&pool, &erased).await, fingerprint);
    // A release cannot bring it back.
    assert!(!release_as(&pool, &erased, "ops@example.com").await);
}

/// `erase` in a transaction of its own, committed whether or not it was refused.
async fn try_erase(pool: &PgPool, event_id: Uuid) -> Result<bool, Option<Refused>> {
    let mut transaction = pool.begin().await.unwrap();
    let erased = erase(
        &mut transaction,
        event_id,
        "dpo@example.com",
        "erasure_request",
    )
    .await
    .map_err(|error| match error {
        sqlx::Error::Encode(source) => source.downcast_ref::<Refused>().cloned(),
        _ => None,
    });
    transaction.commit().await.unwrap();
    erased
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn an_event_being_published_is_not_erased_until_its_outcome() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let first = add(&pool, "1").await;
    let second = add(&pool, "2").await;
    // The publisher holds the first event, before its send.
    let broker = Broker::default();
    let started = Arc::new(Notify::new());
    let gate = Arc::new(Notify::new());
    let (taken, told, waited) = (broker.clone(), started.clone(), gate.clone());
    let relay = Relay::start(&outbox, move |event| {
        let (broker, told, gate) = (taken.clone(), told.clone(), waited.clone());
        async move {
            told.notify_one();
            gate.notified().await;
            broker.take(event);
            Ok(())
        }
    });
    started.notified().await;

    // Publishing has started: nothing is erased, and the caller is told to try again.
    assert_eq!(
        try_erase(&pool, first.event_id).await,
        Err(Some(Refused::InFlight))
    );
    assert!(payload_of(&pool, &first).await.0.is_some());
    assert_eq!(outcomes(&pool, &first).await, ["claimed"]);
    // The second is claimed and not yet started: it is erased, and never sent.
    assert_eq!(try_erase(&pool, second.event_id).await, Ok(true));

    gate.notify_one();
    drained(&outbox).await;
    relay.stop().await;
    assert_eq!(broker.event_ids(), [first.event_id]);
    assert_eq!(try_erase(&pool, first.event_id).await, Ok(true));
    assert_eq!(
        outcomes(&pool, &first).await,
        ["claimed", "delivered", "erased"]
    );
    assert_eq!(outcomes(&pool, &second).await, ["claimed", "erased"]);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_loop_of_its_own_marks_a_publish_that_an_erasure_waits_out() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let event = add(&pool, "1").await;

    // An attempt that may or may not have reached the broker ends the wait.
    let batch = take(&outbox).await;
    assert!(outbox.publishing(&batch[0]).await.unwrap());
    assert!(outbox.publishing(&batch[0]).await.unwrap());
    assert_eq!(
        try_erase(&pool, event.event_id).await,
        Err(Some(Refused::InFlight))
    );
    fail(&outbox, &pool, &batch[0], "timed_out").await.unwrap();

    // The mark went with that claim: the next one starts unmarked.
    let again = take(&outbox).await;
    let marked: bool = sqlx::query_scalar(
        "SELECT sending_since IS NOT NULL FROM axa_outbox_owed WHERE event_id = $1",
    )
    .bind(event.event_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!marked);
    assert!(
        !outbox.publishing(&batch[0]).await.unwrap(),
        "an ended claim"
    );

    // A relay that died mid-publish holds off an erasure until its claim is recovered.
    assert!(outbox.publishing(&again[0]).await.unwrap());
    // No hand takes the mark away or moves it.
    for change in ["NULL", "now() - interval '1 day'"] {
        let changed = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE axa_outbox_owed SET sending_since = {change} WHERE event_id = $1"
        )))
        .bind(event.event_id)
        .execute(&pool)
        .await;
        assert!(changed.is_err(), "{change}");
    }
    assert_eq!(
        try_erase(&pool, event.event_id).await,
        Err(Some(Refused::InFlight))
    );
    go_quiet(&pool).await;
    outbox.recover(record::nothing).await.unwrap();
    assert_eq!(try_erase(&pool, event.event_id).await, Ok(true));
    assert!(!outbox.publishing(&again[0]).await.unwrap(), "erased");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn the_relay_skips_an_erased_event_in_the_middle_of_its_batch() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let first = add(&pool, "first").await;
    let middle = add(&pool, "middle").await;
    let last = add(&pool, "last").await;
    let broker = Broker::default();
    let publisher = broker.clone();
    let admin = pool.clone();
    let relay = Relay::start(&outbox, move |event| {
        let pool = admin.clone();
        let broker = publisher.clone();
        async move {
            if event.event_id == first.event_id {
                assert_eq!(try_erase(&pool, middle.event_id).await, Ok(true));
            }
            broker.take(event);
            Ok(())
        }
    });
    let stats = drained(&outbox).await;
    relay.stop().await;
    assert_eq!(broker.event_ids(), [first.event_id, last.event_id]);
    assert_eq!(outcomes(&pool, &middle).await, ["claimed", "erased"]);
    assert_eq!(stats.delivered, 2);
    assert_eq!(count(&pool, "axa_outbox_leases").await, 0);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_publish_waits_for_an_erasure_and_then_does_not_start() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let event = add(&pool, "1").await;
    let mut batch = take(&outbox).await;
    let mut transaction = pool.begin().await.unwrap();
    assert!(
        erase(
            &mut transaction,
            event.event_id,
            "dpo@example.com",
            "erasure_request"
        )
        .await
        .unwrap()
    );
    let claimed = batch.remove(0);
    let relay = outbox.clone();
    let starting = tokio::spawn(async move { relay.publishing(&claimed).await.unwrap() });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!starting.is_finished(), "started before the erasure ended");
    transaction.commit().await.unwrap();
    assert!(!starting.await.unwrap());
}

// OBX-31: a changed row is never published.

/// Change a row as only someone who turned the triggers off could.
async fn tamper(pool: &PgPool, table: &str, trigger: &str, change: &str, event: &Event) {
    let mut transaction = pool.begin().await.unwrap();
    for statement in [
        format!("ALTER TABLE {table} DISABLE TRIGGER {trigger}"),
        change.to_string(),
        format!("ALTER TABLE {table} ENABLE ALWAYS TRIGGER {trigger}"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .bind(event.event_id)
            .execute(&mut *transaction)
            .await
            .unwrap();
    }
    transaction.commit().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_changed_row_is_never_published() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let changed_payload = add(&pool, "1").await;
    let changed_topic = add(&pool, "2").await;
    let blanked = add(&pool, "3").await;
    let untouched = add(&pool, "4").await;
    tamper(
        &pool,
        "axa_outbox_payloads",
        "axa_outbox_payloads_guard",
        "UPDATE axa_outbox_payloads SET payload = '{\"key\": \"other\"}' WHERE event_id = $1",
        &changed_payload,
    )
    .await;
    tamper(
        &pool,
        "axa_outbox_events",
        "axa_outbox_events_refuse",
        "UPDATE axa_outbox_events SET topic = 'place' WHERE event_id = $1",
        &changed_topic,
    )
    .await;
    tamper(
        &pool,
        "axa_outbox_payloads",
        "axa_outbox_payloads_guard",
        "UPDATE axa_outbox_payloads SET payload = NULL WHERE event_id = $1",
        &blanked,
    )
    .await;
    let broker = Broker::default();
    let publish = taking(&broker);
    let relay = Relay::spawn(|stopped| {
        outbox
            .clone()
            .run(decide::deliver_all, publish, audit, stopped)
    });
    let stats = drained(&outbox).await;
    relay.stop().await;
    assert_eq!(broker.event_ids(), [untouched.event_id]);
    for event in [&changed_payload, &changed_topic, &blanked] {
        assert_eq!(
            latest(&pool, event).await,
            Some(("failed".to_string(), Some("tampered".to_string())))
        );
    }
    assert_eq!((stats.failed, stats.tampered), (3, 3));
    // Each was recorded, with its audit.
    assert_eq!(count(&pool, "axa_outbox_test_audit").await, 4);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_changed_row_whose_record_fails_waits_and_is_not_published() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        hold_interval: Duration::from_mins(10),
        ..quick()
    })
    .await;
    let changed = add(&pool, "1").await;
    let untouched = add(&pool, "2").await;
    tamper(
        &pool,
        "axa_outbox_payloads",
        "axa_outbox_payloads_guard",
        "UPDATE axa_outbox_payloads SET payload = '{\"key\": \"other\"}' WHERE event_id = $1",
        &changed,
    )
    .await;
    // A record that fails aborts only the tampered event's savepoint.
    let record = async |attempt: &Attempt, tx: &mut PgConnection| {
        if attempt.outcome == Outcome::Failed {
            sqlx::query("SELECT * FROM no_such_table")
                .execute(&mut *tx)
                .await?;
        }
        Ok(())
    };
    let batch = outbox.claim(decide::deliver_all, record).await.unwrap();
    assert_eq!(batch.len(), 1);
    assert_eq!(batch[0].event_id, untouched.event_id);
    assert_eq!(outcomes(&pool, &changed).await, Vec::<String>::new());
    // It is not looked at again at once.
    assert_eq!(take(&outbox).await.len(), 0);
}

// OBX-33 and OBX-35: what a payload may be.

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_large_payload_fails_the_write() {
    let _table = TABLE.lock().await;
    let (_outbox, pool) = fresh(quick()).await;
    let large = Event::new(
        "person",
        "updated",
        "1",
        json!({ "photo": "x".repeat(64 * 1024) }),
    );
    let mut transaction = pool.begin().await.unwrap();
    let error = write(&mut transaction, &large).await.unwrap_err();
    assert!(matches!(&error, sqlx::Error::Encode(inner)
        if matches!(inner.downcast_ref::<Refused>(), Some(Refused::TooLarge { limit: 65536, .. }))));
    transaction.rollback().await.unwrap();
    assert_eq!(count(&pool, "axa_outbox_events").await, 0);
    // A service may raise the limit, knowing what it stores.
    let writer = Writer::new(WriteOptions {
        max_payload_bytes: 128 * 1024,
        ..WriteOptions::default()
    })
    .unwrap();
    let mut transaction = pool.begin().await.unwrap();
    writer.write(&mut transaction, &large).await.unwrap();
    transaction.commit().await.unwrap();
    assert_eq!(count(&pool, "axa_outbox_events").await, 1);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_denied_field_fails_the_write() {
    let _table = TABLE.lock().await;
    let (_outbox, pool) = fresh(quick()).await;
    let writer = Writer::new(WriteOptions {
        deny: vec!["nhs_number".to_string()],
        ..WriteOptions::default()
    })
    .unwrap();
    let event = Event::new(
        "person",
        "updated",
        "1",
        json!({ "patient": { "ids": [{ "nhs_number": "943 476 5919" }] } }),
    );
    let mut transaction = pool.begin().await.unwrap();
    let error = writer.write(&mut transaction, &event).await.unwrap_err();
    assert!(error.to_string().contains("nhs_number"), "{error}");
    assert!(!error.to_string().contains("943"), "{error}");
    transaction.rollback().await.unwrap();
    assert_eq!(count(&pool, "axa_outbox_events").await, 0);
    // With no names, as by default, nothing is denied.
    let mut transaction = pool.begin().await.unwrap();
    write(&mut transaction, &event).await.unwrap();
    transaction.commit().await.unwrap();
}

// OBX-34: payloads sealed at rest.

#[cfg(feature = "encryption")]
mod sealed {
    use axa_transactional_outbox::{Key, Keys};

    use super::*;

    fn keys(id: u8) -> Keys {
        Keys::new(Key::new(id, &[id; 32]).unwrap())
    }

    async fn sealed_add(pool: &PgPool, writer: &Writer, key: &str) -> Event {
        let event = Event::new("person", "updated", key, json!({ "name": "Ada Lovelace" }));
        let mut transaction = pool.begin().await.unwrap();
        writer.write(&mut transaction, &event).await.unwrap();
        transaction.commit().await.unwrap();
        event
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs AXA_TEST_DB_URL"]
    async fn a_sealed_payload_is_stored_encrypted_and_published_plain() {
        let _table = TABLE.lock().await;
        let (outbox, pool) = fresh(quick()).await;
        let writer = Writer::default().sealing(keys(1));
        let event = sealed_add(&pool, &writer, "1").await;
        let (payload, sealed) = payload_of(&pool, &event).await;
        assert!(payload.is_none());
        let sealed = sealed.unwrap();
        assert!(!sealed.windows(3).any(|part| part == b"Ada"));
        let outbox = outbox.opening(keys(1));
        let broker = Broker::default();
        let relay = Relay::start(&outbox, taking(&broker));
        drained(&outbox).await;
        relay.stop().await;
        let arrived = broker.0.lock().unwrap().clone();
        assert_eq!(arrived.len(), 1);
        assert_eq!(arrived[0].payload, json!({ "name": "Ada Lovelace" }));
        // An erased sealed payload is blanked like a plain one.
        let mut transaction = pool.begin().await.unwrap();
        assert!(
            erase(
                &mut transaction,
                event.event_id,
                "dpo@example.com",
                "erasure_request"
            )
            .await
            .unwrap()
        );
        transaction.commit().await.unwrap();
        assert_eq!(payload_of(&pool, &event).await, (None, None));
    }

    #[tokio::test]
    #[ignore = "needs AXA_TEST_DB_URL"]
    async fn a_relay_without_the_key_leaves_sealed_events_alone() {
        let _table = TABLE.lock().await;
        let (outbox, pool) = fresh(quick()).await;
        let writer = Writer::default().sealing(keys(1));
        let event = sealed_add(&pool, &writer, "1").await;
        // No key, or the wrong one: nothing is written, charged, or published.
        assert_eq!(take(&outbox).await.len(), 0);
        assert_eq!(take(&outbox.clone().opening(keys(2))).await.len(), 0);
        assert_eq!(outcomes(&pool, &event).await, Vec::<String>::new());
        assert_eq!(outbox.stats().await.unwrap().pending, 1);
        // Rotated: the old key still opens it.
        let rotated =
            Keys::new(Key::new(2, &[2; 32]).unwrap()).and_open_with(Key::new(1, &[1; 32]).unwrap());
        let batch = take(&outbox.opening(rotated)).await;
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].payload, json!({ "name": "Ada Lovelace" }));
    }

    #[tokio::test]
    #[ignore = "needs AXA_TEST_DB_URL"]
    async fn pages_of_unopened_events_do_not_stall_later_ones() {
        let _table = TABLE.lock().await;
        let (outbox, pool) = fresh(OutboxOptions {
            batch_size: 1,
            ..quick()
        })
        .await;
        let writer = Writer::default().sealing(keys(1));
        // One more page of one than a claim reads, each on a key of its own.
        let mut sealed = Vec::new();
        for key in 1_u8..=8 {
            sealed.push(sealed_add(&pool, &writer, &key.to_string()).await);
        }
        let readable = add(&pool, "9").await;
        assert_eq!(take(&outbox).await.len(), 0);
        let batch = take(&outbox).await;
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].event_id, readable.event_id);
        for event in &sealed {
            assert_eq!(outcomes(&pool, event).await, Vec::<String>::new());
            assert_eq!(state(&pool, event).await, "written");
        }
        // Having reached the end, it starts from the oldest again: with the key, the
        // first sealed event is next.
        let batch = take(&outbox.opening(keys(1))).await;
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].event_id, sealed[0].event_id);
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs AXA_TEST_DB_URL"]
    async fn a_relay_without_the_key_reaches_page_nine_via_run() {
        let _table = TABLE.lock().await;
        let (outbox, pool) = fresh(OutboxOptions {
            batch_size: 1,
            poll_interval: Duration::from_secs(60),
            ..quick()
        })
        .await;
        let writer = Writer::default().sealing(keys(1));
        for key in 1_u8..=8 {
            sealed_add(&pool, &writer, &key.to_string()).await;
        }
        let readable = add(&pool, "9").await;
        let broker = Broker::default();
        let relay = Relay::start(&outbox, taking(&broker));
        until(
            "page 9 event was not delivered quickly without stall backoff",
            async || state(&pool, &readable).await == "delivered",
        )
        .await;
        relay.stop().await;
        assert_eq!(broker.event_ids(), [readable.event_id]);
    }

    #[tokio::test]
    #[ignore = "needs AXA_TEST_DB_URL"]
    async fn a_sealed_payload_moved_to_another_event_is_tampered() {
        let _table = TABLE.lock().await;
        let (outbox, pool) = fresh(quick()).await;
        let writer = Writer::default().sealing(keys(1));
        let first = sealed_add(&pool, &writer, "1").await;
        let second = sealed_add(&pool, &writer, "2").await;
        // Moved, and the fingerprint made again, as someone with the schema could.
        let mut transaction = pool.begin().await.unwrap();
        for statement in [
            "ALTER TABLE axa_outbox_payloads DISABLE TRIGGER axa_outbox_payloads_guard",
            "ALTER TABLE axa_outbox_events DISABLE TRIGGER axa_outbox_events_refuse",
            "UPDATE axa_outbox_payloads SET sealed =
                 (SELECT sealed FROM axa_outbox_payloads WHERE event_id = $1)
             WHERE event_id = $2",
            "UPDATE axa_outbox_events e SET fingerprint = axa_outbox_fingerprint(
                 e.event_id, e.topic, e.kind, e.key, p.payload, p.sealed)
             FROM axa_outbox_payloads p WHERE p.event_id = e.event_id AND e.event_id = $2
               AND $1::uuid IS NOT NULL",
            "ALTER TABLE axa_outbox_payloads ENABLE ALWAYS TRIGGER axa_outbox_payloads_guard",
            "ALTER TABLE axa_outbox_events ENABLE ALWAYS TRIGGER axa_outbox_events_refuse",
        ] {
            sqlx::query(statement)
                .bind(first.event_id)
                .bind(second.event_id)
                .execute(&mut *transaction)
                .await
                .unwrap();
        }
        transaction.commit().await.unwrap();
        let outbox = outbox.opening(keys(1));
        let batch = take(&outbox).await;
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].event_id, first.event_id);
        assert_eq!(
            latest(&pool, &second).await,
            Some(("failed".to_string(), Some("tampered".to_string())))
        );
    }
}

// OBX-36: the consumer's inbox.

async fn fresh_inbox(pool: &PgPool) {
    sqlx::query("DROP TABLE IF EXISTS axa_inbox")
        .execute(pool)
        .await
        .unwrap();
    for statement in inbox::SETUP_STATEMENTS {
        sqlx::query(statement).execute(pool).await.unwrap();
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn the_inbox_says_what_was_seen() {
    let _table = TABLE.lock().await;
    let pool = admin().await;
    fresh_inbox(&pool).await;
    let event_id = Uuid::new_v4();
    let mut transaction = pool.begin().await.unwrap();
    assert!(!inbox::seen(&mut transaction, event_id).await.unwrap());
    transaction.commit().await.unwrap();
    let mut transaction = pool.begin().await.unwrap();
    assert!(inbox::seen(&mut transaction, event_id).await.unwrap());
    transaction.commit().await.unwrap();
    assert!(
        !inbox::seen(&mut pool.begin().await.unwrap(), Uuid::new_v4())
            .await
            .unwrap()
    );
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_rolled_back_note_is_not_seen() {
    let _table = TABLE.lock().await;
    let pool = admin().await;
    fresh_inbox(&pool).await;
    let event_id = Uuid::new_v4();
    let mut transaction = pool.begin().await.unwrap();
    assert!(!inbox::seen(&mut transaction, event_id).await.unwrap());
    // Handling the event failed, so it was not applied.
    transaction.rollback().await.unwrap();
    let mut transaction = pool.begin().await.unwrap();
    assert!(!inbox::seen(&mut transaction, event_id).await.unwrap());
    transaction.commit().await.unwrap();
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_skipped_inbox_note_is_not_a_duplicate() {
    let _table = TABLE.lock().await;
    let pool = admin().await;
    fresh_inbox(&pool).await;
    let id = Uuid::new_v4();
    skip_write(
        &pool,
        "CREATE TRIGGER skip_inbox BEFORE INSERT ON axa_inbox
        FOR EACH ROW EXECUTE FUNCTION skip_test_write()",
    )
    .await;
    let mut tx = pool.begin().await.unwrap();
    let noted = inbox::seen(&mut tx, id).await;
    tx.rollback().await.unwrap();
    assert!(noted.is_err(), "{noted:?}");
    assert_eq!(count(&pool, "axa_inbox").await, 0);
    sqlx::query("DROP TRIGGER skip_inbox ON axa_inbox")
        .execute(&pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    assert!(!inbox::seen(&mut tx, id).await.unwrap());
    assert!(inbox::seen(&mut tx, id).await.unwrap());
    tx.commit().await.unwrap();
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn concurrent_inbox_notes_follow_the_first_commit_or_rollback() {
    let _table = TABLE.lock().await;
    let pool = admin().await;
    fresh_inbox(&pool).await;
    for commit in [true, false] {
        let id = Uuid::new_v4();
        let mut first = pool.begin().await.unwrap();
        assert!(!inbox::seen(&mut first, id).await.unwrap());
        let mut next = pool.begin().await.unwrap();
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *next)
            .await
            .unwrap();
        let waiter = tokio::spawn(async move {
            let duplicate = inbox::seen(&mut next, id).await.unwrap();
            next.commit().await.unwrap();
            duplicate
        });
        until(
            "the second consumer never waited for the first",
            async || {
                sqlx::query_scalar::<_, bool>("SELECT cardinality(pg_blocking_pids($1)) > 0")
                    .bind(pid)
                    .fetch_one(&pool)
                    .await
                    .unwrap()
            },
        )
        .await;
        if commit {
            first.commit().await.unwrap();
        } else {
            first.rollback().await.unwrap();
        }
        assert_eq!(waiter.await.unwrap(), commit);
    }
    assert_eq!(count(&pool, "axa_inbox").await, 2);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn the_inbox_refuses_every_change() {
    let _table = TABLE.lock().await;
    let pool = admin().await;
    fresh_inbox(&pool).await;
    let mut transaction = pool.begin().await.unwrap();
    inbox::seen(&mut transaction, Uuid::new_v4()).await.unwrap();
    transaction.commit().await.unwrap();
    for change in [
        "UPDATE axa_inbox SET seen_at = now()",
        "DELETE FROM axa_inbox",
        "TRUNCATE axa_inbox",
    ] {
        let error = sqlx::query(change)
            .execute(&pool)
            .await
            .expect_err(change)
            .to_string();
        assert!(error.contains("refused"), "{change}: {error}");
    }
    assert_eq!(count(&pool, "axa_inbox").await, 1);
}

// OBX-38: moving from 0.1.0.

/// The 0.1.0 table, as its `SETUP_STATEMENTS` made it.
const OLD_TABLE: &str = "CREATE TABLE axa_outbox (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    event_id UUID NOT NULL UNIQUE,
    topic TEXT NOT NULL,
    kind TEXT NOT NULL,
    key TEXT NOT NULL,
    payload JSONB NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    attempts INTEGER NOT NULL DEFAULT 0,
    error TEXT,
    run_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    sent_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
)";

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn the_old_table_imports_with_its_states() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    sqlx::query("DROP TABLE IF EXISTS axa_outbox")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(OLD_TABLE).execute(&pool).await.unwrap();
    let mut old = HashMap::new();
    for (status, attempts) in [
        ("sent", 1_i32),
        ("failed", 10_i32),
        ("pending", 2_i32),
        ("claimed", 1_i32),
    ] {
        let event_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO axa_outbox (event_id, topic, kind, key, payload, status, attempts,
                 error, sent_at, created_at)
             VALUES ($1, 'person', 'updated', $2, '{\"id\": 7}', $2, $3, 'free text: Ada',
                 CASE WHEN $2 = 'sent' THEN now() END, now() - interval '1 day')",
        )
        .bind(event_id)
        .bind(status)
        .bind(attempts)
        .execute(&pool)
        .await
        .unwrap();
        old.insert(status, event_id);
    }
    // Safe to run twice.
    for _ in 0_i32..2_i32 {
        let mut transaction = pool.begin().await.unwrap();
        for statement in IMPORT_STATEMENTS {
            sqlx::query(statement)
                .execute(&mut *transaction)
                .await
                .unwrap();
        }
        transaction.commit().await.unwrap();
    }
    assert_eq!(count(&pool, "axa_outbox_events").await, 4);
    assert_eq!(count(&pool, "axa_outbox_attempts").await, 4);
    let imported = async |status: &str| -> (String, Option<String>) {
        sqlx::query_as("SELECT outcome, reason FROM axa_outbox_attempts WHERE event_id = $1")
            .bind(old[status])
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    assert_eq!(
        imported("sent").await,
        (
            "delivered".to_string(),
            Some("imported: sent, 1 attempts".to_string())
        )
    );
    assert_eq!(imported("failed").await.0, "failed");
    assert_eq!(
        imported("pending").await,
        (
            "imported".to_string(),
            Some("imported: pending, 2 attempts".to_string())
        )
    );
    assert_eq!(imported("claimed").await.0, "imported");
    let errors: i64 =
        sqlx::query_scalar("SELECT count(*) FROM axa_outbox_attempts WHERE reason LIKE '%Ada%'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(errors, 0, "free error text was imported");
    // The owed ones go out, the old ones are intact, and the failed one waits.
    let broker = Broker::default();
    let relay = Relay::start(&outbox, taking(&broker));
    let stats = drained(&outbox).await;
    relay.stop().await;
    let sent: HashSet<Uuid> = broker.event_ids().into_iter().collect();
    assert_eq!(sent, HashSet::from([old["pending"], old["claimed"]]));
    assert_eq!((stats.failed, stats.tampered), (1, 0));
    sqlx::query("DROP TABLE axa_outbox")
        .execute(&pool)
        .await
        .unwrap();
}

// OBX-16: the size of the record.

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn what_is_owed_is_found_without_reading_delivered_events() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    sqlx::query(
        "WITH e AS (
             INSERT INTO axa_outbox_events (event_id, topic, kind, key, fingerprint)
             SELECT gen_random_uuid(), 'person', 'updated', n::text, 'x'
             FROM generate_series(1, 20000) AS n
             RETURNING event_id)
         INSERT INTO axa_outbox_payloads (event_id, payload) SELECT event_id, '{}' FROM e",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO axa_outbox_attempts (event_id, outcome, relay, claim, at)
         SELECT event_id, 'delivered', gen_random_uuid(), gen_random_uuid(),
             now() - interval '2 days'
         FROM axa_outbox_events",
    )
    .execute(&pool)
    .await
    .unwrap();
    add(&pool, "new").await;
    assert_eq!(count(&pool, "axa_outbox_owed").await, 1);
    for table in [
        "axa_outbox_events",
        "axa_outbox_attempts",
        "axa_outbox_owed",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!("ANALYZE {table}")))
            .execute(&pool)
            .await
            .unwrap();
    }
    let plan = async |query: &str| -> String {
        let lines: Vec<String> =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("EXPLAIN {query}")))
                .fetch_all(&pool)
                .await
                .unwrap();
        lines.join("\n")
    };
    // What `stats` reads for the last hour.
    let recent = plan(
        "SELECT count(*) FROM axa_outbox_attempts a
         WHERE a.outcome = 'delivered' AND a.at > now() - interval '1 hour'",
    )
    .await;
    assert!(recent.contains("axa_outbox_attempts_recent"), "{recent}");
    // What a claim reads: the owed, and each one's event by its id.
    let owed = plan(
        "SELECT e.topic FROM axa_outbox_owed o
         JOIN axa_outbox_events e ON e.event_id = o.event_id
         WHERE o.state = 'pending'",
    )
    .await;
    assert!(!owed.contains("Seq Scan on axa_outbox_events"), "{owed}");
    assert_eq!(take(&outbox).await.len(), 1);
    // Deliveries from days ago are not counted, nor read.
    assert_eq!(outbox.stats().await.unwrap().delivered, 0);
}

// OBX-17: shutdown.

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn shutdown_while_waiting_to_mark_a_publish_returns_the_whole_batch() {
    let _table = TABLE.lock().await;
    for drop_sender in [false, true] {
        let (outbox, pool) = fresh(quick()).await;
        let first = add(&pool, "first").await;
        let next = add(&pool, "next").await;
        // Hold the same event lock as an erasure, without changing its row.
        let mut lock = pool.begin().await.unwrap();
        let blocker: i32 = sqlx::query_scalar(
            "SELECT pg_backend_pid(), pg_advisory_xact_lock(hashtextextended(($1::uuid)::text, 0))",
        )
        .bind(first.event_id)
        .fetch_one(&mut *lock)
        .await
        .unwrap();
        let broker = Broker::default();
        let Relay { stop, task } = Relay::start(&outbox, taking(&broker));
        wait_for_blocked_relay(&pool, blocker).await;
        if drop_sender {
            drop(stop);
        } else {
            stop.send(true).unwrap();
        }
        lock.rollback().await.unwrap();
        tokio::time::timeout(DEADLINE, task).await.unwrap().unwrap();
        assert_eq!(broker.len(), 0);
        for event in [&first, &next] {
            assert_eq!(outcomes(&pool, event).await, ["claimed", "returned"]);
        }
        let batch = take(&outbox).await;
        assert_eq!(batch.len(), 2);
        assert!(batch.iter().all(|event| event.attempts == 1_i32));
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_publish_in_progress_finishes_and_the_rest_go_back() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let mut events = Vec::new();
    for number in 0_i32..5_i32 {
        events.push(add(&pool, &number.to_string()).await);
    }
    let started = Arc::new(tokio::sync::Notify::new());
    let told = started.clone();
    let relay = Relay::start(&outbox, move |_| {
        let told = told.clone();
        async move {
            told.notify_one();
            tokio::time::sleep(Duration::from_millis(300)).await;
            Ok(())
        }
    });
    started.notified().await;
    relay.stop().await;
    assert_eq!(outcomes(&pool, &events[0]).await, ["claimed", "delivered"]);
    for event in &events[1..] {
        assert_eq!(outcomes(&pool, event).await, ["claimed", "returned"]);
    }
    assert_eq!(outbox.stats().await.unwrap().pending, 4);
    assert_eq!(count(&pool, "axa_outbox_leases").await, 0);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn giving_back_or_reporting_for_no_events_touches_nothing() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    sqlx::query("DROP TABLE axa_outbox_leases, axa_outbox_owed, axa_outbox_attempts")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(give_back(&outbox, &pool, &[]).await, 0);
    assert_eq!(outbox.heartbeat(&[]).await.unwrap(), 0);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_relay_whose_database_fails_keeps_trying_and_still_stops() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    // Every round now fails on a missing table, as when a database is mid-restore.
    sqlx::query("DROP TABLE axa_outbox_attempts, axa_outbox_payloads, axa_outbox_owed, axa_outbox_leases, axa_outbox_events CASCADE")
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        outbox
            .claim(decide::deliver_all, record::nothing)
            .await
            .is_err()
    );
    let broker = Broker::default();
    let relay = Relay::start(&outbox, taking(&broker));
    tokio::time::sleep(Duration::from_millis(100)).await;
    relay.stop().await;
    assert_eq!(broker.len(), 0);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_relay_stops_while_waiting_for_work() {
    let _table = TABLE.lock().await;
    let (outbox, _pool) = fresh(OutboxOptions {
        poll_interval: Duration::from_hours(1),
        ..quick()
    })
    .await;
    let broker = Broker::default();
    let relay = Relay::start(&outbox, taking(&broker));
    tokio::time::sleep(Duration::from_millis(50)).await;
    relay.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_relay_with_a_backlog_stops_when_its_sender_goes() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        poll_interval: Duration::from_hours(1),
        ..quick()
    })
    .await;
    let mut events = Vec::new();
    for number in 0_i32..5_i32 {
        events.push(add(&pool, &number.to_string()).await);
    }
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let published = Arc::new(AtomicUsize::new(0));
    let (told, held, counted) = (started.clone(), release.clone(), published.clone());
    let (stop, stopped) = watch::channel(false);
    let task = tokio::spawn(outbox.clone().run(
        decide::deliver_all,
        move |_| {
            let (told, held, counted) = (told.clone(), held.clone(), counted.clone());
            async move {
                if counted.fetch_add(1, Ordering::SeqCst) == 0 {
                    told.notify_one();
                    held.notified().await;
                }
                Ok(())
            }
        },
        record::nothing,
        stopped,
    ));
    tokio::time::timeout(DEADLINE, started.notified())
        .await
        .expect("the first publish never started");
    drop(stop);
    release.notify_one();
    tokio::time::timeout(DEADLINE, task)
        .await
        .expect("relaying on with no sender")
        .unwrap();
    assert_eq!(published.load(Ordering::SeqCst), 1);
    assert_eq!(outcomes(&pool, &events[0]).await, ["claimed", "delivered"]);
    for event in &events[1..] {
        // Given back uncharged, and never claimed again.
        assert_eq!(outcomes(&pool, event).await, ["claimed", "returned"]);
        assert_eq!(
            latest(&pool, event).await,
            Some(("returned".to_string(), None))
        );
    }
    assert_eq!(outbox.stats().await.unwrap().pending, 4);
    assert_eq!(count(&pool, "axa_outbox_leases").await, 0);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_relay_nobody_can_stop_stops() {
    let _table = TABLE.lock().await;
    let (outbox, _pool) = fresh(OutboxOptions {
        poll_interval: Duration::from_hours(1),
        ..quick()
    })
    .await;
    let broker = Broker::default();
    let (stop, stopped) = watch::channel(false);
    let task = tokio::spawn(outbox.run(
        decide::deliver_all,
        taking(&broker),
        record::nothing,
        stopped,
    ));
    drop(stop);
    tokio::time::timeout(DEADLINE, task)
        .await
        .expect("spinning with no sender")
        .unwrap();
}

// OBX-19: a service's own loop.

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_service_can_drive_the_outbox_from_its_own_loop() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        batch_size: 3,
        ..quick()
    })
    .await;
    let mut events = Vec::new();
    for number in 0_i32..4_i32 {
        events.push(add(&pool, &number.to_string()).await);
    }

    // A broker client that batches: send them all, flush once, then record all three
    // with the service's audit rows in one transaction.
    let batch = take(&outbox).await;
    assert_eq!(batch.len(), 3);
    assert_eq!(outbox.heartbeat(&batch).await.unwrap(), 1);
    let mut transaction = pool.begin().await.unwrap();
    let written = outbox.delivered(&mut transaction, &batch).await.unwrap();
    assert_eq!(written.len(), 3);
    for attempt in &written {
        audit(attempt, &mut transaction).await.unwrap();
    }
    transaction.commit().await.unwrap();
    assert_eq!(count(&pool, "axa_outbox_test_audit").await, 3);

    let batch = take(&outbox).await;
    assert_eq!(batch[0].event_id, events[3].event_id);
    assert_eq!(batch[0].payload, json!({ "key": "3" }));
    assert_eq!(batch[0].topic, "person");
    assert_eq!(batch[0].kind, "updated");
    assert_eq!(give_back(&outbox, &pool, &batch).await, 1);
    assert_eq!(outcomes(&pool, &events[3]).await, ["claimed", "returned"]);
    assert_eq!(state(&pool, &events[0]).await, "delivered");
    assert!(matches!(outbox.ping().await, Ok(())));
}

// OBX-40 and OBX-41: an event's tenant.

async fn add_for(pool: &PgPool, tenant: &str, key: &str) -> Event {
    let event = Event::new("invoice", "paid", key, json!({ "key": key })).for_tenant(tenant);
    let mut transaction = pool.begin().await.unwrap();
    write(&mut transaction, &event).await.unwrap();
    transaction.commit().await.unwrap();
    event
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_tenant_goes_with_its_event_and_keeps_a_line_of_its_own() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let acme = add_for(&pool, "acme", "7").await;
    let globex = add_for(&pool, "globex", "7").await;
    let acme_later = add_for(&pool, "acme", "7").await;
    let plain = add_to(&pool, "invoice", "7").await;

    // One key, three lines: acme's, globex's, and the one with no tenant. Each line's
    // first event goes, and acme's second waits for its first.
    let batch = take(&outbox).await;
    let taken: HashMap<Uuid, Option<String>> = batch
        .iter()
        .map(|event| (event.event_id, event.tenant.clone()))
        .collect();
    assert_eq!(taken.len(), 3, "{taken:?}");
    assert_eq!(taken[&acme.event_id].as_deref(), Some("acme"));
    assert_eq!(taken[&globex.event_id].as_deref(), Some("globex"));
    assert_eq!(taken[&plain.event_id], None);
    assert!(!taken.contains_key(&acme_later.event_id));
    assert_eq!(deliver(&outbox, &pool, &batch).await, 3);
    let next = take(&outbox).await;
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].event_id, acme_later.event_id);

    // A tenant that is not a tenant id is refused, and the transaction fails.
    for bad in ["Acme", "acme corp", "-acme", ""] {
        let event = Event::new("invoice", "paid", "7", json!({})).for_tenant(bad);
        let mut transaction = pool.begin().await.unwrap();
        let error = write(&mut transaction, &event).await.unwrap_err();
        assert!(
            matches!(&error, sqlx::Error::Encode(inner)
                if matches!(inner.downcast_ref::<Refused>(), Some(Refused::NotATenant))),
            "{bad:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_changed_tenant_is_tampered_and_an_event_with_none_keeps_its_fingerprint() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let moved = add_for(&pool, "acme", "1").await;
    let plain = add(&pool, "2").await;
    // An event with no tenant has the fingerprint it had before tenants.
    let same: bool = sqlx::query_scalar(
        "SELECT e.fingerprint = axa_outbox_fingerprint(
            e.event_id, e.topic, e.kind, e.key, p.payload, p.sealed)
         FROM axa_outbox_events e JOIN axa_outbox_payloads p USING (event_id)
         WHERE e.event_id = $1",
    )
    .bind(plain.event_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(same);
    tamper(
        &pool,
        "axa_outbox_events",
        "axa_outbox_events_refuse",
        "UPDATE axa_outbox_events SET tenant = 'globex' WHERE event_id = $1",
        &moved,
    )
    .await;
    let broker = Broker::default();
    let publish = taking(&broker);
    let relay = Relay::spawn(|stopped| {
        outbox
            .clone()
            .run(decide::deliver_all, publish, audit, stopped)
    });
    let stats = drained(&outbox).await;
    relay.stop().await;
    assert_eq!(broker.event_ids(), [plain.event_id]);
    assert_eq!(
        latest(&pool, &moved).await,
        Some(("failed".to_string(), Some("tampered".to_string())))
    );
    assert_eq!(stats.tampered, 1);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn outbox_works_in_a_named_schema() {
    let _table = TABLE.lock().await;
    let admin_pool = admin().await;
    let schema = "axa_outbox_custom_schema";
    sqlx::query("DROP SCHEMA IF EXISTS axa_outbox_custom_schema CASCADE")
        .execute(&admin_pool)
        .await
        .unwrap();
    sqlx::query("CREATE SCHEMA axa_outbox_custom_schema")
        .execute(&admin_pool)
        .await
        .unwrap();

    let sep = if uri().contains('?') { '&' } else { '?' };
    let schema_uri = format!("{}{}options=-c%20search_path%3D{}", uri(), sep, schema);
    let outbox = Outbox::connect(&schema_uri, quick()).await.unwrap();
    let schema_pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&schema_uri)
        .await
        .unwrap();
    let event = add(&schema_pool, "custom-1").await;
    let broker = Broker::default();
    let relay = Relay::start(&outbox, taking(&broker));
    drained(&outbox).await;
    relay.stop().await;
    assert_eq!(broker.event_ids(), [event.event_id]);

    let mut tx = schema_pool.begin().await.unwrap();
    assert!(
        erase(&mut tx, event.event_id, "ops:alice", "cleanup")
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    schema_pool.close().await;
    sqlx::query("DROP SCHEMA IF EXISTS axa_outbox_custom_schema CASCADE")
        .execute(&admin_pool)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn erase_under_repeatable_read_leaves_the_transaction_usable() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let event = add(&pool, "rr-erase").await;
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let started_clone = started.clone();
    let release_clone = release.clone();
    let relay = Relay::start(&outbox, move |_| {
        let started = started_clone.clone();
        let release = release_clone.clone();
        async move {
            started.notify_one();
            release.notified().await;
            Ok(())
        }
    });
    started.notified().await;

    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await
        .unwrap();
    // This snapshot already includes the committed publishing mark.
    let before: i64 = sqlx::query_scalar("SELECT count(*) FROM axa_outbox_events")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(before, 1);

    let err = erase(&mut tx, event.event_id, "ops:alice", "concurrent_erase")
        .await
        .unwrap_err();
    assert!(
        matches!(
            &err,
            sqlx::Error::Encode(inner)
                if matches!(inner.downcast_ref::<Refused>(), Some(Refused::InFlight))
        ),
        "got {err}"
    );
    // The caller can commit earlier work after a visible InFlight refusal.
    let after: i32 = sqlx::query_scalar("SELECT 1")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(after, 1_i32);
    tx.commit().await.unwrap();

    release.notify_one();
    drained(&outbox).await;
    relay.stop().await;
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_publish_after_the_erasers_snapshot_requires_a_fresh_transaction() {
    let _table = TABLE.lock().await;
    for isolation in [
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ",
        "SET TRANSACTION ISOLATION LEVEL SERIALIZABLE",
    ] {
        let (outbox, pool) = fresh(quick()).await;
        let event = add(&pool, "publish-after-snapshot").await;
        let batch = take(&outbox).await;
        let mut tx = pool.begin().await.unwrap();
        sqlx::query(isolation).execute(&mut *tx).await.unwrap();
        let unmarked: bool = sqlx::query_scalar(
            "SELECT sending_since IS NULL FROM axa_outbox_owed WHERE event_id = $1",
        )
        .bind(event.event_id)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert!(unmarked);
        assert!(outbox.publishing(&batch[0]).await.unwrap());
        let err = erase(&mut tx, event.event_id, "ops", "concurrent_erase")
            .await
            .unwrap_err();
        assert!(
            matches!(&err, sqlx::Error::Database(db) if db.code().as_deref() == Some("40001")),
            "{isolation} {err:?}"
        );
        tx.rollback().await.unwrap();
        assert_eq!(outcomes(&pool, &event).await, ["claimed"]);
        assert!(payload_of(&pool, &event).await.0.is_some());
        assert_eq!(
            try_erase(&pool, event.event_id).await,
            Err(Some(Refused::InFlight))
        );
    }
}

// OBX-43: one event that fails holds up no other.

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn an_unchanged_delay_fails_both_decision_and_recovery() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let event = add(&pool, "delay").await;
    keep_previous(
        &pool,
        "CREATE TRIGGER keep_delay BEFORE UPDATE OF recheck_at ON axa_outbox_owed
         FOR EACH ROW WHEN (NEW.recheck_at IS NOT NULL) EXECUTE FUNCTION keep_previous()",
    )
    .await;
    let broken = async |_: &Claimed, _: &mut PgConnection| Err(sqlx::Error::RowNotFound);
    assert!(outbox.claim(broken, record::nothing).await.is_err());
    assert_eq!(take(&outbox).await.len(), 1);
    go_quiet(&pool).await;
    let broken = async |_: &Attempt, _: &mut PgConnection| Err(sqlx::Error::RowNotFound);
    assert!(outbox.recover(broken).await.is_err());
    assert_eq!(outcomes(&pool, &event).await, ["claimed"]);
    assert_eq!(outbox.recover(record::nothing).await.unwrap(), 1);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_skipped_recovery_delay_fails_the_recovery() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let event = add(&pool, "wait").await;
    take(&outbox).await;
    go_quiet(&pool).await;
    skip_write(
        &pool,
        "CREATE TRIGGER skip_delay BEFORE UPDATE ON axa_outbox_owed
        FOR EACH ROW WHEN (NEW.recheck_at IS NOT NULL) EXECUTE FUNCTION skip_test_write()",
    )
    .await;
    let broken = async |_: &Attempt, _: &mut PgConnection| Err(sqlx::Error::RowNotFound);
    assert!(outbox.recover(broken).await.is_err());
    assert_eq!(outcomes(&pool, &event).await, ["claimed"]);
    assert_eq!(outbox.recover(record::nothing).await.unwrap(), 1);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_failed_recovery_waits_from_the_record_failure() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        hold_interval: Duration::from_hours(24),
        ..quick()
    })
    .await;
    let event = add(&pool, "stale").await;
    assert_eq!(take(&outbox).await.len(), 1);
    go_quiet(&pool).await;
    let finished = AtomicI64::new(0);
    let broken = async |_: &Attempt, tx: &mut PgConnection| {
        slow_work(tx, &finished).await?;
        Err(sqlx::Error::RowNotFound)
    };
    assert_eq!(outbox.recover(broken).await.unwrap(), 0);
    check_full_delay(&pool, &event, &finished, false).await;
    assert_eq!(outbox.recover(audit).await.unwrap(), 0);
    assert_eq!(outcomes(&pool, &event).await, ["claimed"]);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_recovery_that_cannot_be_recorded_holds_up_no_other_event() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let broken = add(&pool, "1").await;
    let lost = add(&pool, "2").await;
    assert_eq!(take(&outbox).await.len(), 2);
    let waiting = add(&pool, "3").await;
    go_quiet(&pool).await;
    let broken_id = broken.event_id;
    let record = async move |attempt: &Attempt, tx: &mut PgConnection| {
        audit(attempt, tx).await?;
        if attempt.event_id == broken_id {
            // As an audit table whose CHECK does not know `lost` would fail.
            sqlx::query("SELECT * FROM no_such_table")
                .execute(&mut *tx)
                .await?;
        }
        Ok(())
    };
    let batch = outbox.claim(decide::deliver_all, record).await.unwrap();
    let claimed: Vec<Uuid> = batch.iter().map(|event| event.event_id).collect();
    assert_eq!(claimed, [lost.event_id, waiting.event_id]);
    assert_eq!(outcomes(&pool, &lost).await, ["claimed", "lost", "claimed"]);
    // The one that failed is as it was, with no audit row.
    assert_eq!(outcomes(&pool, &broken).await, ["claimed"]);
    assert_eq!(count(&pool, "axa_outbox_test_audit").await, 1);
    // It is recovered once its record works.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(outbox.recover(audit).await.unwrap(), 1);
    assert_eq!(outcomes(&pool, &broken).await, ["claimed", "lost"]);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn an_unchanged_publish_mark_does_not_authorize_a_publish() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let event = add(&pool, "mark").await;
    let batch = take(&outbox).await;
    keep_previous(
        &pool,
        "CREATE TRIGGER keep_mark BEFORE UPDATE OF sending_since ON axa_outbox_owed
         FOR EACH ROW WHEN (NEW.sending_since IS NOT NULL) EXECUTE FUNCTION keep_previous()",
    )
    .await;
    let result = outbox.publishing(&batch[0]).await;
    assert!(
        matches!(result, Err(sqlx::Error::RowNotFound)),
        "{result:?}"
    );
    let mut tx = pool.begin().await.unwrap();
    assert!(
        erase(&mut tx, event.event_id, "ops", "cleanup")
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    assert!(!outbox.publishing(&batch[0]).await.unwrap());
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_skipped_publish_mark_is_a_database_failure() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    add(&pool, "one").await;
    let batch = take(&outbox).await;
    skip_write(
        &pool,
        "CREATE TRIGGER skip_mark BEFORE UPDATE ON axa_outbox_owed
        FOR EACH ROW WHEN (NEW.sending_since IS NOT NULL) EXECUTE FUNCTION skip_test_write()",
    )
    .await;
    assert!(outbox.publishing(&batch[0]).await.is_err());
    assert_eq!(give_back(&outbox, &pool, &batch).await, 1);
    assert!(!outbox.publishing(&batch[0]).await.unwrap());
    assert_eq!(take(&outbox).await[0].attempts, 1_i32);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_batch_stays_claimed_when_both_the_publish_mark_and_return_fail() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let first = add(&pool, "first").await;
    let behind = add(&pool, "behind").await;
    // Signal an attempted return even though the transaction rolls back.
    sqlx::raw_sql(
        "ALTER TABLE axa_outbox_owed ADD CONSTRAINT no_mark CHECK (sending_since IS NULL);
         CREATE SEQUENCE tried_return OWNED BY axa_outbox_attempts.id;
         CREATE OR REPLACE FUNCTION refuse_return() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
             PERFORM nextval('tried_return');
             RETURN NULL;
         END $$;
         CREATE TRIGGER refuse_return BEFORE INSERT ON axa_outbox_attempts
             FOR EACH ROW WHEN (NEW.outcome = 'returned') EXECUTE FUNCTION refuse_return()",
    )
    .execute(&pool)
    .await
    .unwrap();
    let broker = Broker::default();
    let relay = Relay::start(&outbox, taking(&broker));
    until("the relay never tried to give the batch back", async || {
        sqlx::query_scalar::<_, bool>("SELECT is_called FROM tried_return")
            .fetch_one(&pool)
            .await
            .unwrap()
    })
    .await;
    relay.stop().await;
    assert_eq!(broker.len(), 0);
    for event in [&first, &behind] {
        assert_eq!(outcomes(&pool, event).await, ["claimed"]);
    }
    assert_eq!(outbox.stats().await.unwrap().claimed, 2);
    go_quiet(&pool).await;
    assert_eq!(outbox.recover(record::nothing).await.unwrap(), 2);
    for event in [&first, &behind] {
        assert_eq!(outcomes(&pool, event).await, ["claimed", "lost"]);
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_batch_goes_back_when_a_publish_cannot_be_marked() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        retry_backoff: Duration::from_mins(10),
        ..quick()
    })
    .await;
    let refused = add(&pool, "1").await;
    let behind = add(&pool, "2").await;
    for statement in [
        "CREATE OR REPLACE FUNCTION axa_outbox_test_refuse() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
             IF NEW.sending_since IS NOT NULL
                 AND NEW.id = (SELECT min(id) FROM public.axa_outbox_owed) THEN
                 RAISE EXCEPTION 'refused by the test';
             END IF;
             RETURN NEW;
         END $$",
        "CREATE TRIGGER axa_outbox_test_refuse BEFORE UPDATE ON axa_outbox_owed
         FOR EACH ROW EXECUTE FUNCTION axa_outbox_test_refuse()",
    ] {
        sqlx::query(statement).execute(&pool).await.unwrap();
    }
    let broker = Broker::default();
    let relay = Relay::start(&outbox, taking(&broker));
    until("the event behind was never published", async || {
        state(&pool, &behind).await == "delivered"
    })
    .await;
    relay.stop().await;
    assert_eq!(broker.event_ids(), [behind.event_id]);
    // Neither was charged a try for a publish that never began.
    assert_eq!(
        outcomes(&pool, &behind).await,
        ["claimed", "returned", "claimed", "delivered"]
    );
    assert_eq!(outcomes(&pool, &refused).await, ["claimed", "returned"]);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_claim_after_slow_decisions_is_dated_from_when_it_was_made() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        heartbeat_interval: Duration::from_millis(100),
        ..quick()
    })
    .await;
    add(&pool, "1").await;
    let slow = async |_: &Claimed, connection: &mut PgConnection| {
        sqlx::query("SELECT pg_sleep(0.3)")
            .execute(connection)
            .await?;
        Ok(Decision::Deliver)
    };
    assert_eq!(outbox.claim(slow, record::nothing).await.unwrap().len(), 1);
    // The claim's transaction began at least 0.3 seconds ago.
    let fresh: bool = sqlx::query_scalar(
        "SELECT heard_at > clock_timestamp() - interval '0.25 seconds' FROM axa_outbox_leases",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(fresh, "the lease is as old as the claim's first statement");
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn the_first_visible_lease_includes_time_spent_deciding() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    add(&pool, "slow").await;
    // Observe the insert itself, before a post-commit heartbeat can hide a stale lease.
    sqlx::query(
        "ALTER TABLE axa_outbox_leases ADD CONSTRAINT fresh_lease
                 CHECK (heard_at > transaction_timestamp() + interval '100 milliseconds')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let slow = async |_: &Claimed, connection: &mut PgConnection| {
        sqlx::query("SELECT pg_sleep(0.2)")
            .execute(connection)
            .await?;
        Ok(Decision::Deliver)
    };
    assert_eq!(outbox.claim(slow, record::nothing).await.unwrap().len(), 1);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_batch_reports_in_while_recording_an_outcome() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        heartbeat_interval: Duration::from_millis(30),
        ..quick()
    })
    .await;
    let first = add(&pool, "first").await;
    let second = add(&pool, "second").await;
    let gate = Arc::new(Notify::new());
    let started = Arc::new(Notify::new());
    let (held, entered) = (gate.clone(), started.clone());
    let record = async move |attempt: &Attempt, _: &mut PgConnection| {
        if attempt.event_id == first.event_id {
            entered.notify_one();
            held.notified().await;
        }
        Ok(())
    };
    let broker = Broker::default();
    let publisher = taking(&broker);
    let worker = outbox.clone();
    let relay = Relay::spawn(move |stop| worker.run(decide::deliver_all, publisher, record, stop));
    tokio::time::timeout(DEADLINE, started.notified())
        .await
        .unwrap();
    go_quiet(&pool).await;
    tokio::time::timeout(Duration::from_secs(3), until_reported_in(&pool))
        .await
        .unwrap();
    assert_eq!(outbox.recover(record::nothing).await.unwrap(), 0);
    gate.notify_one();
    drained(&outbox).await;
    relay.stop().await;
    assert_eq!(broker.event_ids(), [first.event_id, second.event_id]);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_legacy_ordering_index_is_upgraded_once() {
    let _table = TABLE.lock().await;
    let (_, pool) = fresh(quick()).await;
    for columns in ["topic, key, id", "topic, key, tenant, id"] {
        sqlx::query("DROP INDEX axa_outbox_owed_line")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE INDEX axa_outbox_owed_line ON axa_outbox_owed ({columns}) WHERE state <> 'failed'"
        ))).execute(&pool).await.unwrap();
        Outbox::connect(&uri(), quick()).await.unwrap();
        let lookup = "SELECT indexrelid::bigint FROM pg_index WHERE indexrelid = 'axa_outbox_owed_line'::regclass
            AND indnkeyatts = 4 AND pg_get_indexdef(indexrelid, 3, true) = $$COALESCE(tenant, ''::text)$$";
        let oid: i64 = sqlx::query_scalar(lookup).fetch_one(&pool).await.unwrap();
        Outbox::connect(&uri(), quick()).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>(lookup)
                .fetch_one(&pool)
                .await
                .unwrap(),
            oid
        );
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_hold_uses_elapsed_hours_across_a_clock_change() {
    let _table = TABLE.lock().await;
    let (_, pool) = fresh(quick()).await;
    add(&pool, "hold").await;
    // Put either clock change in the next 24 hours regardless of the test date.
    // POSIX offsets count hours west of UTC.
    for (zone, hours) in [("STD0DST", 23_i32), ("STD0DST1", 25_i32), ("UTC", 24_i32)] {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query(
            "SELECT set_config('TimeZone', CASE WHEN $1 = 'UTC' THEN 'UTC' ELSE
             format('%s,%s/%s,%s/0', $1,
                 extract(doy FROM now() AT TIME ZONE 'UTC')::int - 1,
                 extract(hour FROM now() AT TIME ZONE 'UTC')::int + 2,
                 (extract(doy FROM now() AT TIME ZONE 'UTC')::int + 180) % 365)
             END, true)",
        )
        .bind(zone)
        .execute(&mut *tx)
        .await
        .unwrap();
        let actual: i32 = sqlx::query_scalar(
            "SELECT (extract(epoch FROM (now() + interval '1 day' - now())) / 3600)::int",
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(actual, hours, "{zone}");
        sqlx::query("UPDATE axa_outbox_owed SET recheck_at = now() + make_interval(secs => 86400)")
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.rollback().await.unwrap();
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn the_old_time_guards_require_a_migration() {
    let _table = TABLE.lock().await;
    let (_, pool) = fresh(quick()).await;
    for (name, version, current, old) in [
        (
            "axa_outbox_leases_guard",
            "v2",
            "clock_timestamp()",
            "now()",
        ),
        ("axa_outbox_owed_guard", "v3", "24 hours", "1 day"),
        (
            "axa_outbox_owed_guard",
            "v3",
            "NEW.held_since <= statement_timestamp()",
            "NEW.held_since <= now()",
        ),
        (
            "axa_outbox_owed_guard",
            "v3",
            "NEW.recheck_at <= statement_timestamp()",
            "NEW.recheck_at <= now()",
        ),
    ] {
        let ddl: String = sqlx::query_scalar("SELECT pg_get_functiondef(to_regprocedure($1))")
            .bind(format!("{name}_{version}()"))
            .fetch_one(&pool)
            .await
            .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(ddl.replace(current, old)))
            .execute(&pool)
            .await
            .unwrap();
        let error = Outbox::connect_existing(&uri(), quick()).await.unwrap_err();
        assert!(error.to_string().contains(name), "{error}");
        Outbox::connect(&uri(), quick()).await.unwrap();
        Outbox::connect_existing(&uri(), quick()).await.unwrap();
    }
}

/// Reproduce the old hold guard and the triggers that an older relay reinstalls.
async fn legacy_setup(pool: &PgPool, versioned: bool) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    for sql in SETUP_STATEMENTS {
        if sql.starts_with("DO $retire$") {
            continue;
        }
        let previous = sql
            .replace("_guard_v3()", "_guard_v2()")
            .replace("statement_timestamp()", "now()");
        let old = if versioned {
            previous
        } else {
            previous
                .replace("_guard_v2()", "_guard()")
                .replace("clock_timestamp()", "now()")
                .replace("24 hours", "1 day")
        };
        sqlx::query(sqlx::AssertSqlSafe(old))
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn restarting_an_old_relay_cannot_restore_the_old_time_guards() {
    let _table = TABLE.lock().await;
    for versioned in [false, true] {
        let (_, pool) = fresh(quick()).await;
        sqlx::query(
            "DROP FUNCTION axa_outbox_owed_guard(), axa_outbox_leases_guard(),
                       axa_outbox_owed_guard_v2()",
        )
        .execute(&pool)
        .await
        .unwrap();
        legacy_setup(&pool, versioned).await.unwrap();
        let event = add(&pool, "before upgrade").await;
        Outbox::connect_existing(&uri(), quick()).await.unwrap_err();

        let running = Outbox::connect(&uri(), quick()).await.unwrap();
        Outbox::connect(&uri(), quick()).await.unwrap();
        let error = legacy_setup(&pool, versioned).await.unwrap_err();
        assert_eq!(
            error.as_database_error().unwrap().code().as_deref(),
            Some("42P13")
        );
        Outbox::connect_existing(&uri(), quick()).await.unwrap();
        let batch = take(&running).await;
        assert_eq!(batch.len(), 1);
        assert_eq!(outcomes(&pool, &event).await, ["claimed"]);
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_tampered_event_whose_record_fails_waits_and_fails_once_recorded() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        hold_interval: Duration::from_millis(50),
        ..quick()
    })
    .await;
    let event = add(&pool, "tampered").await;
    tamper(
        &pool,
        "axa_outbox_payloads",
        "axa_outbox_payloads_guard",
        "UPDATE axa_outbox_payloads SET payload = '{\"key\": \"changed\"}' WHERE event_id = $1",
        &event,
    )
    .await;
    let batch = outbox
        .claim(
            decide::deliver_all,
            async |_attempt: &Attempt, _conn: &mut PgConnection| {
                Err(sqlx::Error::Protocol("audit unavailable".into()))
            },
        )
        .await
        .unwrap();
    assert_eq!(batch.len(), 0);
    assert_eq!(outcomes(&pool, &event).await, Vec::<String>::new());
    let recheck: Option<bool> = sqlx::query_scalar(
        "SELECT recheck_at IS NOT NULL FROM axa_outbox_owed WHERE event_id = $1",
    )
    .bind(event.event_id)
    .fetch_optional(&pool)
    .await
    .unwrap();
    assert_eq!(recheck, Some(true));
    tokio::time::sleep(Duration::from_millis(80)).await;
    let batch = outbox
        .claim(decide::deliver_all, record::nothing)
        .await
        .unwrap();
    assert_eq!(batch.len(), 0);
    assert_eq!(outcomes(&pool, &event).await, ["failed"]);
    assert_eq!(outbox.stats().await.unwrap().tampered, 1);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn failed_refuses_a_claimed_event_with_zero_attempts() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let event = add(&pool, "zero").await;
    let mut claimed = take(&outbox).await.pop().unwrap();
    claimed.attempts = 0_i32;
    let mut tx = pool.begin().await.unwrap();
    let error = outbox
        .failed(&mut tx, &claimed, "rejected")
        .await
        .unwrap_err();
    assert!(matches!(error, sqlx::Error::Protocol(_)), "{error:?}");
    tx.rollback().await.unwrap();
    assert_eq!(outcomes(&pool, &event).await, ["claimed"]);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_missing_lease_logs_a_heartbeat_warning_without_stopping_the_relay() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        heartbeat_interval: Duration::from_millis(30),
        ..quick()
    })
    .await;
    let event = add(&pool, "lease-gone").await;
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let (stop, stopped) = watch::channel(false);
    let relay = tokio::spawn({
        let started = started.clone();
        let release = release.clone();
        outbox.run(
            decide::deliver_all,
            move |_claimed| {
                let started = started.clone();
                let release = release.clone();
                async move {
                    started.notify_one();
                    release.notified().await;
                    Ok(())
                }
            },
            record::nothing,
            stopped,
        )
    });
    started.notified().await;
    // Remove the lease row while the publish is in flight so the next heartbeat
    // renews zero rows, logs a warning, and lets the publish finish cleanly.
    sqlx::query("DELETE FROM axa_outbox_leases")
        .execute(&pool)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(90)).await;
    release.notify_one();
    until("delivered", async || {
        outcomes(&pool, &event).await == ["claimed", "delivered"]
    })
    .await;
    stop.send(true).unwrap();
    relay.await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_late_rejection_from_a_lost_claim_does_not_overwrite_its_replacement() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        max_attempts: 2,
        ..quick()
    })
    .await;
    let event = add(&pool, "late-reject").await;
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let (stop, stopped) = watch::channel(false);
    let relay = tokio::spawn({
        let started = started.clone();
        let release = release.clone();
        outbox.run(
            decide::deliver_all,
            move |_claimed| {
                let started = started.clone();
                let release = release.clone();
                async move {
                    started.notify_one();
                    release.notified().await;
                    Err(Failure::rejected("too_late"))
                }
            },
            record::nothing,
            stopped,
        )
    });
    started.notified().await;
    // Expire the lease and let a second relay recover and hold the replacement claim.
    sqlx::query("UPDATE axa_outbox_leases SET heard_at = now() - interval '2 hours'")
        .execute(&pool)
        .await
        .unwrap();
    let replacement = Outbox::connect_existing(&uri(), quick()).await.unwrap();
    let second_batch = take(&replacement).await;
    assert_eq!(second_batch.len(), 1);
    assert_eq!(
        outcomes(&pool, &event).await,
        ["claimed", "lost", "claimed"]
    );
    // Now the original relay's publish rejects late and settles with no attempt written.
    release.notify_one();
    tokio::time::sleep(Duration::from_millis(80)).await;
    stop.send(true).unwrap();
    relay.await.unwrap();
    assert_eq!(
        outcomes(&pool, &event).await,
        ["claimed", "lost", "claimed"]
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_publish_timeout_on_the_first_event_hands_back_the_rest_of_the_batch() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        batch_size: 10,
        max_attempts: 2,
        publish_timeout: Duration::from_millis(80),
        retry_backoff: Duration::from_millis(20),
        ..quick()
    })
    .await;
    let first = add(&pool, "timeout-first").await;
    let second = add(&pool, "timeout-second").await;
    let delivered = Arc::new(Mutex::new(Vec::<Uuid>::new()));
    let (stop, stopped) = watch::channel(false);
    let relay = tokio::spawn({
        let delivered = delivered.clone();
        outbox.run(
            decide::deliver_all,
            move |claimed| {
                let delivered = delivered.clone();
                let first_id = first.event_id;
                async move {
                    if claimed.event_id == first_id && claimed.attempts == 1_i32 {
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                    delivered.lock().unwrap().push(claimed.event_id);
                    Ok(())
                }
            },
            record::nothing,
            stopped,
        )
    });
    until("both events delivered", async || {
        outcomes(&pool, &first).await.last().map(String::as_str) == Some("delivered")
            && outcomes(&pool, &second).await.last().map(String::as_str) == Some("delivered")
    })
    .await;
    stop.send(true).unwrap();
    relay.await.unwrap();
    // The second event was handed back without a charge when the first timed out,
    // so it delivered on its first actual publish attempt.
    assert_eq!(
        outcomes(&pool, &first).await,
        ["claimed", "rejected", "claimed", "delivered"]
    );
    assert_eq!(
        outcomes(&pool, &second).await,
        ["claimed", "returned", "claimed", "delivered"]
    );
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_stale_event_at_its_attempt_limit_is_recovered_as_abandoned() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(OutboxOptions {
        max_attempts: 1,
        ..quick()
    })
    .await;
    let event = add(&pool, "abandoned").await;
    let batch = take(&outbox).await;
    assert_eq!(batch.len(), 1);
    go_quiet(&pool).await;
    assert_eq!(outbox.recover(record::nothing).await.unwrap(), 0);
    assert_eq!(outcomes(&pool, &event).await, ["claimed", "abandoned"]);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_publishing_error_when_hold_back_also_fails_recovers_once_cleared() {
    let _table = TABLE.lock().await;
    let (outbox, pool) = fresh(quick()).await;
    let event = add(&pool, "blocked-owed").await;
    // Block every update to axa_outbox_owed so both `publishing` and its `hold_back` fail.
    sqlx::raw_sql(
        "CREATE OR REPLACE FUNCTION axa_test_block_owed() RETURNS trigger AS $$
         BEGIN
             RAISE EXCEPTION 'blocked owed update';
         END;
         $$ LANGUAGE plpgsql;
         CREATE TRIGGER block_owed BEFORE UPDATE ON axa_outbox_owed
         FOR EACH ROW EXECUTE FUNCTION axa_test_block_owed();",
    )
    .execute(&pool)
    .await
    .unwrap();
    let broker = Broker::default();
    let relay = Relay::start(&outbox, taking(&broker));
    tokio::time::sleep(Duration::from_millis(120)).await;
    sqlx::raw_sql("DROP TRIGGER block_owed ON axa_outbox_owed;")
        .execute(&pool)
        .await
        .unwrap();
    go_quiet(&pool).await;
    until("recovered and delivered", async || {
        outcomes(&pool, &event).await.last().map(String::as_str) == Some("delivered")
    })
    .await;
    relay.stop().await;
}
