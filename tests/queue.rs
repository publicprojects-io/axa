#![allow(
    clippy::panic,
    reason = "RCA-SCOPE-4: tests may panic, as a job with its own bug does"
)]
//! Postgres job-queue integration tests, ignored by default (`AXA_TEST_DB_URL`).
//! Run with `AXA_TEST_DB_URL=postgres://... cargo test --features queue -- --ignored`.

/// What a test returns, so a failed step ends it with an error rather than a panic.
type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use axa::{
    AppContext, Environment, Error, Result,
    config::{Config, Defaults},
    queue::{
        ActKind, JobState, NewJob, Queue, QueueOptions, RetryAfter, SETUP_STATEMENTS, Schedule,
        cancel, enqueue_all_on, enqueue_on, job, retry, warn_if_unserved,
    },
    worker::BackgroundWorker,
};
use serde::Deserialize;
use serde::Serialize;
use sqlx::{Row, postgres::PgPoolOptions};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::watch;
use uuid::Uuid;

static COUNT: AtomicUsize = AtomicUsize::new(0);

/// Held for a whole test: these tests share one table, and each one
/// starts by emptying or dropping it.
static TABLE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Serialize, Deserialize)]
struct Args {
    fail: bool,
}

struct CountWorker;

#[async_trait]
impl BackgroundWorker<Args> for CountWorker {
    fn build(_ctx: &AppContext) -> Self {
        Self
    }

    async fn perform(&self, args: Args) -> Result<()> {
        if args.fail {
            return Err(Error::Worker("told to fail".to_string()));
        }
        COUNT.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

struct PanicWorker;

#[async_trait]
impl BackgroundWorker<()> for PanicWorker {
    fn build(_ctx: &AppContext) -> Self {
        Self
    }

    async fn perform(&self, (): ()) -> Result<()> {
        panic!("the job's own bug");
    }
}

/// Works for as long as its argument says.
struct SlowWorker;

static SLOW_STARTED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[async_trait]
impl BackgroundWorker<u64> for SlowWorker {
    fn build(_ctx: &AppContext) -> Self {
        Self
    }

    async fn perform(&self, millis: u64) -> Result<()> {
        SLOW_STARTED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(millis)).await;
        Ok(())
    }
}

/// Always fails, and may be tried three times.
struct RetryingWorker;

#[async_trait]
impl BackgroundWorker<()> for RetryingWorker {
    fn build(_ctx: &AppContext) -> Self {
        Self
    }

    fn max_attempts() -> Option<i32> {
        Some(3)
    }

    async fn perform(&self, (): ()) -> Result<()> {
        Err(Error::Worker("always".to_string()))
    }
}

/// Records the tenant of each job it runs.
struct TenantWorker;

static TENANTS: std::sync::Mutex<Vec<Option<String>>> = std::sync::Mutex::new(Vec::new());

#[async_trait]
impl BackgroundWorker<()> for TenantWorker {
    fn build(_ctx: &AppContext) -> Self {
        Self
    }

    async fn perform(&self, (): ()) -> Result<()> {
        Err(Error::Worker("needs a tenant".to_string()))
    }

    async fn perform_for(&self, tenant: Option<String>, (): ()) -> Result<()> {
        if let Ok(mut tenants) = TENANTS.lock() {
            tenants.push(tenant);
        }
        Ok(())
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_worker_gets_its_jobs_tenant_and_one_that_takes_none_refuses_it() -> TestResult {
    let _table = TABLE.lock().await;
    let mut queue = queue().await?;
    queue.register(TenantWorker);
    TENANTS.lock().map_err(|e| e.to_string())?.clear();
    let acme = queue
        .enqueue_job(&job::<TenantWorker, _>(&())?.tenant("acme"))
        .await?;
    let args = Args { fail: false };
    let refused = queue
        .enqueue_job(&job::<CountWorker, _>(&args)?.tenant("acme"))
        .await?;
    let Err(bad) = queue
        .enqueue_job(&job::<TenantWorker, _>(&())?.tenant("Acme"))
        .await
    else {
        return Err("an invalid tenant was accepted".into());
    };
    assert!(matches!(bad, Error::BadRequest(_)), "{bad}");
    while queue.run_one().await? {}
    assert_eq!(
        *TENANTS.lock().map_err(|e| e.to_string())?,
        vec![Some("acme".to_string())]
    );
    assert_eq!(status_of(&queue, &acme).await?.0, "completed");
    let (status, error) = status_of(&queue, &refused).await?;
    assert_eq!(status, "failed");
    assert!(error.is_some_and(|e| e.contains("perform_for")));
    let info = queue.job(&acme).await?.ok_or("missing")?;
    assert_eq!(info.tenant.as_deref(), Some("acme"));
    Ok(())
}

async fn attempts_of(queue: &Queue, id: &str) -> Result<i32, Box<dyn std::error::Error>> {
    let row = sqlx::query("SELECT attempts FROM axa_queue WHERE id = $1")
        .bind(Uuid::parse_str(id)?)
        .fetch_one(queue.pool())
        .await?;
    Ok(row.get("attempts"))
}

/// Asks to be tried again in two minutes.
struct BusyWorker;

#[async_trait]
impl BackgroundWorker<()> for BusyWorker {
    fn build(_ctx: &AppContext) -> Self {
        Self
    }

    async fn perform(&self, (): ()) -> Result<()> {
        Err(Error::RetryAfter(RetryAfter::new(
            Duration::from_mins(2),
            "the receiver is busy",
        )?))
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_worker_that_asks_for_a_delay_is_tried_again_after_it() -> TestResult {
    let _table = TABLE.lock().await;
    let mut queue = queue().await?;
    queue.register(BusyWorker);
    let job = NewJob::new("BusyWorker", serde_json::json!(null)).max_attempts(Some(3_i32));
    let id = queue.enqueue_job(&job).await?;
    assert!(queue.run_one().await?);
    let info = queue.job(&id).await?.ok_or("missing")?;
    assert_eq!(info.state, JobState::Queued);
    assert_eq!(info.error.as_deref(), Some("the receiver is busy"));
    let wait = info.run_at.duration_since(info.updated_at).as_millis();
    assert!((119_000..=121_000).contains(&wait), "{wait}");
    Ok(())
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_job_that_panics_fails_and_its_loop_carries_on() -> TestResult {
    let _table = TABLE.lock().await;
    let mut queue = queue().await?;
    queue.register(PanicWorker);
    let queue = Arc::new(queue);
    let panics = queue
        .enqueue("PanicWorker", serde_json::json!(null))
        .await?;
    let args = serde_json::json!({ "fail": false });
    let after = queue.enqueue("CountWorker", args).await?;
    let (stop, stopped) = watch::channel(false);
    let running = tokio::spawn(queue.clone().run(stopped));
    for _ in 0_i32..100_i32 {
        if status_of(&queue, &after).await?.0 == "completed" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    stop.send(true)?;
    running.await?;
    let (status, error) = status_of(&queue, &panics).await?;
    assert_eq!(status, "failed");
    assert_eq!(error.as_deref(), Some("worker error: the job panicked"));
    assert_eq!(status_of(&queue, &after).await?.0, "completed");
    Ok(())
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_long_job_that_reports_in_is_not_taken_for_lost() -> TestResult {
    let _table = TABLE.lock().await;
    let mut queue = queue_with(QueueOptions {
        heartbeat_interval: Duration::from_millis(30),
        max_attempts: 2,
        ..QueueOptions::default()
    })
    .await?;
    queue.register(SlowWorker);
    let queue = Arc::new(queue);
    let id = queue
        .enqueue("SlowWorker", serde_json::json!(600_i32))
        .await?;
    let worker = {
        let queue = queue.clone();
        tokio::spawn(async move { queue.run_one().await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    // As if it had been running for hours, and silent until now. The next
    // heartbeat brings `updated_at` back, and `started_at` stays old.
    let hours_ago = "UPDATE axa_queue SET started_at = now() - interval '2 hours',
         updated_at = now() - interval '2 hours'";
    sqlx::query(hours_ago).execute(queue.pool()).await?;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(queue.requeue_stale().await?, 0);
    assert_eq!(status_of(&queue, &id).await?.0, "running");
    assert!(worker.await??);
    assert_eq!(status_of(&queue, &id).await?.0, "completed");
    Ok(())
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_job_given_up_on_cannot_overwrite_its_replacement() -> TestResult {
    let _table = TABLE.lock().await;
    let mut queue = queue().await?;
    queue.register(SlowWorker);
    let queue = Arc::new(queue);
    let id = queue
        .enqueue("SlowWorker", serde_json::json!(200_i32))
        .await?;
    let worker = {
        let queue = queue.clone();
        tokio::spawn(async move { queue.run_one().await })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    // Given up on and claimed again by another worker.
    sqlx::query("UPDATE axa_queue SET attempts = attempts + 1")
        .execute(queue.pool())
        .await?;
    assert!(worker.await??);
    // It cannot write its result, and stops for a person to look.
    assert_eq!(status_of(&queue, &id).await?.0, "needs_review");
    Ok(())
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_persons_act_through_axa_is_kept_with_who_and_why() -> TestResult {
    let _table = TABLE.lock().await;
    let queue = queue().await?;
    let queued = queue
        .enqueue("OtherWorker", serde_json::json!({ "fail": false }))
        .await?;
    let failed = queue
        .enqueue("CountWorker", serde_json::json!({ "fail": true }))
        .await?;
    assert!(queue.run_one().await?);
    assert_eq!(status_of(&queue, &failed).await?.0, "failed");

    let mut transaction = queue.pool().begin().await?;
    let refused = cancel(&mut transaction, &queued, "ops:alice", "two\nlines").await;
    assert!(matches!(refused, Err(Error::BadRequest(_))), "{refused:?}");
    assert!(cancel(&mut transaction, &queued, "ops:alice", "duplicate").await?);
    assert!(retry(&mut transaction, &failed, "ops:alice", "fixed_upstream").await?);
    assert!(!cancel(&mut transaction, "not-an-id", "ops:alice", "duplicate").await?);
    transaction.commit().await?;

    assert_eq!(status_of(&queue, &queued).await?.0, "cancelled");
    assert_eq!(status_of(&queue, &failed).await?.0, "queued");
    let cancelled = queue.acts(&queued).await?;
    assert_eq!(cancelled.len(), 1);
    assert_eq!(cancelled[0].kind, ActKind::Cancelled);
    let retried = queue.acts(&failed).await?;
    assert_eq!(retried.len(), 1);
    assert_eq!(
        (
            retried[0].kind,
            retried[0].by.as_str(),
            retried[0].reason.as_str()
        ),
        (ActKind::Retried, "ops:alice", "fixed_upstream")
    );
    assert!(queue.acts("not-an-id").await?.is_empty());
    Ok(())
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_skipped_queue_change_reaches_the_caller_as_a_worker_error() -> TestResult {
    let _table = TABLE.lock().await;
    let queue = queue().await?;
    let id = queue
        .enqueue("OtherWorker", serde_json::Value::Null)
        .await?;
    let mut tx = queue.pool().begin().await?;
    sqlx::query(
        "CREATE FUNCTION pg_temp.skip_operator_change() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN RETURN NULL; END $$",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "CREATE TRIGGER skip_operator_change BEFORE UPDATE ON axa_queue
         FOR EACH ROW EXECUTE FUNCTION pg_temp.skip_operator_change()",
    )
    .execute(&mut *tx)
    .await?;
    let result = cancel(&mut tx, &id, "ops", "duplicate").await;
    assert!(matches!(result, Err(Error::Worker(_))), "{result:?}");
    sqlx::query("DROP TRIGGER skip_operator_change ON axa_queue")
        .execute(&mut *tx)
        .await?;
    // The same caller can retry on its open transaction once the cause is gone.
    assert!(cancel(&mut tx, &id, "ops", "duplicate").await?);
    tx.commit().await?;
    assert_eq!(queue.acts(&id).await?.len(), 1);
    assert_eq!(status_of(&queue, &id).await?.0, "cancelled");
    Ok(())
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_worker_alone_stops_when_told() -> TestResult {
    let _table = TABLE.lock().await;
    let queue = Arc::new(queue().await?);
    axa::server::run_until(None, Some(queue), &local_server(), async {}).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn the_job_loops_stop_when_the_server_cannot_start() -> TestResult {
    let _table = TABLE.lock().await;
    let queue = Arc::new(queue().await?);
    let config = axa::config::Server {
        port: 1,
        binding: "256.0.0.1".to_string(),
        ..local_server()
    };
    let router = Some(axum::Router::new());
    let run = axa::server::run_until(router, Some(queue), &config, std::future::pending());
    let outcome = tokio::time::timeout(Duration::from_secs(10), run).await;
    assert!(outcome.map_err(|_| "the job loops kept running")?.is_err());
    Ok(())
}

fn local_server() -> axa::config::Server {
    axa::config::Server {
        port: 0,
        binding: "127.0.0.1".to_string(),
        host: String::new(),
        shutdown_timeout_seconds: 0,
        shutdown_drain_seconds: 0,
        header_read_timeout_seconds: 0,
        keep_alive_timeout_seconds: 0,
        send_stall_timeout_seconds: 0,
        max_connections: 1,
        internal_port: None,
        proxy_protocol_from: Vec::new(),
    }
}

/// Never finishes.
struct HangWorker;

#[async_trait]
impl BackgroundWorker<()> for HangWorker {
    fn build(_ctx: &AppContext) -> Self {
        Self
    }

    async fn perform(&self, (): ()) -> Result<()> {
        HUNG.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _running = Hung;
        std::future::pending().await
    }
}

/// How many `HangWorker` jobs are running now.
static HUNG: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

struct Hung;

impl Drop for Hung {
    fn drop(&mut self) {
        HUNG.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_hung_job_cannot_hold_shutdown_past_its_limit() -> TestResult {
    check_hung_job_shutdown(None, 0).await
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_hung_job_stops_while_http_is_still_draining() -> TestResult {
    check_hung_job_shutdown(Some(axum::Router::new()), 3).await
}

async fn check_hung_job_shutdown(router: Option<axum::Router>, drain: u64) -> TestResult {
    let _table = TABLE.lock().await;
    let mut queue = queue().await?;
    queue.register(HangWorker);
    let queue = Arc::new(queue);
    let id = queue.enqueue("HangWorker", serde_json::json!(null)).await?;
    let config = axa::config::Server {
        shutdown_timeout_seconds: 1,
        shutdown_drain_seconds: drain,
        ..local_server()
    };
    // Start the shutdown clock only once the worker is inside perform.
    let (signal, signalled) = tokio::sync::oneshot::channel();
    let stop = async move {
        while HUNG.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let _ = signal.send(());
    };
    let run = axa::server::run_until(router, Some(queue.clone()), &config, stop);
    tokio::pin!(run);
    tokio::select! {
        result = &mut run => return Err(format!("ended before shutdown: {result:?}").into()),
        started = tokio::time::timeout(Duration::from_secs(10), signalled) => started??,
    }
    if drain > 0 {
        tokio::select! {
            result = &mut run => return Err(format!("HTTP ended before the drain: {result:?}").into()),
            () = tokio::time::sleep(Duration::from_secs(2)) => {}
        }
        assert_eq!(
            HUNG.load(Ordering::SeqCst),
            0,
            "job exceeded its limit during HTTP drain"
        );
    }
    tokio::time::timeout(Duration::from_secs(5), run).await??;
    assert_eq!(status_of(&queue, &id).await?.0, "running");
    assert_eq!(
        HUNG.load(Ordering::SeqCst),
        0,
        "job left running after shutdown"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn zero_job_timeout_allows_completion_after_http_drains() -> TestResult {
    let _table = TABLE.lock().await;
    let mut queue = queue().await?;
    queue.register(SlowWorker);
    let queue = Arc::new(queue);
    let before = SLOW_STARTED.load(Ordering::SeqCst);
    let id = queue
        .enqueue("SlowWorker", serde_json::json!(1800_i32))
        .await?;
    let config = axa::config::Server {
        shutdown_drain_seconds: 1,
        ..local_server()
    };
    // Trigger shutdown only after SlowWorker::perform has entered, so the worker
    // cannot observe shutdown between claiming the row and starting the handler
    // and return the job to `queued`.
    let stop = async move {
        while SLOW_STARTED.load(Ordering::SeqCst) == before {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let run = axa::server::run_until(
        Some(axum::Router::new()),
        Some(queue.clone()),
        &config,
        stop,
    );
    tokio::time::timeout(Duration::from_secs(10), run).await??;
    assert_eq!(status_of(&queue, &id).await?.0, "completed");
    Ok(())
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn jobs_held_back_for_migrations_are_never_claimed_and_shutdown_still_ends() -> TestResult {
    let _table = TABLE.lock().await;
    let mut queue = queue_with(QueueOptions {
        poll_interval: Duration::from_millis(20),
        ..QueueOptions::default()
    })
    .await?;
    queue.register(HangWorker);
    let queue = Arc::new(queue);
    let id = queue.enqueue("HangWorker", serde_json::json!(null)).await?;
    let stop = tokio::time::sleep(Duration::from_millis(300));
    let config = local_server();
    // Migrations that never finish: the job loops must not start.
    let run = axa::server::run_after(
        None,
        Some(queue.clone()),
        &config,
        stop,
        std::future::pending(),
    );
    let ended = tokio::time::timeout(Duration::from_secs(5), run).await;
    ended.map_err(|_| "waiting for migrations held shutdown")??;
    assert_eq!(status_of(&queue, &id).await?.0, "queued");
    Ok(())
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn requests_and_jobs_share_one_limit_and_no_job_starts_during_it() -> TestResult {
    let _table = TABLE.lock().await;
    let mut queue = queue_with(QueueOptions {
        workers: 2,
        poll_interval: Duration::from_millis(20),
        ..QueueOptions::default()
    })
    .await?;
    queue.register(HangWorker);
    queue.register(CountWorker);
    let queue = Arc::new(queue);
    queue.enqueue("HangWorker", serde_json::json!(null)).await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    drop(listener);
    let config = axa::config::Server {
        shutdown_timeout_seconds: 1,
        shutdown_drain_seconds: 0,
        header_read_timeout_seconds: 0,
        keep_alive_timeout_seconds: 0,
        send_stall_timeout_seconds: 0,
        max_connections: 1,
        port: address.port(),
        ..local_server()
    };
    let router = axum::Router::new().route(
        "/",
        axum::routing::get(std::future::pending::<&'static str>),
    );
    let client = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        loop {
            if let Ok(mut stream) = tokio::net::TcpStream::connect(address).await {
                let sent = stream.write_all(b"GET / HTTP/1.1\r\nhost: x\r\n\r\n").await;
                if sent.is_err() {
                    return;
                }
                let mut held = Vec::new();
                let _ = stream.read_to_end(&mut held).await;
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    // This job is queued after the stop, so a loop that heard leaves it alone.
    let stop = tokio::time::sleep(Duration::from_millis(300));
    let late = {
        let queue = queue.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(600)).await;
            let args = serde_json::json!({ "fail": false });
            queue.enqueue("CountWorker", args).await
        })
    };
    let run = axa::server::run_until(Some(router), Some(queue.clone()), &config, stop);
    // Told at 0.3 seconds, with one second to go. Two separate limits would
    // take until 2.3.
    let ended = tokio::time::timeout(Duration::from_millis(1800), run).await;
    client.abort();
    ended.map_err(|_| "shutdown took longer than its limit")??;
    let late = late.await??;
    assert_eq!(status_of(&queue, &late).await?.0, "queued");
    Ok(())
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_job_in_progress_finishes_before_shutdown() -> TestResult {
    let _table = TABLE.lock().await;
    let mut queue = queue().await?;
    queue.register(SlowWorker);
    let queue = Arc::new(queue);
    let id = queue
        .enqueue("SlowWorker", serde_json::json!(300_i32))
        .await?;
    let (stop, stopped) = watch::channel(false);
    let running = tokio::spawn(queue.clone().run(stopped));
    for _ in 0_i32..50_i32 {
        if status_of(&queue, &id).await?.0 == "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(status_of(&queue, &id).await?.0, "running");
    stop.send(true)?;
    running.await?;
    assert_eq!(status_of(&queue, &id).await?.0, "completed");
    Ok(())
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_worker_can_allow_more_tries_than_the_queue() -> TestResult {
    let _table = TABLE.lock().await;
    let mut queue = queue_with(QueueOptions {
        retry_backoff: Duration::ZERO,
        ..QueueOptions::default()
    })
    .await?;
    queue.register(RetryingWorker);
    let id = queue
        .enqueue_limited(
            "RetryingWorker",
            serde_json::json!(null),
            RetryingWorker::max_attempts(),
        )
        .await?;
    for _ in 0_i32..3_i32 {
        assert!(queue.run_one().await?);
    }
    assert_eq!(attempts_of(&queue, &id).await?, 3_i32);
    assert_eq!(status_of(&queue, &id).await?.0, "failed");
    assert!(!queue.run_one().await?);
    Ok(())
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_lost_job_uses_its_workers_limit_too() -> TestResult {
    let _table = TABLE.lock().await;
    let queue = queue().await?;
    let job = NewJob::new("CountWorker", serde_json::json!({ "fail": false }))
        .max_attempts(Some(3_i32))
        .safe_to_repeat();
    let id = queue.enqueue_job(&job).await?;
    make_stale(&queue, &id, 2).await?;
    assert_eq!(queue.requeue_stale().await?, 1);
    make_stale(&queue, &id, 3).await?;
    assert_eq!(queue.requeue_stale().await?, 0);
    assert_eq!(status_of(&queue, &id).await?.0, "failed");
    Ok(())
}

struct RepeatableWorker;

#[async_trait]
impl BackgroundWorker<()> for RepeatableWorker {
    fn build(_ctx: &AppContext) -> Self {
        Self
    }

    fn max_attempts() -> Option<i32> {
        Some(2)
    }

    fn safe_to_repeat() -> bool {
        true
    }

    async fn perform(&self, (): ()) -> Result<()> {
        Ok(())
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_lost_job_waits_for_review_unless_its_worker_is_safe_to_repeat() -> TestResult {
    let _table = TABLE.lock().await;
    let queue = queue_with(QueueOptions {
        max_attempts: 3,
        ..QueueOptions::default()
    })
    .await?;
    let plain = axa::queue::job::<CountWorker, _>(&Args { fail: false })?;
    let plain = queue.enqueue_job(&plain).await?;
    let repeatable = axa::queue::job::<RepeatableWorker, _>(&())?;
    let repeatable = queue.enqueue_job(&repeatable).await?;
    make_stale(&queue, &plain, 1).await?;
    make_stale(&queue, &repeatable, 1).await?;
    assert_eq!(queue.requeue_stale().await?, 1);
    assert_eq!(status_of(&queue, &plain).await?.0, "needs_review");
    assert_eq!(status_of(&queue, &repeatable).await?.0, "queued");
    Ok(())
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_job_queued_in_a_transaction_rolls_back_with_it() -> TestResult {
    let _table = TABLE.lock().await;
    let queue = queue().await?;
    let args = Args { fail: false };

    let mut transaction = queue.pool().begin().await?;
    let dropped = enqueue_on::<CountWorker, _, _>(&mut *transaction, &args).await?;
    transaction.rollback().await?;
    let row = sqlx::query("SELECT 1 AS n FROM axa_queue WHERE id = $1")
        .bind(Uuid::parse_str(&dropped)?)
        .fetch_optional(queue.pool())
        .await?;
    assert!(row.is_none());

    let mut transaction = queue.pool().begin().await?;
    let kept = enqueue_on::<CountWorker, _, _>(&mut *transaction, &args).await?;
    transaction.commit().await?;
    assert_eq!(status_of(&queue, &kept).await?.0, "queued");
    Ok(())
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn the_max_attempts_column_is_added_to_an_older_table() -> TestResult {
    let _table = TABLE.lock().await;
    let queue = queue().await?;
    sqlx::query("ALTER TABLE axa_queue DROP COLUMN max_attempts")
        .execute(queue.pool())
        .await?;
    let queue = self::queue().await?;
    queue
        .enqueue("CountWorker", serde_json::json!({ "fail": false }))
        .await?;
    assert!(queue.run_one().await?);
    Ok(())
}

async fn queue() -> Result<Queue, Box<dyn std::error::Error>> {
    queue_with(QueueOptions::default()).await
}

async fn status_of(
    queue: &Queue,
    id: &str,
) -> Result<(String, Option<String>), Box<dyn std::error::Error>> {
    let row = sqlx::query("SELECT status, error FROM axa_queue WHERE id = $1")
        .bind(Uuid::parse_str(id)?)
        .fetch_one(queue.pool())
        .await?;
    Ok((row.get("status"), row.get("error")))
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn queue_behaviour_against_postgres() -> TestResult {
    let _table = TABLE.lock().await;
    let queue = Arc::new(queue().await?);
    queue.ping().await?;

    // An empty queue has nothing to run.
    assert!(!queue.run_one().await?);

    // A job runs and is marked completed.
    let before = COUNT.load(Ordering::SeqCst);
    let args = serde_json::json!({ "fail": false });
    let id = queue.enqueue("CountWorker", args.clone()).await?;
    assert!(queue.run_one().await?);
    assert_eq!(COUNT.load(Ordering::SeqCst), before + 1);
    assert_eq!(status_of(&queue, &id).await?.0, "completed");

    // A failure is kept on the row and does not fail the loop.
    let id = queue
        .enqueue("CountWorker", serde_json::json!({ "fail": true }))
        .await?;
    assert!(queue.run_one().await?);
    let (status, error) = status_of(&queue, &id).await?;
    assert_eq!(status, "failed");
    assert!(error.is_some_and(|e| e.contains("told to fail")));

    // Bad arguments fail the job rather than panicking the worker.
    let id = queue
        .enqueue("CountWorker", serde_json::json!({ "wrong": 1_i32 }))
        .await?;
    assert!(queue.run_one().await?);
    assert_eq!(status_of(&queue, &id).await?.0, "failed");

    // A job with no handler stays queued for a worker that has one.
    let id = queue.enqueue("OtherWorker", args.clone()).await?;
    assert!(!queue.run_one().await?);
    assert_eq!(status_of(&queue, &id).await?.0, "queued");

    // A stale running job is queued again, and a recent one is not.
    let stale = queue
        .enqueue_job(&NewJob::new("CountWorker", args.clone()).safe_to_repeat())
        .await?;
    sqlx::query(
        "UPDATE axa_queue SET status = 'running', started_at = now() - interval '2 hours',
         updated_at = now() - interval '2 hours' WHERE id = $1",
    )
    .bind(Uuid::parse_str(&stale)?)
    .execute(queue.pool())
    .await?;
    assert_eq!(queue.requeue_stale().await?, 1);
    assert_eq!(status_of(&queue, &stale).await?.0, "queued");
    assert!(queue.run_one().await?);

    // Concurrent loops run each job exactly once.
    sqlx::query("DELETE FROM axa_queue")
        .execute(queue.pool())
        .await?;
    let before = COUNT.load(Ordering::SeqCst);
    for _ in 0_i32..20_i32 {
        queue.enqueue("CountWorker", args.clone()).await?;
    }
    let (stop, stopped) = watch::channel(false);
    let running = tokio::spawn(queue.clone().run(stopped));
    for _ in 0_i32..100_i32 {
        if COUNT.load(Ordering::SeqCst) >= before + 20 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    stop.send(true)?;
    running.await?;
    assert_eq!(COUNT.load(Ordering::SeqCst), before + 20);
    let left: i64 = sqlx::query("SELECT count(*) AS n FROM axa_queue WHERE status <> 'completed'")
        .fetch_one(queue.pool())
        .await?
        .get("n");
    assert_eq!(left, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn services_booting_together_all_connect() -> TestResult {
    let _table = TABLE.lock().await;
    let uri = std::env::var("AXA_TEST_DB_URL")?;
    let admin = PgPoolOptions::new().connect(&uri).await?;
    // Setup only races when the table is really missing.
    for _ in 0_i32..5_i32 {
        for table in ["axa_queue", "axa_job_acts"] {
            sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE IF EXISTS {table}")))
                .execute(&admin)
                .await?;
        }
        let boots: Vec<_> = (0_i32..8_i32)
            .map(|_| {
                let uri = uri.clone();
                tokio::spawn(async move { Queue::connect(&uri, QueueOptions::default()).await })
            })
            .collect();
        for boot in boots {
            boot.await??;
        }
    }
    Ok(())
}

async fn queue_with(options: QueueOptions) -> Result<Queue, Box<dyn std::error::Error>> {
    let uri = std::env::var("AXA_TEST_DB_URL")?;
    let mut queue = Queue::connect(&uri, options).await?;
    sqlx::query("DELETE FROM axa_queue")
        .execute(queue.pool())
        .await?;
    queue.register(CountWorker);
    Ok(queue)
}

async fn make_stale(queue: &Queue, id: &str, attempts: i32) -> TestResult {
    sqlx::query(
        "UPDATE axa_queue
         SET status = 'running', attempts = $2, started_at = now() - interval '2 hours',
             updated_at = now() - interval '2 hours'
         WHERE id = $1",
    )
    .bind(Uuid::parse_str(id)?)
    .bind(attempts)
    .execute(queue.pool())
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_failing_job_retries_up_to_its_limit() -> TestResult {
    let _table = TABLE.lock().await;
    let queue = queue_with(QueueOptions {
        max_attempts: 2,
        retry_backoff: Duration::ZERO,
        ..QueueOptions::default()
    })
    .await?;
    let id = queue
        .enqueue("CountWorker", serde_json::json!({ "fail": true }))
        .await?;

    assert!(queue.run_one().await?);
    let (status, error) = status_of(&queue, &id).await?;
    assert_eq!(status, "queued");
    assert!(error.is_some_and(|e| e.contains("told to fail")));

    assert!(queue.run_one().await?);
    assert_eq!(status_of(&queue, &id).await?.0, "failed");
    assert!(!queue.run_one().await?);
    Ok(())
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_retry_waits_for_its_backoff() -> TestResult {
    let _table = TABLE.lock().await;
    let queue = queue_with(QueueOptions {
        max_attempts: 2,
        retry_backoff: Duration::from_mins(10),
        ..QueueOptions::default()
    })
    .await?;
    queue
        .enqueue("CountWorker", serde_json::json!({ "fail": true }))
        .await?;
    assert!(queue.run_one().await?);
    assert!(!queue.run_one().await?);
    Ok(())
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn by_default_a_failed_job_is_not_repeated() -> TestResult {
    let _table = TABLE.lock().await;
    let queue = queue().await?;
    let id = queue
        .enqueue("CountWorker", serde_json::json!({ "fail": true }))
        .await?;
    assert!(queue.run_one().await?);
    assert_eq!(status_of(&queue, &id).await?.0, "failed");
    Ok(())
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_job_that_keeps_killing_workers_ends_as_failed() -> TestResult {
    let _table = TABLE.lock().await;
    let queue = queue().await?;
    let job = NewJob::new("CountWorker", serde_json::json!({ "fail": false })).safe_to_repeat();
    let id = queue.enqueue_job(&job).await?;
    make_stale(&queue, &id, 1).await?;
    assert_eq!(queue.requeue_stale().await?, 0);
    let (status, error) = status_of(&queue, &id).await?;
    assert_eq!(status, "failed");
    assert!(error.is_some_and(|e| e.contains("abandoned")));
    Ok(())
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_stale_job_with_attempts_left_runs_again() -> TestResult {
    let _table = TABLE.lock().await;
    let queue = queue_with(QueueOptions {
        max_attempts: 3,
        ..QueueOptions::default()
    })
    .await?;
    let job = NewJob::new("CountWorker", serde_json::json!({ "fail": false })).safe_to_repeat();
    let id = queue.enqueue_job(&job).await?;
    make_stale(&queue, &id, 1).await?;
    assert_eq!(queue.requeue_stale().await?, 1);
    assert_eq!(status_of(&queue, &id).await?.0, "queued");
    Ok(())
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn old_finished_rows_are_deleted_and_nothing_else() -> TestResult {
    let _table = TABLE.lock().await;
    let queue = queue().await?;
    let args = serde_json::json!({ "fail": false });
    let old_done = queue.enqueue("CountWorker", args.clone()).await?;
    let old_failed = queue.enqueue("CountWorker", args.clone()).await?;
    let new_done = queue.enqueue("CountWorker", args.clone()).await?;
    let old_queued = queue.enqueue("CountWorker", args.clone()).await?;
    let set = |id: String, status: &'static str, days: i32| {
        let pool = queue.pool().clone();
        async move {
            sqlx::query(
                "UPDATE axa_queue SET status = $2,
                 updated_at = now() - make_interval(days => $3) WHERE id = $1",
            )
            .bind(Uuid::parse_str(&id)?)
            .bind(status)
            .bind(days)
            .execute(&pool)
            .await?;
            Ok::<(), Box<dyn std::error::Error>>(())
        }
    };
    set(old_done, "completed", 30_i32).await?;
    set(old_failed, "failed", 30_i32).await?;
    set(new_done.clone(), "completed", 1_i32).await?;
    set(old_queued.clone(), "queued", 30_i32).await?;

    assert_eq!(queue.purge_finished().await?, 2);
    assert_eq!(status_of(&queue, &new_done).await?.0, "completed");
    assert_eq!(status_of(&queue, &old_queued).await?.0, "queued");
    Ok(())
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn connecting_to_an_existing_table_changes_no_schema() -> TestResult {
    let _table = TABLE.lock().await;
    let queue = queue().await?;
    let uri = std::env::var("AXA_TEST_DB_URL")?;
    assert!(
        Queue::connect_existing(&uri, QueueOptions::default())
            .await
            .is_ok()
    );

    sqlx::query("ALTER TABLE axa_queue DROP COLUMN max_attempts")
        .execute(queue.pool())
        .await?;
    let outdated = Queue::connect_existing(&uri, QueueOptions::default()).await;
    assert!(outdated.is_err());
    let columns: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM information_schema.columns \
         WHERE table_name = 'axa_queue' AND column_name = 'max_attempts'",
    )
    .fetch_one(queue.pool())
    .await?;
    assert_eq!(columns, 0);

    // Put the column back for the tests that follow.
    for statement in SETUP_STATEMENTS {
        sqlx::query(statement).execute(queue.pool()).await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn the_attempts_column_is_added_to_an_older_table() -> TestResult {
    let _table = TABLE.lock().await;
    let queue = queue().await?;
    sqlx::query("ALTER TABLE axa_queue DROP COLUMN attempts")
        .execute(queue.pool())
        .await?;
    let queue = self::queue().await?;
    queue
        .enqueue("CountWorker", serde_json::json!({ "fail": false }))
        .await?;
    assert!(queue.run_one().await?);
    Ok(())
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_service_with_a_queue_and_no_worker_is_warned() -> TestResult {
    let _table = TABLE.lock().await;
    let defaults = Defaults {
        database: "",
        ..Defaults::default()
    };
    let config = Config::from_lookup(&Environment::Test, &defaults, |_| None)?;
    let q = Arc::new(queue().await?);
    let mut ctx = test_context(config, &q);
    ctx.queue_provider = Some(q);
    assert!(warn_if_unserved(&ctx, false));
    assert!(!warn_if_unserved(&ctx, true));
    Ok(())
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn perform_later_enqueues_in_queue_mode() -> TestResult {
    let _table = TABLE.lock().await;
    let defaults = Defaults {
        database: "",
        ..Defaults::default()
    };
    let config = Config::from_lookup(&Environment::Test, &defaults, |name| {
        (name == "WORKER_MODE").then(|| "BackgroundQueue".to_string())
    })?;
    let queue = Arc::new(queue().await?);
    let mut ctx = test_context(config, &queue);
    ctx.queue_provider = Some(queue.clone());
    let id = CountWorker::perform_later(&ctx, Args { fail: false }).await?;
    assert_eq!(status_of(&queue, &id).await?.0, "queued");
    Ok(())
}

/// A worker with a time limit of its own.
struct TimedWorker;

#[async_trait]
impl BackgroundWorker<()> for TimedWorker {
    fn build(_ctx: &AppContext) -> Self {
        Self
    }

    fn timeout() -> Option<Duration> {
        Some(Duration::from_secs(5))
    }

    async fn perform(&self, (): ()) -> Result<()> {
        Ok(())
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn perform_in_delays_a_queued_job_and_carries_its_workers_timeout() -> TestResult {
    let _table = TABLE.lock().await;
    let defaults = Defaults {
        database: "",
        ..Defaults::default()
    };
    let config = Config::from_lookup(&Environment::Test, &defaults, |name| {
        (name == "WORKER_MODE").then(|| "BackgroundQueue".to_string())
    })?;
    let mut queue = queue().await?;
    queue.register(TimedWorker);
    let queue = Arc::new(queue);
    let mut ctx = test_context(config, &queue);
    ctx.queue_provider = Some(queue.clone());

    let later = TimedWorker::perform_in(&ctx, (), Duration::from_hours(1)).await?;
    let info = queue.job(&later).await?.ok_or("missing")?;
    assert_eq!(info.state, JobState::Queued);
    assert_eq!(info.timeout, Some(Duration::from_secs(5)));
    assert!(info.run_at.duration_since(info.created_at).as_mins() >= 59);
    assert!(!queue.run_one().await?, "not before its time");

    // A worker that sets no limit gives its jobs none.
    let plain = CountWorker::perform_later(&ctx, Args { fail: false }).await?;
    assert_eq!(queue.job(&plain).await?.ok_or("missing")?.timeout, None);
    assert!(queue.job("not an id").await?.is_none());
    Ok(())
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn schedules_limits_batches_and_counts_pass_through_to_the_engine() -> TestResult {
    let _table = TABLE.lock().await;
    let mut queue = queue().await?;
    sqlx::query("DELETE FROM axa_schedule")
        .execute(queue.pool())
        .await?;
    let args = Args { fail: false };
    queue.limit::<Args, CountWorker>(1);
    queue.every::<Args, CountWorker>("count-hourly", Duration::from_hours(1), &args)?;
    queue.cron::<Args, CountWorker>("count-nightly", "0 2 * * *", &args)?;
    queue.schedule(Schedule::every(
        "count-daily",
        Duration::from_hours(24),
        NewJob::new("CountWorker", serde_json::json!({ "fail": false })),
    )?)?;
    assert!(queue.engine().handled().contains("CountWorker"));

    queue.tick_schedules().await?;
    let mut schedules = queue.schedules().await?;
    schedules.sort_by(|a, b| a.name.cmp(&b.name));
    let names: Vec<_> = schedules.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["count-daily", "count-hourly", "count-nightly"]);
    assert_eq!(schedules[1].interval, Some(Duration::from_hours(1)));
    assert_eq!(schedules[2].cron.as_deref(), Some("0 2 * * *"));
    assert_eq!(queue.archive_schedules().await?, 0, "all in code");

    let before = queue.counts().await?;
    let ids = queue
        .enqueue_all(&[
            NewJob::new("CountWorker", serde_json::json!({ "fail": false })),
            NewJob::new("CountWorker", serde_json::json!({ "fail": false })),
        ])
        .await?;
    assert_eq!(ids.len(), 2);
    assert!(ids.iter().all(|id| Uuid::parse_str(id).is_ok()), "{ids:?}");
    let after = queue.counts().await?;
    assert_eq!(after.ready, before.ready + 2);

    // The same on a transaction: the ids are the jobs', and a rollback takes them back.
    let two = [
        NewJob::new("CountWorker", serde_json::json!({ "fail": false })),
        NewJob::new("CountWorker", serde_json::json!({ "fail": false })),
    ];
    let mut transaction = queue.pool().begin().await?;
    let ids = enqueue_all_on(&mut transaction, &two).await?;
    transaction.commit().await?;
    assert_eq!(ids.len(), 2);
    for id in &ids {
        let found: i64 = sqlx::query_scalar("SELECT count(*) FROM axa_queue WHERE id = $1")
            .bind(Uuid::parse_str(id)?)
            .fetch_one(queue.pool())
            .await?;
        assert_eq!(found, 1, "{id}");
    }
    let mut transaction = queue.pool().begin().await?;
    enqueue_all_on(&mut transaction, &two).await?;
    transaction.rollback().await?;
    assert_eq!(queue.counts().await?.ready, after.ready + 2);
    Ok(())
}

#[cfg(feature = "postgres-sqlx")]
fn test_context(config: Config, queue: &Queue) -> AppContext {
    AppContext::new(Environment::Test, queue.pool().clone(), config)
}

#[cfg(not(feature = "postgres-sqlx"))]
fn test_context(config: Config, _queue: &Queue) -> AppContext {
    AppContext::new(Environment::Test, (), config)
}
