#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "RCA-SCOPE-4: tests may unwrap"
)]
#![allow(
    clippy::arithmetic_side_effects,
    reason = "RCA-SCOPE-4: tests may use plain operators"
)]
//! The queue against a real Postgres. The tests share three tables, so run them with
//! `--test-threads=1`. `axa_job_acts` refuses `DELETE` and `TRUNCATE`, so a test
//! starts by dropping it.
//!
//! ```sh
//! AXA_TEST_DB_URL=postgres://... cargo test -p axa-postgres-job-queue -- --ignored --test-threads=1
//! ```

use std::{
    collections::HashSet,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use axa_postgres_job_queue::{
    ActKind, Error, JobState, NewJob, Queue, QueueOptions, SETUP_STATEMENTS, Schedule, Timestamp,
    enqueue_all_on,
};
use jiff::{SignedDuration, tz::TimeZone};
use sqlx::{PgPool, Row};
use tokio::sync::watch;
use uuid::Uuid;

fn uri() -> String {
    std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL")
}

fn quick() -> QueueOptions {
    QueueOptions {
        workers: 4,
        poll_interval: Duration::from_millis(20),
        retry_backoff: Duration::ZERO,
        ..QueueOptions::default()
    }
}

/// A queue on empty tables. The acts table is dropped, as it refuses `DELETE`, and
/// `connect` makes it again.
async fn fresh(options: QueueOptions) -> Queue {
    let admin = PgPool::connect(&uri()).await.expect("connect");
    sqlx::query("DROP TABLE IF EXISTS axa_job_acts, axa_queue, axa_schedule")
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    let queue = Queue::connect(&uri(), options).await.expect("connect");
    for statement in ["DELETE FROM axa_queue", "DELETE FROM axa_schedule"] {
        sqlx::query(statement).execute(queue.pool()).await.unwrap();
    }
    queue
}

/// Another process on the same tables.
async fn replica(options: QueueOptions) -> Queue {
    Queue::connect_existing(&uri(), options)
        .await
        .expect("connect")
}

fn start(queue: Queue) -> (Arc<Queue>, watch::Sender<bool>, tokio::task::JoinHandle<()>) {
    let queue = Arc::new(queue);
    let (stop, stopped) = watch::channel(false);
    let run = tokio::spawn(queue.clone().run(stopped));
    (queue, stop, run)
}

async fn until(done: impl AsyncFnMut() -> bool) {
    assert!(wait_until(done).await, "gave up waiting");
}

async fn wait_until(mut done: impl AsyncFnMut() -> bool) -> bool {
    for _ in 0_i32..400_i32 {
        if done().await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

// A broken result write can otherwise keep retrying forever.
async fn assert_one_run(queue: &Queue) {
    assert!(
        tokio::time::timeout(Duration::from_secs(8), queue.run_one())
            .await
            .expect("run did not finish")
            .unwrap()
    );
}

async fn state(queue: &Queue, id: Uuid) -> JobState {
    queue.job(id).await.unwrap().expect("a job").state
}

async fn count(pool: &PgPool, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
}

/// Cancel `id` as a person would, in a transaction of its own.
async fn cancel(queue: &Queue, id: Uuid) -> bool {
    let mut transaction = queue.pool().begin().await.unwrap();
    let cancelled =
        axa_postgres_job_queue::cancel(&mut transaction, id, "ops:alice", "test_cancel")
            .await
            .unwrap();
    transaction.commit().await.unwrap();
    cancelled
}

/// Retry `id` as a person would, in a transaction of its own.
async fn retry(queue: &Queue, id: Uuid) -> bool {
    let mut transaction = queue.pool().begin().await.unwrap();
    let retried = axa_postgres_job_queue::retry(&mut transaction, id, "ops:alice", "test_retry")
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    retried
}

/// Counts jobs running now and the most ever running at once.
#[derive(Clone, Default)]
struct Gauge {
    now: Arc<AtomicUsize>,
    most: Arc<AtomicUsize>,
    done: Arc<AtomicUsize>,
}

impl Gauge {
    fn handler(
        &self,
        millis: u64,
    ) -> impl Fn(
        serde_json::Value,
    ) -> std::pin::Pin<Box<dyn Future<Output = Result<(), String>> + Send>>
    + Send
    + Sync
    + 'static {
        let gauge = self.clone();
        move |_| {
            let gauge = gauge.clone();
            Box::pin(async move {
                let now = gauge.now.fetch_add(1, Ordering::SeqCst) + 1;
                gauge.most.fetch_max(now, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(millis)).await;
                gauge.now.fetch_sub(1, Ordering::SeqCst);
                gauge.done.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
        }
    }

    /// A handler whose first jobs each wait, up to two seconds, until `at_once` of
    /// them run at the same time, so a test that loops run in parallel does not
    /// depend on how soon a slow machine (or a coverage run) starts the second one.
    /// Once a job has finished the rest run straight through.
    fn meeting(
        &self,
        at_once: usize,
    ) -> impl Fn(
        serde_json::Value,
    ) -> std::pin::Pin<Box<dyn Future<Output = Result<(), String>> + Send>>
    + Send
    + Sync
    + 'static {
        let gauge = self.clone();
        move |_| {
            let gauge = gauge.clone();
            Box::pin(async move {
                let now = gauge.now.fetch_add(1, Ordering::SeqCst) + 1;
                gauge.most.fetch_max(now, Ordering::SeqCst);
                for _ in 0_i32..200_i32 {
                    if gauge.most() >= at_once || gauge.done() > 0 {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                gauge.now.fetch_sub(1, Ordering::SeqCst);
                gauge.done.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
        }
    }

    fn most(&self) -> usize {
        self.most.load(Ordering::SeqCst)
    }

    fn done(&self) -> usize {
        self.done.load(Ordering::SeqCst)
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_process_runs_no_more_jobs_at_once_than_its_loops() {
    let mut queue = fresh(QueueOptions {
        workers: 3,
        ..quick()
    })
    .await;
    let gauge = Gauge::default();
    queue.handle("Slow", gauge.handler(60));
    for _ in 0_i32..24_i32 {
        queue
            .enqueue("Slow", serde_json::Value::Null)
            .await
            .unwrap();
    }
    let (_queue, stop, run) = start(queue);
    until(async || gauge.done() == 24).await;
    stop.send(true).unwrap();
    run.await.unwrap();
    assert_eq!(
        gauge.most(),
        3,
        "the loops ran in parallel up to their number"
    );
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_limit_holds_one_job_type_and_the_rest_keep_the_loops() {
    let mut queue = fresh(quick()).await;
    let limited = Gauge::default();
    let free = Gauge::default();
    queue.handle("Limited", limited.handler(50));
    queue.handle("Free", free.meeting(2));
    queue.limit("Limited", 1);
    for _ in 0_i32..8_i32 {
        queue
            .enqueue("Limited", serde_json::Value::Null)
            .await
            .unwrap();
        queue
            .enqueue("Free", serde_json::Value::Null)
            .await
            .unwrap();
    }
    let (_queue, stop, run) = start(queue);
    until(async || limited.done() == 8 && free.done() == 8).await;
    stop.send(true).unwrap();
    run.await.unwrap();
    assert_eq!(limited.most(), 1);
    assert!(
        free.most() >= 2,
        "free jobs used the other loops: {}",
        free.most()
    );
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn two_processes_run_each_job_once() {
    let mut first = fresh(quick()).await;
    let mut second = replica(quick()).await;
    let seen = Arc::new(Mutex::new(Vec::new()));
    for queue in [&mut first, &mut second] {
        let seen = seen.clone();
        queue.handle("Once", move |args: serde_json::Value| {
            let seen = seen.clone();
            async move {
                seen.lock().unwrap().push(args["n"].as_i64().unwrap());
                Ok::<(), String>(())
            }
        });
    }
    for n in 0_i32..60_i32 {
        first
            .enqueue("Once", serde_json::json!({ "n": n }))
            .await
            .unwrap();
    }
    let (_a, stop_a, run_a) = start(first);
    let (_b, stop_b, run_b) = start(second);
    until(async || seen.lock().unwrap().len() >= 60).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    stop_a.send(true).unwrap();
    stop_b.send(true).unwrap();
    run_a.await.unwrap();
    run_b.await.unwrap();
    let seen = seen.lock().unwrap();
    let unique: HashSet<_> = seen.iter().collect();
    assert_eq!((seen.len(), unique.len()), (60, 60));
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn jobs_in_flight_finish_at_shutdown_and_dropping_the_run_stops_them() {
    // The database shows "running" before the loop makes its final
    // shutdown check (WRK-49). Wait for the handler itself to start.
    fn pause_handler(
        queue: &mut Queue,
    ) -> tokio::sync::mpsc::Receiver<tokio::sync::oneshot::Sender<()>> {
        let (started, receiver) = tokio::sync::mpsc::channel(1);
        queue.handle("Slow", move |_| {
            let started = started.clone();
            async move {
                let (release, wait) = tokio::sync::oneshot::channel();
                started.send(release).await.unwrap();
                wait.await.unwrap();
                Ok::<(), String>(())
            }
        });
        receiver
    }

    let deadline = Duration::from_secs(10);
    let mut queue = fresh(quick()).await;
    let mut started = pause_handler(&mut queue);
    let finished = queue
        .enqueue("Slow", serde_json::Value::Null)
        .await
        .unwrap();
    let (queue, stop, run) = start(queue);
    let release = tokio::time::timeout(deadline, started.recv())
        .await
        .unwrap()
        .unwrap();
    stop.send(true).unwrap();
    release.send(()).unwrap();
    run.await.unwrap();
    assert_eq!(state(&queue, finished).await, JobState::Completed);

    // A caller with a time limit drops the run at it, and the job stops too.
    let mut queue = fresh(quick()).await;
    let mut started = pause_handler(&mut queue);
    let cut_off = queue
        .enqueue("Slow", serde_json::Value::Null)
        .await
        .unwrap();
    let (queue, _stop, run) = start(queue);
    let mut release = tokio::time::timeout(deadline, started.recv())
        .await
        .unwrap()
        .unwrap();
    run.abort();
    let _ = run.await;
    tokio::time::timeout(deadline, release.closed())
        .await
        .unwrap();
    assert!(
        release.send(()).is_err(),
        "the job was stopped with its loop"
    );
    // Left for stale recovery, as a crash would be.
    assert_eq!(state(&queue, cut_off).await, JobState::Running);
    // Which hands it to a person, as it did not say it was safe to repeat. The same
    // holds for a job left so by a process forced to exit before it marked it lost.
    abandon(&queue, cut_off, 1).await;
    assert_eq!(queue.requeue_stale().await.unwrap(), 0);
    assert_eq!(state(&queue, cut_off).await, JobState::NeedsReview);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_queue_whose_sender_is_gone_stops() {
    let slow = QueueOptions {
        poll_interval: Duration::from_hours(1),
        maintenance_interval: Duration::from_hours(1),
        ..quick()
    };
    // Gone before the run starts: no loop takes new work.
    let mut queue = fresh(slow.clone()).await;
    queue.handle("Job", |_| async { Ok::<(), String>(()) });
    let waiting = queue.enqueue("Job", serde_json::Value::Null).await.unwrap();
    let queue = Arc::new(queue);
    let (stop, stopped) = watch::channel(false);
    drop(stop);
    tokio::time::timeout(Duration::from_secs(5), queue.clone().run(stopped))
        .await
        .expect("a run with no sender stopped at once");
    assert_eq!(state(&queue, waiting).await, JobState::Queued);

    // Gone while the idle loops wait out a long poll, the value still `false`: the job
    // loops, the schedule ticks, and housekeeping stop, and so does a queue whose only
    // loops beside its one job loop are housekeeping and the ticks.
    for workers in [4, 0] {
        let mut queue = fresh(QueueOptions {
            workers,
            ..slow.clone()
        })
        .await;
        queue.handle("Tick", |_| async { Ok::<(), String>(()) });
        every(&mut queue, "report", Duration::from_hours(1));
        let (_queue, stop, run) = start(queue);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!run.is_finished(), "the run waits while its sender lives");
        drop(stop);
        tokio::time::timeout(Duration::from_secs(5), run)
            .await
            .expect("the idle queue stopped instead of waiting out its poll")
            .unwrap();
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_delayed_job_is_not_claimed_before_its_time() {
    let mut queue = fresh(quick()).await;
    queue.handle("Job", |_| async { Ok::<(), String>(()) });
    let later = queue
        .enqueue_job(&NewJob::new("Job", serde_json::Value::Null).run_in(Duration::from_hours(1)))
        .await
        .unwrap();
    let soon = queue
        .enqueue_job(
            // Far enough off that the checks below finish first, however slow the machine.
            &NewJob::new("Job", serde_json::Value::Null).run_in(Duration::from_secs(2)),
        )
        .await
        .unwrap();
    let past = a_minute_ago(&queue).await;
    let due = queue
        .enqueue_job(&NewJob::new("Job", serde_json::Value::Null).run_at(past))
        .await
        .unwrap();
    assert!(queue.run_one().await.unwrap());
    assert_eq!(state(&queue, due).await, JobState::Completed);
    assert!(!queue.run_one().await.unwrap(), "nothing else is due yet");
    assert_eq!(state(&queue, soon).await, JobState::Queued);
    let until = Instant::now() + Duration::from_secs(20);
    while !queue.run_one().await.unwrap() {
        assert!(Instant::now() < until, "the delayed job never came due");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(state(&queue, soon).await, JobState::Completed);
    assert_eq!(state(&queue, later).await, JobState::Queued);
    let counts = queue.counts().await.unwrap();
    assert_eq!((counts.ready, counts.waiting, counts.completed), (0, 1, 2));
}

async fn a_minute_ago(queue: &Queue) -> Timestamp {
    time_of(queue.pool(), "SELECT now() - interval '1 minute'").await
}

/// The one time a query gives.
async fn time_of(pool: &PgPool, sql: &'static str) -> Timestamp {
    sqlx::query_scalar::<_, jiff_sqlx::Timestamp>(sql)
        .fetch_one(pool)
        .await
        .unwrap()
        .to_jiff()
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_higher_priority_runs_first() {
    let mut queue = fresh(quick()).await;
    let order = Arc::new(Mutex::new(Vec::new()));
    {
        let order = order.clone();
        queue.handle("Job", move |args: serde_json::Value| {
            let order = order.clone();
            async move {
                order.lock().unwrap().push(args.as_i64().unwrap());
                Ok::<(), String>(())
            }
        });
    }
    for (n, priority) in [(1_i32, 0), (2_i32, 5), (3_i32, -1), (4_i32, 5)] {
        queue
            .enqueue_job(&NewJob::new("Job", serde_json::json!(n)).priority(priority))
            .await
            .unwrap();
    }
    while queue.run_one().await.unwrap() {}
    assert_eq!(*order.lock().unwrap(), vec![2, 4, 1, 3]);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_job_status_follows_it_and_leaves_out_its_arguments() {
    let mut queue = fresh(quick()).await;
    let gate = Arc::new(tokio::sync::Notify::new());
    {
        let gate = gate.clone();
        queue.handle("Gated", move |args: serde_json::Value| {
            let gate = gate.clone();
            async move {
                gate.notified().await;
                if args["fail"].as_bool().unwrap() {
                    Err("x".repeat(5_000))
                } else {
                    Ok(())
                }
            }
        });
    }
    let ok = queue
        .enqueue("Gated", serde_json::json!({ "fail": false }))
        .await
        .unwrap();
    let info = queue.job(ok).await.unwrap().unwrap();
    assert_eq!(
        (info.state, info.attempts, info.name.as_str()),
        (JobState::Queued, 0_i32, "Gated")
    );
    assert!(!format!("{info:?}").contains("fail"));
    let queue = Arc::new(queue);
    let run = {
        let queue = queue.clone();
        tokio::spawn(async move { queue.run_one().await.unwrap() })
    };
    until(async || state(&queue, ok).await == JobState::Running).await;
    let info = queue.job(ok).await.unwrap().unwrap();
    assert!(info.started_at.is_some());
    assert_eq!(info.attempts, 1_i32);
    gate.notify_one();
    assert!(run.await.unwrap());
    assert_eq!(state(&queue, ok).await, JobState::Completed);

    let bad = queue
        .enqueue("Gated", serde_json::json!({ "fail": true }))
        .await
        .unwrap();
    let run = {
        let queue = queue.clone();
        tokio::spawn(async move { queue.run_one().await.unwrap() })
    };
    until(async || state(&queue, bad).await == JobState::Running).await;
    gate.notify_one();
    run.await.unwrap();
    let info = queue.job(bad).await.unwrap().unwrap();
    assert_eq!(info.state, JobState::Failed);
    let error = info.error.unwrap();
    assert!(
        error.len() <= 1024 && error.starts_with("xxx"),
        "{}",
        error.len()
    );
    assert!(queue.job(Uuid::new_v4()).await.unwrap().is_none());
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_cancelled_job_never_runs_and_a_running_one_cannot_be_cancelled() {
    let mut queue = fresh(quick()).await;
    let gauge = Gauge::default();
    queue.handle("Slow", gauge.handler(200));
    let cancelled = queue
        .enqueue("Slow", serde_json::Value::Null)
        .await
        .unwrap();
    assert!(cancel(&queue, cancelled).await);
    assert!(!cancel(&queue, cancelled).await, "only once");
    assert!(!queue.run_one().await.unwrap());
    assert_eq!(state(&queue, cancelled).await, JobState::Cancelled);

    let running = queue
        .enqueue("Slow", serde_json::Value::Null)
        .await
        .unwrap();
    let queue = Arc::new(queue);
    let run = {
        let queue = queue.clone();
        tokio::spawn(async move { queue.run_one().await.unwrap() })
    };
    until(async || state(&queue, running).await == JobState::Running).await;
    assert!(!cancel(&queue, running).await);
    run.await.unwrap();
    assert_eq!(state(&queue, running).await, JobState::Completed);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn cancelling_while_loops_claim_runs_each_job_or_cancels_it_never_both() {
    let mut queue = fresh(quick()).await;
    let ran = Arc::new(Mutex::new(HashSet::new()));
    {
        let ran = ran.clone();
        queue.handle("Job", move |args: serde_json::Value| {
            let ran = ran.clone();
            async move {
                ran.lock()
                    .unwrap()
                    .insert(args.as_str().unwrap().to_string());
                Ok::<(), String>(())
            }
        });
    }
    let mut ids = Vec::new();
    for n in 0_i32..80_i32 {
        let id = Uuid::new_v4().to_string();
        let job = queue.enqueue("Job", serde_json::json!(id)).await.unwrap();
        ids.push((n, id, job));
    }
    let (queue, stop, run) = start(queue);
    let mut cancelled = HashSet::new();
    for (_, name, id) in &ids {
        if cancel(&queue, *id).await {
            cancelled.insert(name.clone());
        }
    }
    until(async || queue.counts().await.unwrap().ready == 0).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    stop.send(true).unwrap();
    run.await.unwrap();
    let ran = ran.lock().unwrap();
    assert_eq!(ran.len() + cancelled.len(), 80);
    assert!(ran.is_disjoint(&cancelled));
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_failed_job_retried_gets_one_more_try_and_a_lost_run_cannot_overwrite_it() {
    let mut queue = fresh(quick()).await;
    let fail = Arc::new(std::sync::atomic::AtomicBool::new(true));
    {
        let fail = fail.clone();
        queue.handle("Flaky", move |_| {
            let fail = fail.clone();
            async move {
                if fail.load(Ordering::SeqCst) {
                    Err("down".to_string())
                } else {
                    Ok(())
                }
            }
        });
    }
    let id = queue
        .enqueue("Flaky", serde_json::Value::Null)
        .await
        .unwrap();
    assert!(queue.run_one().await.unwrap());
    assert_eq!(state(&queue, id).await, JobState::Failed);
    assert!(!retry(&queue, Uuid::new_v4()).await);
    assert!(retry(&queue, id).await);
    assert!(!retry(&queue, id).await, "it is queued, not failed");
    let info = queue.job(id).await.unwrap().unwrap();
    assert_eq!(
        (info.state, info.max_attempts),
        (JobState::Queued, Some(2_i32))
    );

    // A run lost at attempt one still holds its old claim, and its result is
    // refused.
    let lost = sqlx::query(
        "UPDATE axa_queue SET status = 'failed', error = 'from the lost run', updated_at = now()
         WHERE id = $1 AND attempts = 1 AND status = 'running'",
    )
    .bind(id)
    .execute(queue.pool())
    .await
    .unwrap();
    assert_eq!(lost.rows_affected(), 0);

    fail.store(false, Ordering::SeqCst);
    assert!(queue.run_one().await.unwrap());
    let info = queue.job(id).await.unwrap().unwrap();
    assert_eq!((info.state, info.attempts), (JobState::Completed, 2_i32));
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_failed_batch_leaves_the_callers_other_changes_intact() {
    let queue = fresh(quick()).await;
    let job = |name| NewJob::new(name, serde_json::Value::Null);
    let invalid = [job("Before"), job("Bad").tenant("Bad Tenant")];
    // Validate every member before inserting even on a bare connection.
    let mut connection = queue.pool().acquire().await.unwrap();
    assert!(matches!(
        enqueue_all_on(&mut connection, &invalid).await,
        Err(Error::NotATenant)
    ));
    drop(connection);
    assert_eq!(
        count(queue.pool(), "SELECT count(*) FROM axa_queue").await,
        0
    );

    let mut tx = queue.pool().begin().await.unwrap();
    let kept = enqueue_all_on(&mut tx, &[job("Kept")]).await.unwrap();
    assert!(matches!(
        enqueue_all_on(&mut tx, &invalid).await,
        Err(Error::NotATenant)
    ));
    // Postgres rejects a NUL in text after the first insert has succeeded.
    let refused = [job("First"), job("bad\0name")];
    assert!(matches!(
        enqueue_all_on(&mut tx, &refused).await,
        Err(Error::Database(_))
    ));
    tx.commit().await.unwrap();

    assert_eq!(
        count(queue.pool(), "SELECT count(*) FROM axa_queue").await,
        1
    );
    assert_eq!(state(&queue, kept[0]).await, JobState::Queued);
    assert!(queue.enqueue_all(&refused).await.is_err());
    assert_eq!(
        count(queue.pool(), "SELECT count(*) FROM axa_queue").await,
        1
    );
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn an_insert_skipped_by_the_database_returns_no_job_id() {
    let queue = fresh(quick()).await;
    sqlx::query(
        "CREATE OR REPLACE FUNCTION skip_test_job() RETURNS trigger LANGUAGE plpgsql AS $$
                 BEGIN RETURN NULL; END $$",
    )
    .execute(queue.pool())
    .await
    .unwrap();
    sqlx::query(
        "CREATE OR REPLACE TRIGGER skip_job BEFORE INSERT ON axa_queue
                 FOR EACH ROW WHEN (NEW.name = 'Skip') EXECUTE FUNCTION skip_test_job()",
    )
    .execute(queue.pool())
    .await
    .unwrap();
    let jobs = [
        NewJob::new("First", serde_json::Value::Null),
        NewJob::new("Skip", serde_json::Value::Null),
    ];
    let one = queue.enqueue_job(&jobs[1]).await;
    let batch = queue.enqueue_all(&jobs).await;
    sqlx::query("DROP TRIGGER skip_job ON axa_queue")
        .execute(queue.pool())
        .await
        .unwrap();
    assert!(one.is_err() && batch.is_err());
    assert_eq!(
        count(queue.pool(), "SELECT count(*) FROM axa_queue").await,
        0
    );
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_batch_is_queued_whole_or_not_at_all() {
    let queue = fresh(quick()).await;
    let jobs: Vec<_> = (0_i32..3_i32)
        .map(|n| NewJob::new("Job", serde_json::json!(n)))
        .collect();
    let ids = queue.enqueue_all(&jobs).await.unwrap();
    assert_eq!(ids.len(), 3);
    for id in &ids {
        assert_eq!(state(&queue, *id).await, JobState::Queued);
    }
    let mut transaction = queue.pool().begin().await.unwrap();
    let dropped = enqueue_all_on(&mut transaction, &jobs).await.unwrap();
    transaction.rollback().await.unwrap();
    for id in dropped {
        assert!(queue.job(id).await.unwrap().is_none());
    }
    assert_eq!(
        count(queue.pool(), "SELECT count(*) FROM axa_queue").await,
        3
    );
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn connecting_to_tables_without_the_new_columns_fails_and_changes_nothing() {
    let queue = fresh(quick()).await;
    sqlx::query("DROP TABLE axa_schedule")
        .execute(queue.pool())
        .await
        .unwrap();
    assert!(Queue::connect_existing(&uri(), quick()).await.is_err());
    sqlx::query("ALTER TABLE axa_queue DROP COLUMN priority")
        .execute(queue.pool())
        .await
        .unwrap();
    assert!(Queue::connect_existing(&uri(), quick()).await.is_err());
    assert_eq!(
        count(
            queue.pool(),
            "SELECT count(*) FROM information_schema.tables WHERE table_name = 'axa_schedule'"
        )
        .await,
        0
    );
    for statement in SETUP_STATEMENTS {
        sqlx::query(statement).execute(queue.pool()).await.unwrap();
    }
    assert!(Queue::connect_existing(&uri(), quick()).await.is_ok());
}

// Schedules.

fn every(queue: &mut Queue, name: &str, interval: Duration) {
    queue
        .schedule(
            Schedule::every(
                name,
                interval,
                NewJob::new("Tick", serde_json::json!({ "from": name })),
            )
            .unwrap(),
        )
        .unwrap();
}

async fn jobs_named(pool: &PgPool, name: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM axa_queue WHERE name = $1")
        .bind(name)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Seconds between the row's due time and `from`, and between now and the due
/// time, on the database's clock.
async fn due(pool: &PgPool, name: &str) -> (f64, f64) {
    let row = sqlx::query(
        "SELECT EXTRACT(EPOCH FROM due_at - created_at)::float8 AS since,
                EXTRACT(EPOCH FROM due_at - now())::float8 AS ahead
         FROM axa_schedule WHERE name = $1",
    )
    .bind(name)
    .fetch_one(pool)
    .await
    .unwrap();
    (row.get("since"), row.get("ahead"))
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn replicas_ticking_together_queue_each_due_time_once() {
    let mut replicas = Vec::new();
    replicas.push(fresh(quick()).await);
    for _ in 0_i32..5_i32 {
        replicas.push(replica(quick()).await);
    }
    for queue in &mut replicas {
        every(queue, "race", Duration::from_secs(1));
    }
    let pool = replicas[0].pool().clone();
    let replicas: Vec<_> = replicas.into_iter().map(Arc::new).collect();
    // Five due times, every replica ticking as fast as it can.
    let ticks: Vec<_> = replicas
        .iter()
        .map(|queue| {
            let queue = queue.clone();
            tokio::spawn(async move {
                let end = tokio::time::Instant::now() + Duration::from_millis(4_500);
                let mut mine = 0;
                while tokio::time::Instant::now() < end {
                    mine += queue.tick_schedules().await.unwrap();
                    // A due time is skipped while its last job is queued, so
                    // finish each job as soon as it is there. Only rows no other
                    // replica holds, so that six of these never deadlock.
                    sqlx::query(
                        "UPDATE axa_queue SET status = 'completed' WHERE id IN (
                             SELECT id FROM axa_queue WHERE status <> 'completed'
                             ORDER BY id FOR UPDATE SKIP LOCKED)",
                    )
                    .execute(queue.pool())
                    .await
                    .unwrap();
                }
                mine
            })
        })
        .collect();
    let mut total = 0;
    for tick in ticks {
        total += tick.await.unwrap();
    }
    let jobs = jobs_named(&pool, "Tick").await;
    assert_eq!(i64::try_from(total).unwrap(), jobs);
    assert!(
        (4..=6).contains(&jobs),
        "one job a second for 4.5 seconds: {jobs}"
    );
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn missed_times_queue_one_job_and_the_schedule_keeps_its_place() {
    let mut queue = fresh(quick()).await;
    every(&mut queue, "missed", Duration::from_secs(10));
    assert_eq!(queue.tick_schedules().await.unwrap(), 1);
    sqlx::query("UPDATE axa_queue SET status = 'completed'")
        .execute(queue.pool())
        .await
        .unwrap();
    // As if every process had been down for about 95 seconds.
    sqlx::query(
        "UPDATE axa_schedule SET created_at = created_at - interval '95 seconds',
                due_at = due_at - interval '95 seconds'",
    )
    .execute(queue.pool())
    .await
    .unwrap();
    assert_eq!(queue.tick_schedules().await.unwrap(), 1);
    assert_eq!(queue.tick_schedules().await.unwrap(), 0);
    assert_eq!(jobs_named(queue.pool(), "Tick").await, 2);
    let (since, ahead) = due(queue.pool(), "missed").await;
    assert!(
        ahead > 0.0_f64 && ahead <= 10.0_f64,
        "the next time is ahead: {ahead}"
    );
    assert!(
        ((since / 10.0) - (since / 10.0).round()).abs() < 0.01_f64,
        "still on the grid of the first time: {since}"
    );
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_due_time_is_skipped_while_the_last_job_has_not_finished() {
    let mut queue = fresh(quick()).await;
    every(&mut queue, "busy", Duration::from_secs(1));
    assert_eq!(queue.tick_schedules().await.unwrap(), 1);
    for state in ["queued", "running"] {
        sqlx::query("UPDATE axa_queue SET status = $1")
            .bind(state)
            .execute(queue.pool())
            .await
            .unwrap();
        sqlx::query("UPDATE axa_schedule SET due_at = now() - interval '1 second'")
            .execute(queue.pool())
            .await
            .unwrap();
        assert_eq!(
            queue.tick_schedules().await.unwrap(),
            0,
            "skipped while {state}"
        );
        let (_, ahead) = due(queue.pool(), "busy").await;
        assert!(ahead > 0.0_f64, "the skipped time is passed, not kept");
    }
    for state in ["completed", "failed", "cancelled", "needs_review"] {
        sqlx::query("UPDATE axa_queue SET status = $1")
            .bind(state)
            .execute(queue.pool())
            .await
            .unwrap();
        sqlx::query("UPDATE axa_schedule SET due_at = now() - interval '1 second'")
            .execute(queue.pool())
            .await
            .unwrap();
        assert_eq!(
            queue.tick_schedules().await.unwrap(),
            1,
            "queued after {state}"
        );
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn due_times_count_from_the_first_and_do_not_drift() {
    let mut queue = fresh(quick()).await;
    every(&mut queue, "steady", Duration::from_secs(1));
    queue.handle("Tick", |_| async {
        // Slower than nothing, so a schedule counting from when a job ran would drift.
        tokio::time::sleep(Duration::from_millis(150)).await;
        Ok::<(), String>(())
    });
    let (queue, stop, run) = start(queue);
    tokio::time::sleep(Duration::from_millis(3_600)).await;
    stop.send(true).unwrap();
    run.await.unwrap();
    let (since, _) = due(queue.pool(), "steady").await;
    assert!(
        (since - since.round()).abs() < 0.01_f64,
        "whole seconds from the first: {since}"
    );
    let times: Vec<f64> = sqlx::query_scalar(
        "SELECT EXTRACT(EPOCH FROM q.created_at - s.created_at)::float8
         FROM axa_queue q, axa_schedule s ORDER BY q.created_at",
    )
    .fetch_all(queue.pool())
    .await
    .unwrap();
    assert!((3..=5).contains(&times.len()), "{times:?}");
    // The due times themselves are checked above. A job is queued once its time has
    // come and before the next one, however late a busy machine wakes the poller.
    for (n, at) in times.iter().enumerate() {
        let n = f64::from(u32::try_from(n).unwrap());
        assert!(
            *at >= n && *at < n + 1.0_f64,
            "job {n} queued {at} seconds in"
        );
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_first_time_applies_only_when_the_row_is_made() {
    let mut queue = fresh(quick()).await;
    let first = time_of(
        queue.pool(),
        "SELECT date_trunc('second', now()) + interval '1 hour'",
    )
    .await;
    let job = NewJob::new("Tick", serde_json::Value::Null);
    queue
        .schedule(
            Schedule::every("nightly", Duration::from_hours(24), job.clone())
                .unwrap()
                .first_at(first),
        )
        .unwrap();
    assert_eq!(
        queue.tick_schedules().await.unwrap(),
        0,
        "not due until its first time"
    );
    let stored = time_of(
        queue.pool(),
        "SELECT due_at FROM axa_schedule WHERE name = 'nightly'",
    )
    .await;
    assert_eq!(stored, first);

    // A later release with another first time leaves the row where it is.
    let earlier = time_of(queue.pool(), "SELECT now() - interval '5 hours'").await;
    let mut later = replica(quick()).await;
    later
        .schedule(
            Schedule::every("nightly", Duration::from_hours(24), job)
                .unwrap()
                .first_at(earlier),
        )
        .unwrap();
    later.tick_schedules().await.unwrap();
    let stored = time_of(
        queue.pool(),
        "SELECT due_at FROM axa_schedule WHERE name = 'nightly'",
    )
    .await;
    assert_eq!(stored, first);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_scheduled_job_is_an_ordinary_job_and_shutdown_stops_the_ticks() {
    let mut queue = fresh(quick()).await;
    every(&mut queue, "report", Duration::from_secs(1));
    let runs = Arc::new(AtomicUsize::new(0));
    {
        let runs = runs.clone();
        queue.handle("Tick", move |args: serde_json::Value| {
            let runs = runs.clone();
            async move {
                assert_eq!(args["from"], "report");
                runs.fetch_add(1, Ordering::SeqCst);
                Ok::<(), String>(())
            }
        });
    }
    let (queue, stop, run) = start(queue);
    until(async || runs.load(Ordering::SeqCst) >= 1).await;
    stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(2), run)
        .await
        .expect("the ticks stopped")
        .unwrap();
    let after = jobs_named(queue.pool(), "Tick").await;
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    assert_eq!(
        jobs_named(queue.pool(), "Tick").await,
        after,
        "nothing ticks after shutdown"
    );
    let counts = queue.counts().await.unwrap();
    assert!(counts.completed >= 1);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_refused_heartbeat_is_retried_while_the_same_handler_runs() {
    let mut queue = fresh(QueueOptions {
        heartbeat_interval: Duration::from_millis(250),
        ..quick()
    })
    .await;
    // Sequence values survive the error that rolls back the first beat.
    sqlx::raw_sql(
        "CREATE SEQUENCE beat_number;
         CREATE FUNCTION refuse_first_beat() RETURNS trigger LANGUAGE plpgsql AS $$
         DECLARE beat bigint := nextval('beat_number');
         BEGIN
             IF beat = 1 THEN RAISE EXCEPTION 'try later';
             ELSIF beat = 2 THEN RETURN NULL;
             END IF;
             RETURN NEW;
         END $$;
         CREATE TRIGGER refuse_first_beat BEFORE UPDATE ON axa_queue
             FOR EACH ROW WHEN (OLD.status = 'running' AND NEW.status = 'running')
             EXECUTE FUNCTION refuse_first_beat()",
    )
    .execute(queue.pool())
    .await
    .unwrap();
    let pool = queue.pool().clone();
    queue.handle("Beat", move |_| {
        let pool = pool.clone();
        async move {
            loop {
                let renewed = sqlx::query_scalar::<_, i64>(
                    "SELECT count(*) FROM axa_queue
                     WHERE status = 'running' AND updated_at > started_at
                       AND (SELECT last_value FROM beat_number) >= 3",
                )
                .fetch_one(&pool)
                .await
                .unwrap();
                if renewed == 1 {
                    return Ok::<(), String>(());
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    });
    let id = queue
        .enqueue("Beat", serde_json::Value::Null)
        .await
        .unwrap();
    let result = tokio::time::timeout(Duration::from_secs(12), queue.run_one()).await;
    sqlx::raw_sql(
        "DROP TRIGGER refuse_first_beat ON axa_queue;
         DROP FUNCTION refuse_first_beat();
         DROP SEQUENCE beat_number",
    )
    .execute(queue.pool())
    .await
    .unwrap();
    assert!(result.unwrap().unwrap());
    let job = queue.job(id).await.unwrap().unwrap();
    assert_eq!((job.state, job.attempts), (JobState::Completed, 1_i32));
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn an_unchanged_heartbeat_cannot_keep_a_run_alive() {
    let mut queue = fresh(QueueOptions {
        stale_minutes: 1,
        heartbeat_interval: Duration::from_secs(12),
        ..quick()
    })
    .await;
    sqlx::raw_sql(
        "CREATE FUNCTION keep_old_beat() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN RETURN OLD; END $$;
         CREATE TRIGGER keep_old_beat BEFORE UPDATE ON axa_queue
             FOR EACH ROW WHEN (OLD.status = 'running' AND NEW.status = 'running'
                 AND OLD.updated_at > OLD.started_at)
             EXECUTE FUNCTION keep_old_beat()",
    )
    .execute(queue.pool())
    .await
    .unwrap();
    queue.handle("Long", |_| std::future::pending::<Result<(), String>>());
    let id = queue
        .enqueue("Long", serde_json::Value::Null)
        .await
        .unwrap();
    // The first beat succeeds at 12s. Later beats leave that time in place.
    // A minute less two beats gives the worker another 36s to report in.
    let start = tokio::time::Instant::now();
    let result = tokio::time::timeout(Duration::from_secs(60), queue.run_one()).await;
    let elapsed = start.elapsed();
    sqlx::raw_sql("DROP TRIGGER keep_old_beat ON axa_queue; DROP FUNCTION keep_old_beat()")
        .execute(queue.pool())
        .await
        .unwrap();
    assert!(result.expect("stopped before stale recovery").unwrap());
    assert!(
        elapsed >= Duration::from_secs(48),
        "gave up after {elapsed:?}"
    );
    let job = queue.job(id).await.unwrap().unwrap();
    assert_eq!(job.state, JobState::NeedsReview);
    assert!(job.error.unwrap().contains("could not report in"));
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_heartbeat_that_hangs_stops_the_job_before_another_worker_may_take_it() {
    let mut queue = fresh(QueueOptions {
        heartbeat_interval: Duration::from_millis(30),
        // The least stale time, a minute, so the run stops two heartbeats before it.
        stale_minutes: 1,
        ..quick()
    })
    .await;
    let finished = Arc::new(AtomicUsize::new(0));
    {
        let finished = finished.clone();
        queue.handle("Long", move |_| {
            let finished = finished.clone();
            async move {
                tokio::time::sleep(Duration::from_secs(90)).await;
                finished.fetch_add(1, Ordering::SeqCst);
                Ok::<(), String>(())
            }
        });
    }
    let id = queue
        .enqueue("Long", serde_json::Value::Null)
        .await
        .unwrap();
    let queue = Arc::new(queue);
    let run = {
        let queue = queue.clone();
        tokio::spawn(async move { queue.run_one().await.unwrap() })
    };
    until(async || state(&queue, id).await == JobState::Running).await;
    // The row locked elsewhere, so each heartbeat waits, as on a database that hangs.
    let mut holder = queue.pool().begin().await.unwrap();
    sqlx::query("SELECT 1 FROM axa_queue WHERE id = $1 FOR UPDATE")
        .bind(id)
        .execute(&mut *holder)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_secs(62)).await;
    assert_eq!(
        finished.load(Ordering::SeqCst),
        0,
        "the job ran on while its heartbeat hung"
    );
    holder.rollback().await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), run)
        .await
        .expect("the run stopped once it could mark the job")
        .unwrap();
    let info = queue.job(id).await.unwrap().unwrap();
    assert_eq!(info.state, JobState::NeedsReview);
    assert!(info.error.unwrap().contains("could not report in"));
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_run_that_loses_its_claim_is_stopped_and_waits_for_review() {
    let mut queue = fresh(QueueOptions {
        heartbeat_interval: Duration::from_millis(30),
        ..quick()
    })
    .await;
    let finished = Arc::new(AtomicUsize::new(0));
    {
        let finished = finished.clone();
        queue.handle("Long", move |_| {
            let finished = finished.clone();
            async move {
                tokio::time::sleep(Duration::from_millis(800)).await;
                finished.fetch_add(1, Ordering::SeqCst);
                Ok::<(), String>(())
            }
        });
    }
    let id = queue
        .enqueue("Long", serde_json::Value::Null)
        .await
        .unwrap();
    let queue = Arc::new(queue);
    let run = {
        let queue = queue.clone();
        tokio::spawn(async move { queue.run_one().await.unwrap() })
    };
    until(async || state(&queue, id).await == JobState::Running).await;
    // Another worker took it over, as after a long outage.
    sqlx::query("UPDATE axa_queue SET attempts = attempts + 1, updated_at = now()")
        .execute(queue.pool())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_millis(500), run)
        .await
        .expect("the run stopped at its next report")
        .unwrap();
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert_eq!(
        finished.load(Ordering::SeqCst),
        0,
        "the job itself was stopped"
    );
    let info = queue.job(id).await.unwrap().unwrap();
    assert_eq!(info.state, JobState::NeedsReview);
    assert!(info.error.unwrap().contains("took its claim"));
    // Nothing retries it by itself.
    sqlx::query("UPDATE axa_queue SET updated_at = now() - interval '2 hours'")
        .execute(queue.pool())
        .await
        .unwrap();
    assert_eq!(queue.requeue_stale().await.unwrap(), 0);
    assert_eq!(queue.purge_finished().await.unwrap(), 0);
    assert!(!queue.run_one().await.unwrap());
    assert_eq!(queue.counts().await.unwrap().needs_review, 1);
    // A person releases it, and the act is kept.
    assert!(retry(&queue, id).await);
    assert_eq!(state(&queue, id).await, JobState::Queued);
    assert_eq!(queue.acts(id).await.unwrap()[0].kind, ActKind::Released);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_run_that_finishes_after_losing_its_claim_waits_for_review() {
    for retry in [false, true] {
        let mut queue = fresh(QueueOptions {
            max_attempts: 2,
            ..quick()
        })
        .await;
        let pool = queue.pool().clone();
        queue.handle("Quick", move |_| {
            let pool = pool.clone();
            async move {
                // Lose the claim inside the handler, before the first result write.
                // A job already queued looks like our retry, but we have not yet
                // made a write whose outcome could be uncertain (WRK-47).
                if retry {
                    sqlx::query("UPDATE axa_queue SET status = 'queued', started_at = NULL")
                        .execute(&pool)
                        .await
                        .unwrap();
                    Err("try again")
                } else {
                    sqlx::query("UPDATE axa_queue SET attempts = attempts + 1")
                        .execute(&pool)
                        .await
                        .unwrap();
                    Ok(())
                }
            }
        });
        let id = queue
            .enqueue("Quick", serde_json::Value::Null)
            .await
            .unwrap();
        assert_one_run(&queue).await;
        assert_eq!(state(&queue, id).await, JobState::NeedsReview);
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_job_has_no_time_limit_unless_it_is_given_one() {
    let mut queue = fresh(quick()).await;
    queue.handle("Sleep", |millis: serde_json::Value| async move {
        tokio::time::sleep(Duration::from_millis(millis.as_u64().unwrap())).await;
        Ok::<(), String>(())
    });
    let unlimited = queue
        .enqueue("Sleep", serde_json::json!(1_500_i32))
        .await
        .unwrap();
    assert!(queue.run_one().await.unwrap());
    let info = queue.job(unlimited).await.unwrap().unwrap();
    assert_eq!((info.state, info.timeout), (JobState::Completed, None));

    let limited = queue
        .enqueue_job(
            &NewJob::new("Sleep", serde_json::json!(5_000_i32)).timeout(Duration::from_millis(200)),
        )
        .await
        .unwrap();
    let started = Instant::now();
    assert!(queue.run_one().await.unwrap());
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "stopped at its limit"
    );
    let info = queue.job(limited).await.unwrap().unwrap();
    assert_eq!(info.state, JobState::Failed);
    assert_eq!(info.timeout, Some(Duration::from_millis(200)));
    assert_eq!(
        info.error.as_deref(),
        Some("worker error: timed out after 0.2s")
    );
}

async fn archived(pool: &PgPool, name: &str) -> Option<bool> {
    sqlx::query_scalar("SELECT archived_at IS NOT NULL FROM axa_schedule WHERE name = $1")
        .bind(name)
        .fetch_optional(pool)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_schedule_gone_from_code_is_archived_kept_and_restored_when_it_returns() {
    let mut old = fresh(quick()).await;
    every(&mut old, "retired", Duration::from_secs(1));
    every(&mut old, "kept", Duration::from_secs(1));
    assert_eq!(old.tick_schedules().await.unwrap(), 2);
    let leftover =
        sqlx::query_scalar::<_, Uuid>("SELECT last_job FROM axa_schedule WHERE name = 'retired'")
            .fetch_one(old.pool())
            .await
            .unwrap();

    // A new release drops `retired`. While a process may still have it, it stays.
    let mut new = replica(quick()).await;
    every(&mut new, "kept", Duration::from_secs(1));
    assert_eq!(
        new.archive_schedules().await.unwrap(),
        0,
        "seen recently, so maybe still live"
    );
    // Once no process has seen it for `stale_minutes`, it is archived, once.
    sqlx::query("UPDATE axa_schedule SET seen_at = now() - interval '2 hours'")
        .execute(new.pool())
        .await
        .unwrap();
    new.tick_schedules().await.unwrap(); // `kept` is seen again
    assert_eq!(new.archive_schedules().await.unwrap(), 1);
    assert_eq!(new.archive_schedules().await.unwrap(), 0);
    assert_eq!(archived(new.pool(), "retired").await, Some(true));
    assert_eq!(archived(new.pool(), "kept").await, Some(false));

    // Archived, it queues nothing, its row stays, and its last job still runs.
    sqlx::query("UPDATE axa_schedule SET due_at = now() - interval '1 minute'")
        .execute(new.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE axa_queue SET status = 'completed' WHERE id <> $1")
        .bind(leftover)
        .execute(new.pool())
        .await
        .unwrap();
    assert_eq!(new.tick_schedules().await.unwrap(), 1, "only `kept`");
    assert_eq!(state(&new, leftover).await, JobState::Queued);
    let listed = new.schedules().await.unwrap();
    let retired = listed.iter().find(|s| s.name == "retired").unwrap();
    assert!(retired.archived_at.is_some());
    let kept = listed.iter().find(|s| s.name == "kept").unwrap();
    assert!(kept.archived_at.is_none());
    assert_eq!(retired.interval, Some(Duration::from_secs(1)));
    assert_eq!(retired.last_job, Some(leftover));
    assert_eq!(retired.last_state, Some(JobState::Queued));

    // It returns to code: the same row is restored, keeping its due time.
    let due_before = time_of(
        new.pool(),
        "SELECT due_at FROM axa_schedule WHERE name = 'retired'",
    )
    .await;
    let mut back = replica(quick()).await;
    every(&mut back, "retired", Duration::from_secs(1));
    back.tick_schedules().await.unwrap();
    assert_eq!(archived(back.pool(), "retired").await, Some(false));
    assert_eq!(
        count(
            back.pool(),
            "SELECT count(*) FROM axa_schedule WHERE name = 'retired'"
        )
        .await,
        1
    );
    let due_after = time_of(
        back.pool(),
        "SELECT due_at FROM axa_schedule WHERE name = 'retired'",
    )
    .await;
    // Its first time does not reset: the row keeps its place, and the time missed
    // while archived is skipped, as its last job is still queued.
    assert!(due_after > due_before);
    let last: Uuid = sqlx::query_scalar("SELECT last_job FROM axa_schedule WHERE name = 'retired'")
        .fetch_one(back.pool())
        .await
        .unwrap();
    assert_eq!(last, leftover);
}

// A person's acts.

/// A failed job, from a handler that always fails.
async fn failed_job(queue: &mut Queue) -> Uuid {
    queue.handle("Fails", |_| async { Err::<(), _>("down") });
    let id = queue
        .enqueue("Fails", serde_json::Value::Null)
        .await
        .unwrap();
    assert!(queue.run_one().await.unwrap());
    assert_eq!(state(queue, id).await, JobState::Failed);
    id
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn each_act_is_kept_with_who_and_why_and_a_refused_one_is_not() {
    let mut queue = fresh(quick()).await;
    let queued = queue
        .enqueue("Nobody", serde_json::Value::Null)
        .await
        .unwrap();
    let failed = failed_job(&mut queue).await;
    let review = queue
        .enqueue("Nobody", serde_json::Value::Null)
        .await
        .unwrap();
    sqlx::query("UPDATE axa_queue SET status = 'needs_review' WHERE id = $1")
        .bind(review)
        .execute(queue.pool())
        .await
        .unwrap();

    assert!(cancel(&queue, queued).await);
    assert!(retry(&queue, failed).await);
    assert!(retry(&queue, review).await);
    // Acts that do not apply change nothing and are not kept.
    assert!(!cancel(&queue, queued).await, "already cancelled");
    assert!(!retry(&queue, queued).await, "cancelled is final");
    assert!(!retry(&queue, failed).await, "it is queued, not failed");
    assert!(!cancel(&queue, Uuid::new_v4()).await, "no such job");
    assert_eq!(
        count(queue.pool(), "SELECT count(*) FROM axa_job_acts").await,
        3
    );

    for (id, kind, name, attempts) in [
        (queued, ActKind::Cancelled, "Nobody", 0_i32),
        (failed, ActKind::Retried, "Fails", 1_i32),
        (review, ActKind::Released, "Nobody", 0_i32),
    ] {
        let acts = queue.acts(id).await.unwrap();
        assert_eq!(acts.len(), 1, "{kind:?}");
        let act = &acts[0];
        assert_eq!(act.job_id, id);
        assert_eq!(act.kind, kind);
        assert_eq!(act.job_name, name);
        assert_eq!(act.attempts, attempts);
        assert_eq!(act.by, "ops:alice");
        assert!(act.reason.starts_with("test_"));
    }
    assert!(queue.acts(Uuid::new_v4()).await.unwrap().is_empty());
}

/// Even if the caller commits after an error, only the earlier job and its act change.
async fn rejected_changes(setup: &[&'static str], reason: &str) -> Vec<Result<bool, Error>> {
    let mut queue = fresh(quick()).await;
    let failed = failed_job(&mut queue).await;
    let review = queue
        .enqueue("Review", serde_json::Value::Null)
        .await
        .unwrap();
    sqlx::query("UPDATE axa_queue SET status = 'needs_review' WHERE id = $1")
        .bind(review)
        .execute(queue.pool())
        .await
        .unwrap();
    let queued = queue
        .enqueue("Later", serde_json::Value::Null)
        .await
        .unwrap();
    let first = queue
        .enqueue("First", serde_json::Value::Null)
        .await
        .unwrap();

    for sql in setup {
        sqlx::query(*sql).execute(queue.pool()).await.unwrap();
    }
    let mut tx = queue.pool().begin().await.unwrap();
    assert!(
        axa_postgres_job_queue::cancel(&mut tx, first, "ops", "first")
            .await
            .unwrap()
    );
    let mut results = Vec::new();
    for id in [failed, review, queued] {
        let result = if id == queued {
            axa_postgres_job_queue::cancel(&mut tx, id, "ops", reason).await
        } else {
            axa_postgres_job_queue::retry(&mut tx, id, "ops", reason).await
        };
        results.push(result);
    }
    // Preserve the earlier successful cancellation even when the caller handles the errors.
    tx.commit().await.unwrap();
    sqlx::query("DROP TRIGGER IF EXISTS interfere ON axa_queue")
        .execute(queue.pool())
        .await
        .unwrap();
    sqlx::query("DROP TRIGGER IF EXISTS interfere ON axa_job_acts")
        .execute(queue.pool())
        .await
        .unwrap();
    assert_eq!(state(&queue, first).await, JobState::Cancelled);
    assert_eq!(queue.acts(first).await.unwrap().len(), 1);
    for (id, before) in [
        (queued, JobState::Queued),
        (failed, JobState::Failed),
        (review, JobState::NeedsReview),
    ] {
        assert_eq!(state(&queue, id).await, before);
        assert!(queue.acts(id).await.unwrap().is_empty());
    }
    results
}

async fn inconsistent_act(triggers: &[&'static str]) {
    for result in rejected_changes(triggers, "requested").await {
        assert!(matches!(result, Err(Error::Job(_))), "{result:?}");
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_retry_must_grant_one_more_attempt() {
    let mut queue = fresh(quick()).await;
    let failed = failed_job(&mut queue).await;
    // Both writes succeed, but the audit trigger spends the extra try.
    sqlx::query(
        "CREATE OR REPLACE FUNCTION spend_retry() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN
                 UPDATE axa_queue SET max_attempts = attempts WHERE id = NEW.job_id;
                 RETURN NEW;
             END $$",
    )
    .execute(queue.pool())
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER spend_retry AFTER INSERT ON axa_job_acts
             FOR EACH ROW EXECUTE FUNCTION spend_retry()",
    )
    .execute(queue.pool())
    .await
    .unwrap();
    let mut tx = queue.pool().begin().await.unwrap();
    let result = axa_postgres_job_queue::retry(&mut tx, failed, "ops", "again").await;
    tx.commit().await.unwrap();
    assert!(matches!(result, Err(Error::Job(_))), "{result:?}");
    assert_eq!(state(&queue, failed).await, JobState::Failed);
    assert!(queue.acts(failed).await.unwrap().is_empty());
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn an_act_cannot_describe_an_unchanged_job() {
    inconsistent_act(&[
        "CREATE OR REPLACE FUNCTION change_operator_write() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN IF OLD.name = 'First' THEN RETURN NEW; END IF; RETURN OLD; END $$",
        "CREATE TRIGGER interfere BEFORE UPDATE ON axa_queue
             FOR EACH ROW EXECUTE FUNCTION change_operator_write()",
    ])
    .await;
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_skipped_job_change_fails_an_applicable_act() {
    inconsistent_act(&[
        "CREATE OR REPLACE FUNCTION change_operator_write() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN IF OLD.name = 'First' THEN RETURN NEW; END IF; RETURN NULL; END $$",
        "CREATE TRIGGER interfere BEFORE UPDATE ON axa_queue
             FOR EACH ROW EXECUTE FUNCTION change_operator_write()",
    ])
    .await;
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn an_act_cannot_record_a_different_reason() {
    inconsistent_act(&[
        "CREATE OR REPLACE FUNCTION change_operator_write() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN IF NEW.reason = 'requested' THEN NEW.reason := 'changed'; END IF; RETURN NEW; END $$",
        "CREATE TRIGGER interfere BEFORE INSERT ON axa_job_acts
             FOR EACH ROW EXECUTE FUNCTION change_operator_write()",
    ]).await;
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_refused_act_rolls_back_only_its_job_change() {
    // A duplicate here is an audit write failure, unrelated to an active job key.
    let setup = ["CREATE UNIQUE INDEX refuse_reason ON axa_job_acts (reason)"];
    for result in rejected_changes(&setup, "first").await {
        assert!(
            matches!(&result, Err(Error::Database(sqlx::Error::Database(error)))
            if error.is_unique_violation()),
            "{result:?}"
        );
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_skipped_act_cannot_leave_an_unrecorded_change() {
    let mut queue = fresh(quick()).await;
    let failed = failed_job(&mut queue).await;
    let queued = queue
        .enqueue("Later", serde_json::Value::Null)
        .await
        .unwrap();
    sqlx::query(
        "CREATE OR REPLACE FUNCTION skip_test_act() RETURNS trigger LANGUAGE plpgsql AS $$
                 BEGIN RETURN NULL; END $$",
    )
    .execute(queue.pool())
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER skip_act BEFORE INSERT ON axa_job_acts
                 FOR EACH ROW EXECUTE FUNCTION skip_test_act()",
    )
    .execute(queue.pool())
    .await
    .unwrap();
    let mut tx = queue.pool().begin().await.unwrap();
    let cancelled = axa_postgres_job_queue::cancel(&mut tx, queued, "ops", "duplicate").await;
    let retried = axa_postgres_job_queue::retry(&mut tx, failed, "ops", "again").await;
    tx.commit().await.unwrap();
    assert_eq!(state(&queue, queued).await, JobState::Queued);
    assert_eq!(state(&queue, failed).await, JobState::Failed);
    assert!(cancelled.is_err() && retried.is_err());
    for id in [queued, failed] {
        assert!(queue.acts(id).await.unwrap().is_empty());
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn an_act_commits_with_its_change_and_the_callers_audit() {
    let queue = fresh(quick()).await;
    sqlx::query("CREATE TABLE IF NOT EXISTS service_audit (job UUID NOT NULL)")
        .execute(queue.pool())
        .await
        .unwrap();
    let id = queue
        .enqueue("Nobody", serde_json::Value::Null)
        .await
        .unwrap();
    let audits = async |id: Uuid| -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM service_audit WHERE job = $1")
            .bind(id)
            .fetch_one(queue.pool())
            .await
            .unwrap()
    };

    // Rolled back: the job, its act, and the service's audit row all go.
    let mut transaction = queue.pool().begin().await.unwrap();
    assert!(
        axa_postgres_job_queue::cancel(&mut transaction, id, "ops:alice", "duplicate")
            .await
            .unwrap()
    );
    sqlx::query("INSERT INTO service_audit (job) VALUES ($1)")
        .bind(id)
        .execute(&mut *transaction)
        .await
        .unwrap();
    transaction.rollback().await.unwrap();
    assert_eq!(state(&queue, id).await, JobState::Queued);
    assert!(queue.acts(id).await.unwrap().is_empty());
    assert_eq!(audits(id).await, 0);

    // Committed: all three stand.
    let mut transaction = queue.pool().begin().await.unwrap();
    assert!(
        axa_postgres_job_queue::cancel(&mut transaction, id, "ops:alice", "duplicate")
            .await
            .unwrap()
    );
    sqlx::query("INSERT INTO service_audit (job) VALUES ($1)")
        .bind(id)
        .execute(&mut *transaction)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    assert_eq!(state(&queue, id).await, JobState::Cancelled);
    assert_eq!(queue.acts(id).await.unwrap().len(), 1);
    assert_eq!(audits(id).await, 1);
    sqlx::query("DROP TABLE service_audit")
        .execute(queue.pool())
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn an_act_needs_a_short_code_for_who_and_why() {
    let queue = fresh(quick()).await;
    let id = queue
        .enqueue("Nobody", serde_json::Value::Null)
        .await
        .unwrap();
    let long = "x".repeat(201);
    for (by, reason, what) in [
        ("", "duplicate", "by"),
        ("ops:alice", "", "reason"),
        ("ops:alice", long.as_str(), "reason"),
        ("ops\nalice", "duplicate", "by"),
        ("ops:alice", "two\nlines", "reason"),
    ] {
        let mut transaction = queue.pool().begin().await.unwrap();
        let error = axa_postgres_job_queue::cancel(&mut transaction, id, by, reason)
            .await
            .unwrap_err();
        assert!(
            matches!(error, Error::NotACode { what: w } if w == what),
            "{error}"
        );
        let error = axa_postgres_job_queue::retry(&mut transaction, id, by, reason)
            .await
            .unwrap_err();
        assert!(matches!(error, Error::NotACode { .. }), "{error}");
        transaction.commit().await.unwrap();
    }
    assert_eq!(state(&queue, id).await, JobState::Queued);
    assert!(queue.acts(id).await.unwrap().is_empty());
    // The table refuses one written by hand too.
    let by_hand = sqlx::query(
        "INSERT INTO axa_job_acts (job_id, job_name, act, attempts, by, reason)
         VALUES ($1, 'Nobody', 'cancelled', 0, 'ops:alice', $2)",
    )
    .bind(id)
    .bind("two\nlines")
    .execute(queue.pool())
    .await;
    assert!(by_hand.is_err());
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn the_acts_table_refuses_every_change() {
    let queue = fresh(quick()).await;
    let id = queue
        .enqueue("Nobody", serde_json::Value::Null)
        .await
        .unwrap();
    assert!(cancel(&queue, id).await);
    let changes = [
        "UPDATE axa_job_acts SET reason = 'changed'",
        "DELETE FROM axa_job_acts",
        "TRUNCATE axa_job_acts",
    ];
    // Whoever sends them, and with triggers for replication turned off too.
    for role in ["origin", "replica"] {
        let mut connection = queue.pool().acquire().await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SET session_replication_role = {role}"
        )))
        .execute(&mut *connection)
        .await
        .unwrap();
        for change in changes {
            let error = sqlx::query(change)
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
    let acts = queue.acts(id).await.unwrap();
    assert_eq!(acts.len(), 1);
    assert_eq!(acts[0].reason, "test_cancel");
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn acts_are_kept_when_their_job_is_swept() {
    let queue = fresh(quick()).await;
    let id = queue
        .enqueue("Nobody", serde_json::Value::Null)
        .await
        .unwrap();
    assert!(cancel(&queue, id).await);
    sqlx::query("UPDATE axa_queue SET updated_at = now() - interval '30 days'")
        .execute(queue.pool())
        .await
        .unwrap();
    assert_eq!(queue.purge_finished().await.unwrap(), 1);
    assert!(queue.job(id).await.unwrap().is_none());
    let acts = queue.acts(id).await.unwrap();
    assert_eq!(acts.len(), 1);
    assert_eq!(
        (acts[0].kind, acts[0].job_name.as_str()),
        (ActKind::Cancelled, "Nobody")
    );
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_missing_or_turned_off_acts_trigger_stops_the_queue() {
    let queue = fresh(quick()).await;
    let setup = async || {
        for statement in SETUP_STATEMENTS {
            sqlx::query(statement).execute(queue.pool()).await.unwrap();
        }
    };
    assert!(Queue::connect_existing(&uri(), quick()).await.is_ok());
    for change in [
        "ALTER TABLE axa_job_acts DISABLE TRIGGER axa_job_acts_refuse",
        // On, but not always: `session_replication_role` could turn it off.
        "ALTER TABLE axa_job_acts ENABLE TRIGGER axa_job_acts_refuse_truncate",
        "DROP TRIGGER axa_job_acts_refuse ON axa_job_acts",
        "DROP TABLE axa_job_acts",
    ] {
        sqlx::query(change).execute(queue.pool()).await.unwrap();
        let error = Queue::connect_existing(&uri(), quick())
            .await
            .expect_err(change)
            .to_string();
        assert!(error.contains("axa_job_acts"), "{change}: {error}");
        setup().await;
        assert!(Queue::connect_existing(&uri(), quick()).await.is_ok());
    }
    // `connect` makes them.
    sqlx::query("DROP TABLE axa_job_acts")
        .execute(queue.pool())
        .await
        .unwrap();
    assert!(Queue::connect(&uri(), quick()).await.is_ok());
    assert!(Queue::connect_existing(&uri(), quick()).await.is_ok());
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_closed_pool_fails_its_ping() {
    let queue = fresh(quick()).await;
    queue.ping().await.unwrap();
    queue.pool().close().await;
    assert!(queue.ping().await.is_err());
}

/// Make job `id` look like one a worker took two hours ago and then died.
async fn abandon(queue: &Queue, id: Uuid, attempts: i32) {
    sqlx::query(
        "UPDATE axa_queue SET status = 'running', attempts = $1,
            started_at = now() - interval '2 hours', updated_at = now() - interval '2 hours'
         WHERE id = $2",
    )
    .bind(attempts)
    .bind(id)
    .execute(queue.pool())
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_lost_job_waits_for_review_unless_it_is_safe_to_repeat() {
    let queue = fresh(quick()).await;
    let job = || NewJob::new("Stale", serde_json::Value::Null).max_attempts(Some(3_i32));
    let plain = queue.enqueue_job(&job()).await.unwrap();
    let repeatable = queue.enqueue_job(&job().safe_to_repeat()).await.unwrap();
    // A key takes another statement, which has to keep the declaration too.
    let keyed = queue.enqueue_job(&job().unique("plain")).await.unwrap();
    let keyed_repeatable = queue
        .enqueue_job(&job().unique("repeatable").safe_to_repeat())
        .await
        .unwrap();
    for id in [plain, repeatable, keyed, keyed_repeatable] {
        abandon(&queue, id, 1).await;
    }
    assert_eq!(queue.requeue_stale().await.unwrap(), 2);
    for id in [plain, keyed] {
        assert_eq!(state(&queue, id).await, JobState::NeedsReview);
        let info = queue.job(id).await.unwrap().unwrap();
        assert_eq!(info.error.as_deref(), Some("abandoned by its worker"));
    }
    for id in [repeatable, keyed_repeatable] {
        assert_eq!(state(&queue, id).await, JobState::Queued);
    }
    assert_eq!(queue.requeue_stale().await.unwrap(), 0);
    assert_eq!(state(&queue, plain).await, JobState::NeedsReview);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_stale_job_with_tries_left_is_queued_again_and_one_without_fails() {
    let queue = fresh(quick()).await;
    let left = queue
        .enqueue_job(
            &NewJob::new("Stale", serde_json::Value::Null)
                .max_attempts(Some(3_i32))
                .safe_to_repeat(),
        )
        .await
        .unwrap();
    let spent = queue
        .enqueue_job(
            &NewJob::new("Stale", serde_json::Value::Null)
                .max_attempts(Some(1_i32))
                .safe_to_repeat(),
        )
        .await
        .unwrap();
    abandon(&queue, left, 1).await;
    abandon(&queue, spent, 1).await;
    assert_eq!(queue.requeue_stale().await.unwrap(), 1);
    assert_eq!(state(&queue, left).await, JobState::Queued);
    assert_eq!(state(&queue, spent).await, JobState::Failed);
    assert_eq!(queue.requeue_stale().await.unwrap(), 0);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_skipped_stale_recovery_reports_zero_and_recovers_on_a_later_pass() {
    for setup in [
        [
            "CREATE OR REPLACE FUNCTION keep_stale() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN RETURN OLD; END $$",
            "CREATE TRIGGER keep_stale BEFORE UPDATE ON axa_queue
             FOR EACH ROW WHEN (OLD.status = 'running' AND OLD.name = 'Held')
             EXECUTE FUNCTION keep_stale()",
        ],
        [
            "CREATE OR REPLACE FUNCTION keep_stale() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN RETURN NULL; END $$",
            "CREATE TRIGGER keep_stale BEFORE UPDATE ON axa_queue
             FOR EACH ROW WHEN (OLD.status = 'running' AND OLD.name = 'Held')
             EXECUTE FUNCTION keep_stale()",
        ],
        [
            "CREATE OR REPLACE FUNCTION keep_stale() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN
                 UPDATE axa_queue
                 SET status = OLD.status, started_at = OLD.started_at, error = OLD.error
                 WHERE id = OLD.id;
                 RETURN NULL;
             END $$",
            "CREATE TRIGGER keep_stale AFTER UPDATE ON axa_queue
             FOR EACH ROW WHEN (OLD.status = 'running' AND OLD.name = 'Held' AND NEW.status <> 'running')
             EXECUTE FUNCTION keep_stale()",
        ],
    ] {
        let queue = fresh(quick()).await;
        let left = queue
            .enqueue_job(
                &NewJob::new("Held", serde_json::Value::Null)
                    .max_attempts(Some(3_i32))
                    .safe_to_repeat(),
            )
            .await
            .unwrap();
        let spent = queue
            .enqueue_job(
                &NewJob::new("Held", serde_json::Value::Null)
                    .max_attempts(Some(1_i32))
                    .safe_to_repeat(),
            )
            .await
            .unwrap();
        let review = queue
            .enqueue_job(&NewJob::new("Held", serde_json::Value::Null).max_attempts(Some(3_i32)))
            .await
            .unwrap();
        let healthy = queue
            .enqueue_job(
                &NewJob::new("Free", serde_json::Value::Null)
                    .max_attempts(Some(3_i32))
                    .safe_to_repeat(),
            )
            .await
            .unwrap();
        for id in [left, spent, review, healthy] {
            abandon(&queue, id, 1).await;
        }
        for sql in setup {
            sqlx::query(sql).execute(queue.pool()).await.unwrap();
        }
        assert_eq!(queue.requeue_stale().await.unwrap(), 1);
        assert_eq!(state(&queue, healthy).await, JobState::Queued);
        for id in [left, spent, review] {
            let job = queue.job(id).await.unwrap().unwrap();
            assert_eq!(job.state, JobState::Running);
            assert!(job.error.is_none());
        }
        assert_eq!(queue.requeue_stale().await.unwrap(), 0);
        for sql in [
            "DROP TRIGGER keep_stale ON axa_queue",
            "DROP FUNCTION keep_stale()",
        ] {
            sqlx::query(sql).execute(queue.pool()).await.unwrap();
        }
        assert_eq!(queue.requeue_stale().await.unwrap(), 1);
        let requeued = queue.job(left).await.unwrap().unwrap();
        assert_eq!(requeued.state, JobState::Queued);
        assert!(requeued.started_at.is_none());
        let failed = queue.job(spent).await.unwrap().unwrap();
        assert_eq!(failed.state, JobState::Failed);
        assert_eq!(failed.error.as_deref(), Some("abandoned by its worker"));
        let needs_review = queue.job(review).await.unwrap().unwrap();
        assert_eq!(needs_review.state, JobState::NeedsReview);
        assert_eq!(
            needs_review.error.as_deref(),
            Some("abandoned by its worker")
        );
        assert_eq!(queue.requeue_stale().await.unwrap(), 0);
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_skipped_schedule_archive_reports_zero_and_archives_on_a_later_pass() {
    let mut first = fresh(quick()).await;
    every(&mut first, "retired", Duration::from_hours(1));
    assert_eq!(first.tick_schedules().await.unwrap(), 1);
    sqlx::query(
        "UPDATE axa_schedule SET seen_at = now() - interval '2 hours' WHERE name = 'retired'",
    )
    .execute(first.pool())
    .await
    .unwrap();
    let second = replica(quick()).await;
    for sql in [
        "CREATE OR REPLACE FUNCTION keep_unarchived() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN RETURN OLD; END $$",
        "CREATE TRIGGER keep_unarchived BEFORE UPDATE ON axa_schedule
         FOR EACH ROW WHEN (NEW.archived_at IS NOT NULL)
         EXECUTE FUNCTION keep_unarchived()",
    ] {
        sqlx::query(sql).execute(second.pool()).await.unwrap();
    }
    assert_eq!(second.archive_schedules().await.unwrap(), 0);
    assert!(second.schedules().await.unwrap()[0].archived_at.is_none());
    for sql in [
        "DROP TRIGGER keep_unarchived ON axa_schedule",
        "DROP FUNCTION keep_unarchived()",
    ] {
        sqlx::query(sql).execute(second.pool()).await.unwrap();
    }
    assert_eq!(second.archive_schedules().await.unwrap(), 1);
    assert!(second.schedules().await.unwrap()[0].archived_at.is_some());
    assert_eq!(second.archive_schedules().await.unwrap(), 0);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_queue_starting_recovers_a_job_a_dead_worker_left() {
    let mut queue = fresh(quick()).await;
    let gauge = Gauge::default();
    queue.handle("Stale", gauge.handler(0));
    let id = queue
        .enqueue_job(
            &NewJob::new("Stale", serde_json::Value::Null)
                .max_attempts(Some(3_i32))
                .safe_to_repeat(),
        )
        .await
        .unwrap();
    abandon(&queue, id, 1).await;
    let (queue, stop, run) = start(queue);
    until(async || state(&queue, id).await == JobState::Completed).await;
    stop.send(true).unwrap();
    run.await.unwrap();
    assert_eq!(gauge.done(), 1);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_table_from_before_the_declaration_gains_it_and_its_jobs_wait_for_review() {
    let queue = fresh(quick()).await;
    let old = queue
        .enqueue("Stale", serde_json::Value::Null)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE axa_queue DROP COLUMN safe_to_repeat")
        .execute(queue.pool())
        .await
        .unwrap();
    assert!(Queue::connect_existing(&uri(), quick()).await.is_err());
    // Twice, as every boot runs it.
    for _ in 0_i32..2_i32 {
        Queue::connect(&uri(), quick()).await.unwrap();
    }
    assert!(Queue::connect_existing(&uri(), quick()).await.is_ok());
    // A job queued before the column did not say it was safe to repeat.
    abandon(&queue, old, 1).await;
    assert_eq!(queue.requeue_stale().await.unwrap(), 0);
    assert_eq!(state(&queue, old).await, JobState::NeedsReview);
}

/// A tenant and the arguments, as a handler that takes a tenant saw them.
type Seen = (Option<String>, serde_json::Value);

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_job_carries_its_tenant_to_a_handler_that_takes_one() {
    let mut queue = fresh(quick()).await;
    let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
    let record = Arc::clone(&seen);
    queue.handle_with_tenant("Tenanted", move |tenant, args| {
        record.lock().unwrap().push((tenant, args));
        async { Ok::<(), String>(()) }
    });
    queue.handle("Plain", |_args| async { Ok::<(), String>(()) });

    let job = NewJob::new("Tenanted", serde_json::json!({ "id": 7_i32 })).tenant("acme");
    assert_eq!(job.tenant_id(), Some("acme"));
    let acme = queue.enqueue_job(&job).await.unwrap();
    let none = queue
        .enqueue("Tenanted", serde_json::json!({ "id": 8_i32 }))
        .await
        .unwrap();
    let plain = queue
        .enqueue_job(&NewJob::new("Plain", serde_json::Value::Null).tenant("acme"))
        .await
        .unwrap();
    assert_eq!(
        queue.job(acme).await.unwrap().unwrap().tenant.as_deref(),
        Some("acme")
    );
    assert_eq!(queue.job(none).await.unwrap().unwrap().tenant, None);

    while queue.run_one().await.unwrap() {}
    let mut seen = seen.lock().unwrap().clone();
    seen.sort_by_key(|(_, args)| args["id"].as_i64());
    assert_eq!(
        seen,
        vec![
            (Some("acme".to_string()), serde_json::json!({ "id": 7_i32 })),
            (None, serde_json::json!({ "id": 8_i32 })),
        ]
    );
    // A handler that takes no tenant never runs a tenant's job.
    let plain = queue.job(plain).await.unwrap().unwrap();
    assert_eq!(plain.state, JobState::Failed);
    assert!(
        plain.error.unwrap().contains("handle_with_tenant"),
        "the failure says what to do"
    );
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_tenant_that_is_not_a_tenant_id_is_refused() {
    let queue = fresh(quick()).await;
    for bad in [
        "",
        "Acme",
        "-acme",
        "acme-",
        "acme corp",
        "acme'--",
        &"a".repeat(64),
    ] {
        let job = NewJob::new("Tenanted", serde_json::Value::Null).tenant(bad);
        assert!(
            matches!(queue.enqueue_job(&job).await, Err(Error::NotATenant)),
            "{bad:?}"
        );
    }
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM axa_queue")
        .fetch_one(queue.pool())
        .await
        .unwrap();
    assert_eq!(count, 0, "nothing was written");
    // The table holds to the same rule, whatever writes to it.
    let direct = sqlx::query(
        "INSERT INTO axa_queue (id, name, args, tenant) VALUES ($1, 'x', 'null', 'Acme')",
    )
    .bind(Uuid::new_v4())
    .execute(queue.pool())
    .await;
    assert!(direct.is_err());
}

// Unique keys.

async fn set_status(queue: &Queue, id: Uuid, status: &str) {
    sqlx::query("UPDATE axa_queue SET status = $2 WHERE id = $1")
        .bind(id)
        .bind(status)
        .execute(queue.pool())
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_job_with_a_key_is_queued_once_while_it_is_queued_or_running() {
    let queue = fresh(quick()).await;
    let job = |id: i64| NewJob::new("Sync", serde_json::json!({ "id": id })).unique("sync:42");
    assert_eq!(job(1).unique_key(), Some("sync:42"));
    let first = queue.enqueue_job(&job(1)).await.unwrap();
    assert_eq!(queue.enqueue_job(&job(2)).await.unwrap(), first);
    set_status(&queue, first, "running").await;
    assert_eq!(queue.enqueue_job(&job(3)).await.unwrap(), first);
    assert_eq!(
        queue
            .job(first)
            .await
            .unwrap()
            .unwrap()
            .unique_key
            .as_deref(),
        Some("sync:42")
    );
    let args: serde_json::Value = sqlx::query_scalar("SELECT args FROM axa_queue WHERE id = $1")
        .bind(first)
        .fetch_one(queue.pool())
        .await
        .unwrap();
    assert_eq!(
        args,
        serde_json::json!({ "id": 1_i32 }),
        "the first job's arguments stand"
    );

    // Another tenant, another name, or another key is another job, and so is one
    // with no key.
    let others = [
        job(4).tenant("acme"),
        NewJob::new("Other", serde_json::Value::Null).unique("sync:42"),
        NewJob::new("Sync", serde_json::Value::Null).unique("sync:43"),
        NewJob::new("Sync", serde_json::Value::Null),
        NewJob::new("Sync", serde_json::Value::Null),
    ];
    let mut ids = HashSet::from([first]);
    for other in &others {
        assert!(
            ids.insert(queue.enqueue_job(other).await.unwrap()),
            "{other:?}"
        );
    }
    assert_eq!(queue.enqueue_job(&job(5).tenant("acme")).await.unwrap(), {
        let acme: Uuid = sqlx::query_scalar("SELECT id FROM axa_queue WHERE tenant = 'acme'")
            .fetch_one(queue.pool())
            .await
            .unwrap();
        acme
    });

    // Once the job is done in any way, the key is free again.
    let mut last = first;
    for status in ["completed", "failed", "cancelled", "needs_review"] {
        set_status(&queue, last, status).await;
        let next = queue.enqueue_job(&job(6)).await.unwrap();
        assert_ne!(next, last, "free after {status}");
        last = next;
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_key_holds_against_a_job_in_a_transaction_not_yet_committed() {
    let queue = Arc::new(fresh(quick()).await);
    let job = || NewJob::new("Sync", serde_json::Value::Null).unique("sync:7");
    for commit in [true, false] {
        sqlx::query("DELETE FROM axa_queue")
            .execute(queue.pool())
            .await
            .unwrap();
        let mut transaction = queue.pool().begin().await.unwrap();
        let held = axa_postgres_job_queue::enqueue_on(&mut *transaction, &job())
            .await
            .unwrap();
        let other = {
            let queue = Arc::clone(&queue);
            tokio::spawn(async move { queue.enqueue_job(&job()).await.unwrap() })
        };
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            !other.is_finished(),
            "the second enqueue waits for the first"
        );
        if commit {
            transaction.commit().await.unwrap();
            assert_eq!(other.await.unwrap(), held, "and then finds its job");
        } else {
            transaction.rollback().await.unwrap();
            assert_ne!(other.await.unwrap(), held, "or queues its own");
        }
        assert_eq!(
            count(queue.pool(), "SELECT count(*) FROM axa_queue").await,
            1
        );
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_retry_reports_a_conflict_unrelated_to_its_key() {
    let queue = fresh(quick()).await;
    let job = |key| NewJob::new("Sync", serde_json::Value::Null).unique(key);
    let failed = queue.enqueue_job(&job("first")).await.unwrap();
    set_status(&queue, failed, "failed").await;
    let queued = queue.enqueue_job(&job("other")).await.unwrap();

    // The key is free. A separate constraint refuses the change of status.
    let mut tx = queue.pool().begin().await.unwrap();
    sqlx::query("CREATE UNIQUE INDEX one_per_status ON axa_queue (status)")
        .execute(&mut *tx)
        .await
        .unwrap();
    let result = axa_postgres_job_queue::retry(&mut tx, failed, "ops", "again").await;
    assert!(
        matches!(&result, Err(Error::Database(sqlx::Error::Database(error)))
            if error.is_unique_violation()),
        "{result:?}"
    );
    assert!(
        axa_postgres_job_queue::cancel(&mut tx, queued, "ops", "stop")
            .await
            .unwrap()
    );
    tx.rollback().await.unwrap();
    assert_eq!(state(&queue, failed).await, JobState::Failed);
    assert!(queue.acts(failed).await.unwrap().is_empty());
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_failed_job_is_not_retried_while_another_of_its_key_is_queued() {
    let queue = fresh(quick()).await;
    let job = || NewJob::new("Sync", serde_json::Value::Null).unique("sync:9");
    let failed = queue.enqueue_job(&job()).await.unwrap();
    set_status(&queue, failed, "failed").await;
    let queued = queue.enqueue_job(&job()).await.unwrap();
    assert!(!retry(&queue, failed).await, "another of its key is queued");
    assert_eq!(state(&queue, failed).await, JobState::Failed);
    assert!(
        queue.acts(failed).await.unwrap().is_empty(),
        "and no act is kept"
    );
    set_status(&queue, queued, "completed").await;
    assert!(
        retry(&queue, failed).await,
        "and once it is done, it may be"
    );
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_key_that_is_not_a_code_is_refused() {
    let queue = fresh(quick()).await;
    for bad in [String::new(), "a\nb".to_string(), "k".repeat(201)] {
        let job = NewJob::new("Sync", serde_json::Value::Null).unique(bad.clone());
        assert!(
            matches!(
                queue.enqueue_job(&job).await,
                Err(Error::NotACode { what: "unique key" })
            ),
            "{bad:?}"
        );
    }
    assert_eq!(
        count(queue.pool(), "SELECT count(*) FROM axa_queue").await,
        0
    );
    let direct = sqlx::query(
        "INSERT INTO axa_queue (id, name, args, unique_key) VALUES ($1, 'x', 'null', '')",
    )
    .bind(Uuid::new_v4())
    .execute(queue.pool())
    .await;
    assert!(direct.is_err(), "the table refuses it too");
    // And a queue without the key's index is stopped at boot.
    sqlx::query("DROP INDEX axa_queue_unique")
        .execute(queue.pool())
        .await
        .unwrap();
    assert!(Queue::connect_existing(&uri(), quick()).await.is_err());
}

// Cron schedules.

fn cron(queue: &mut Queue, name: &str, pattern: &str) {
    queue
        .schedule(
            Schedule::cron(
                name,
                pattern,
                NewJob::new("Tick", serde_json::json!({ "from": name })),
            )
            .unwrap(),
        )
        .unwrap();
}

async fn set_due(pool: &PgPool, name: &str, seconds_ago: f64) {
    sqlx::query(
        "UPDATE axa_schedule SET due_at = now() - make_interval(secs => $2) WHERE name = $1",
    )
    .bind(name)
    .bind(seconds_ago)
    .execute(pool)
    .await
    .unwrap();
}

/// The schedule's due time, and the database's now.
async fn due_and_now(pool: &PgPool, name: &str) -> (Timestamp, Timestamp) {
    let row = sqlx::query("SELECT due_at, now() AS now FROM axa_schedule WHERE name = $1")
        .bind(name)
        .fetch_one(pool)
        .await
        .unwrap();
    let time = |column| row.get::<jiff_sqlx::Timestamp, _>(column).to_jiff();
    (time("due_at"), time("now"))
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_cron_schedule_first_runs_at_its_patterns_next_time() {
    let mut queue = fresh(quick()).await;
    cron(&mut queue, "at-two", "0 2 * * *");
    assert_eq!(queue.tick_schedules().await.unwrap(), 0, "not due at boot");
    let (due, now) = due_and_now(queue.pool(), "at-two").await;
    assert!(due > now && due.duration_since(now) <= SignedDuration::from_hours(24));
    let due = TimeZone::UTC.to_datetime(due);
    assert_eq!(
        (due.hour(), due.minute(), due.second()),
        (2, 0, 0),
        "in UTC"
    );
    let info = queue.schedules().await.unwrap();
    assert_eq!(info[0].cron.as_deref(), Some("0 2 * * *"));
    assert_eq!(info[0].interval, None);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_cron_schedule_queues_once_for_missed_times_and_skips_while_busy() {
    let mut queue = fresh(quick()).await;
    cron(&mut queue, "secondly", "* * * * * *");
    queue.tick_schedules().await.unwrap();
    // That tick makes the row, and queues a job too if a second has passed since, which
    // would leave the schedule busy below. Start with none.
    sqlx::query("DELETE FROM axa_queue")
        .execute(queue.pool())
        .await
        .unwrap();
    // Every process was down for a week.
    set_due(queue.pool(), "secondly", 7.0 * 86_400.0).await;
    assert_eq!(
        queue.tick_schedules().await.unwrap(),
        1,
        "one job for them all"
    );
    let (due, now) = due_and_now(queue.pool(), "secondly").await;
    assert!(
        due > now - SignedDuration::from_secs(1),
        "the next is the pattern's after now"
    );
    assert_eq!(
        due.subsec_microsecond(),
        0_i32,
        "on the pattern's whole second"
    );
    // Due again while its job is still queued: skipped, and moved on.
    set_due(queue.pool(), "secondly", 1.0).await;
    assert_eq!(queue.tick_schedules().await.unwrap(), 0);
    assert_eq!(jobs_named(queue.pool(), "Tick").await, 1);
    let (due, now) = due_and_now(queue.pool(), "secondly").await;
    assert!(due > now - SignedDuration::from_secs(1));
    // Once it finished, the next due time queues again.
    sqlx::query("UPDATE axa_queue SET status = 'completed'")
        .execute(queue.pool())
        .await
        .unwrap();
    set_due(queue.pool(), "secondly", 1.0).await;
    assert_eq!(queue.tick_schedules().await.unwrap(), 1);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_changed_pattern_takes_its_next_time_from_the_new_one() {
    let hour = |due: Timestamp| TimeZone::UTC.to_datetime(due).hour();
    let mut queue = fresh(quick()).await;
    every(&mut queue, "nightly", Duration::from_hours(24));
    queue.tick_schedules().await.unwrap();
    let mut queue = replica(quick()).await;
    cron(&mut queue, "nightly", "0 2 * * *");
    queue.tick_schedules().await.unwrap();
    let (due, _) = due_and_now(queue.pool(), "nightly").await;
    assert_eq!(hour(due), 2, "from an interval to a pattern");
    let mut queue = replica(quick()).await;
    cron(&mut queue, "nightly", "0 3 * * *");
    queue.tick_schedules().await.unwrap();
    let (due, _) = due_and_now(queue.pool(), "nightly").await;
    assert_eq!(hour(due), 3, "from one pattern to another");
    let info = queue.schedules().await.unwrap();
    assert_eq!(info[0].cron.as_deref(), Some("0 3 * * *"));
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn replicas_ticking_a_cron_schedule_queue_each_due_time_once() {
    let mut replicas = Vec::new();
    replicas.push(fresh(quick()).await);
    for _ in 0_i32..5_i32 {
        replicas.push(replica(quick()).await);
    }
    for queue in &mut replicas {
        cron(queue, "race", "* * * * * *");
    }
    let pool = replicas[0].pool().clone();
    let replicas: Vec<_> = replicas.into_iter().map(Arc::new).collect();
    let ticks: Vec<_> = replicas
        .iter()
        .map(|queue| {
            let queue = queue.clone();
            tokio::spawn(async move {
                let end = tokio::time::Instant::now() + Duration::from_millis(4_500);
                let mut mine = 0;
                while tokio::time::Instant::now() < end {
                    mine += queue.tick_schedules().await.unwrap();
                    sqlx::query(
                        "UPDATE axa_queue SET status = 'completed' WHERE id IN (
                             SELECT id FROM axa_queue WHERE status <> 'completed'
                             ORDER BY id FOR UPDATE SKIP LOCKED)",
                    )
                    .execute(queue.pool())
                    .await
                    .unwrap();
                }
                mine
            })
        })
        .collect();
    let mut total = 0;
    for tick in ticks {
        total += tick.await.unwrap();
    }
    let jobs = jobs_named(&pool, "Tick").await;
    assert_eq!(i64::try_from(total).unwrap(), jobs);
    assert!(
        (3..=5).contains(&jobs),
        "one job a second for 4.5 seconds: {jobs}"
    );
}

/// The restart that used to fail: the pattern's last time passed while the service was
/// stopped, and then is long over.
#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_service_boots_with_a_cron_schedule_that_has_run_out() {
    let mut queue = fresh(quick()).await;
    // By the database's clock, as the queue goes by it and it may not be this machine's.
    let now: i64 =
        sqlx::query_scalar("SELECT (extract(epoch FROM clock_timestamp()) * 1000000)::bigint")
            .fetch_one(queue.pool())
            .await
            .unwrap();
    let target_ts = Timestamp::from_microsecond(now)
        .unwrap()
        .checked_add(SignedDuration::from_secs(2))
        .unwrap();
    let target = TimeZone::UTC.to_datetime(target_ts);
    let final_pattern = format!(
        "{} {} {} {} {} * {}",
        target.second(),
        target.minute(),
        target.hour(),
        target.day(),
        target.month(),
        target.year()
    );
    cron(&mut queue, "final", &final_pattern);
    assert_eq!(queue.tick_schedules().await.unwrap(), 0);
    tokio::time::sleep(Duration::from_millis(3_200)).await;

    let mut restarted = replica(quick()).await;
    cron(&mut restarted, "final", &final_pattern);
    cron(&mut restarted, "over", "0 0 9 1 4 * 2025");
    every(&mut restarted, "ongoing", Duration::from_secs(5));
    // The last time, missed while it was stopped, and the schedule beside them.
    assert_eq!(restarted.tick_schedules().await.unwrap(), 2);

    let mut again = replica(quick()).await;
    cron(&mut again, "final", &final_pattern);
    cron(&mut again, "over", "0 0 9 1 4 * 2025");
    assert_eq!(again.tick_schedules().await.unwrap(), 0);
    for name in ["final", "over"] {
        let infos = again.schedules().await.unwrap();
        let info = infos.iter().find(|s| s.name == name).unwrap();
        assert!(info.ended_at.is_some(), "{name}");
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn an_exhausted_cron_schedule_commits_its_final_job_ends_and_can_reactivate() {
    let mut queue = fresh(quick()).await;
    // By the database's clock, as the queue goes by it and it may not be this machine's.
    let now: i64 =
        sqlx::query_scalar("SELECT (extract(epoch FROM clock_timestamp()) * 1000000)::bigint")
            .fetch_one(queue.pool())
            .await
            .unwrap();
    let target_ts = Timestamp::from_microsecond(now)
        .unwrap()
        .checked_add(SignedDuration::from_secs(2))
        .unwrap();
    let target = TimeZone::UTC.to_datetime(target_ts);
    let final_pattern = format!(
        "{} {} {} {} {} * {}",
        target.second(),
        target.minute(),
        target.hour(),
        target.day(),
        target.month(),
        target.year()
    );
    cron(&mut queue, "final", &final_pattern);
    queue
        .schedule(
            Schedule::every(
                "ongoing",
                Duration::from_secs(5),
                NewJob::new("Tick", serde_json::json!({ "from": "ongoing" })),
            )
            .unwrap()
            .first_at(target_ts),
        )
        .unwrap();
    assert_eq!(queue.tick_schedules().await.unwrap(), 0);
    tokio::time::sleep(Duration::from_millis(2_200)).await;
    let queued = queue.tick_schedules().await.unwrap();
    assert_eq!(
        queued, 2,
        "final cron occurrence and ongoing schedule must both commit"
    );
    assert_eq!(jobs_named(queue.pool(), "Tick").await, 2);

    let infos = queue.schedules().await.unwrap();
    let final_info = infos.iter().find(|s| s.name == "final").unwrap();
    assert!(final_info.ended_at.is_some(), "ended_at must be set");

    assert_eq!(queue.tick_schedules().await.unwrap(), 0);
    set_due(queue.pool(), "ongoing", 10.0).await;
    sqlx::query("UPDATE axa_queue SET status = 'completed'")
        .execute(queue.pool())
        .await
        .unwrap();
    assert_eq!(queue.tick_schedules().await.unwrap(), 1);

    // Out-of-band schedule deletion recovers promptly within the sync cooldown.
    sqlx::query("DELETE FROM axa_schedule WHERE name = 'ongoing'")
        .execute(queue.pool())
        .await
        .unwrap();
    assert_eq!(queue.tick_schedules().await.unwrap(), 1);

    let mut updated = replica(quick()).await;
    every(&mut updated, "final", Duration::from_secs(5));
    cron(&mut updated, "ongoing", "0 2 * * *");
    updated.tick_schedules().await.unwrap();
    let infos = updated.schedules().await.unwrap();
    let reactivated = infos.iter().find(|s| s.name == "final").unwrap();
    assert!(reactivated.ended_at.is_none());
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_job_that_asks_for_a_delay_is_tried_again_after_it() {
    let mut queue = fresh(quick()).await;
    queue.handle("Busy", |_| async {
        Err(
            axa_postgres_job_queue::RetryAfter::new(Duration::from_mins(2), "the receiver is busy")
                .unwrap(),
        )
    });
    let job = NewJob::new("Busy", serde_json::Value::Null).max_attempts(Some(3_i32));
    let id = queue.enqueue_job(&job).await.unwrap();
    assert!(queue.run_one().await.unwrap());
    let info = queue.job(id).await.unwrap().unwrap();
    assert_eq!(info.state, JobState::Queued);
    assert_eq!(info.error.as_deref(), Some("the receiver is busy"));
    let wait = info.run_at.duration_since(info.updated_at).as_millis();
    assert!((119_000..=121_000).contains(&wait), "{wait}");
    assert!(!queue.run_one().await.unwrap(), "not before its time");
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_queued_job_wakes_an_idle_loop_before_its_next_poll() {
    let mut queue = fresh(QueueOptions {
        poll_interval: Duration::from_mins(1),
        ..quick()
    })
    .await;
    let ran = Arc::new(AtomicUsize::new(0));
    {
        let ran = ran.clone();
        queue.handle("Ping", move |_| {
            let ran = ran.clone();
            async move {
                ran.fetch_add(1, Ordering::SeqCst);
                Ok::<(), String>(())
            }
        });
    }
    let (queue, stop, run) = start(queue);
    // Every loop has polled once and found nothing, and the listener is in place.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let began = Instant::now();
    queue
        .enqueue("Ping", serde_json::Value::Null)
        .await
        .unwrap();
    let mut tx = queue.pool().begin().await.unwrap();
    enqueue_all_on(&mut tx, &[NewJob::new("Ping", serde_json::Value::Null)])
        .await
        .unwrap();
    tx.commit().await.unwrap();
    until(async || ran.load(Ordering::SeqCst) == 2).await;
    assert_eq!(ran.load(Ordering::SeqCst), 2);
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "{:?}",
        began.elapsed()
    );
    stop.send(true).unwrap();
    run.await.unwrap();
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_job_that_panics_fails_and_its_loop_carries_on() {
    let mut queue = fresh(QueueOptions {
        workers: 1,
        ..quick()
    })
    .await;
    // Its job's arguments are null, so it panics.
    queue.handle("Panics", |args: serde_json::Value| async move {
        assert!(!args.is_null(), "the panic's own text");
        Ok::<(), String>(())
    });
    let gauge = Gauge::default();
    queue.handle("Fine", gauge.handler(0));
    assert_eq!(queue.handled(), HashSet::from(["Panics", "Fine"]));
    queue.ping().await.unwrap();
    let panics = queue
        .enqueue_limited("Panics", serde_json::Value::Null, Some(1_i32))
        .await
        .unwrap();
    assert_eq!(
        queue.job(panics).await.unwrap().unwrap().max_attempts,
        Some(1_i32)
    );
    queue
        .enqueue("Fine", serde_json::Value::Null)
        .await
        .unwrap();
    let (queue, stop, run) = start(queue);
    until(async || gauge.done() == 1 && state(&queue, panics).await == JobState::Failed).await;
    let failed = queue.job(panics).await.unwrap().unwrap();
    assert_eq!(failed.attempts, 1_i32, "its own limit of one try");
    let error = failed.error.unwrap();
    assert!(error.contains("the job panicked"), "{error}");
    assert!(!error.contains("own text"), "{error}");
    stop.send(true).unwrap();
    run.await.unwrap();
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_synchronous_panic_in_handle_or_handle_with_tenant_fails_and_loop_carries_on() {
    let mut queue = fresh(QueueOptions {
        workers: 1,
        ..quick()
    })
    .await;
    queue.handle(
        "SyncPanic",
        |_args| -> std::future::Ready<std::result::Result<(), String>> {
            panic!("synchronous panic before future")
        },
    );
    queue.handle_with_tenant(
        "SyncPanicTenant",
        |_tenant, _args| -> std::future::Ready<std::result::Result<(), String>> {
            panic!("synchronous tenant panic before future")
        },
    );
    let gauge = Gauge::default();
    queue.handle("After", gauge.handler(0));
    let plain = queue
        .enqueue_limited("SyncPanic", serde_json::Value::Null, Some(1_i32))
        .await
        .unwrap();
    let tenanted = queue
        .enqueue_limited("SyncPanicTenant", serde_json::Value::Null, Some(1_i32))
        .await
        .unwrap();
    queue
        .enqueue("After", serde_json::Value::Null)
        .await
        .unwrap();
    let (queue, stop, run) = start(queue);
    until(async || {
        gauge.done() == 1
            && state(&queue, plain).await == JobState::Failed
            && state(&queue, tenanted).await == JobState::Failed
    })
    .await;
    stop.send(true).unwrap();
    run.await.unwrap();
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_late_mark_lost_does_not_overwrite_an_operator_released_job() {
    let mut queue = fresh(QueueOptions {
        heartbeat_interval: Duration::from_millis(50),
        ..quick()
    })
    .await;
    let entered = Arc::new(tokio::sync::Notify::new());
    {
        let entered = entered.clone();
        queue.handle("Slow", move |_| {
            let entered = entered.clone();
            async move {
                entered.notify_one();
                std::future::pending::<()>().await;
                Ok::<(), String>(())
            }
        });
    }
    let id = queue
        .enqueue("Slow", serde_json::Value::Null)
        .await
        .unwrap();
    let queue = Arc::new(queue);
    let run = tokio::spawn({
        let queue = queue.clone();
        async move { queue.run_one().await }
    });
    entered.notified().await;
    sqlx::query(
        "UPDATE axa_queue SET status = 'needs_review', error = 'stopped: lease timed out' WHERE id = $1",
    )
    .bind(id)
    .execute(queue.pool())
    .await
    .unwrap();
    assert!(retry(&queue, id).await);
    assert_eq!(state(&queue, id).await, JobState::Queued);

    let _ = run.await.unwrap();
    assert_eq!(
        state(&queue, id).await,
        JobState::Queued,
        "late mark_lost must not clobber operator release back to needs_review"
    );
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_shutdown_does_not_give_up_marking_a_lost_job_for_review() {
    let options = QueueOptions {
        heartbeat_interval: Duration::from_millis(30),
        ..quick()
    };
    let mut queue = fresh(options).await;
    let started = Arc::new(AtomicUsize::new(0));
    {
        let started = started.clone();
        queue.handle("Long", move |_| {
            let started = started.clone();
            async move {
                started.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_secs(30)).await;
                Ok::<(), String>(())
            }
        });
    }
    // The database refuses the review write, and nothing else, as in an outage.
    for statement in [
        "CREATE OR REPLACE FUNCTION block_review() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.status = 'needs_review' THEN RAISE 'review refused'; END IF; RETURN NEW; END $$",
        "DROP TRIGGER IF EXISTS block_review ON axa_queue",
        "CREATE TRIGGER block_review BEFORE UPDATE ON axa_queue FOR EACH ROW EXECUTE FUNCTION block_review()",
    ] {
        sqlx::raw_sql(statement)
            .execute(queue.pool())
            .await
            .unwrap();
    }
    let id = queue
        .enqueue("Long", serde_json::Value::Null)
        .await
        .unwrap();
    let (queue, stop, run) = start(queue);
    until(async || started.load(Ordering::SeqCst) == 1).await;
    sqlx::query("UPDATE axa_queue SET attempts = attempts + 1, updated_at = now()")
        .execute(queue.pool())
        .await
        .unwrap();
    // Long enough to notice the claim is gone and fail to say so, then told to stop.
    tokio::time::sleep(Duration::from_millis(300)).await;
    stop.send(true).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!run.is_finished(), "the worker gave up on the review");
    assert_eq!(state(&queue, id).await, JobState::Running);
    sqlx::raw_sql("DROP TRIGGER block_review ON axa_queue")
        .execute(queue.pool())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), run)
        .await
        .expect("the worker stops once the review is written")
        .unwrap();
    assert_eq!(state(&queue, id).await, JobState::NeedsReview);
    // A second worker finds nothing to recover or run.
    assert_eq!(queue.requeue_stale().await.unwrap(), 0);
    assert!(!queue.run_one().await.unwrap());
    assert_eq!(started.load(Ordering::SeqCst), 1);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn an_ignored_result_is_retried_without_running_the_handler_again() {
    for expected in [
        JobState::Completed,
        JobState::Failed,
        JobState::Queued,
        JobState::NeedsReview,
    ] {
        let mut queue = fresh(QueueOptions {
            max_attempts: if expected == JobState::Queued { 2 } else { 1 },
            heartbeat_interval: Duration::from_millis(100),
            ..quick()
        })
        .await;
        // This signal survives the rollback of a skipped review mark.
        sqlx::query("CREATE SEQUENCE skipped_results")
            .execute(queue.pool())
            .await
            .unwrap();
        for sql in [
            "CREATE OR REPLACE FUNCTION skip_result() RETURNS trigger LANGUAGE plpgsql AS $$
                 BEGIN
                     PERFORM nextval('skipped_results');
                     IF NEW.status = 'failed' THEN RETURN OLD; END IF;
                     RETURN NULL;
                 END $$",
            "CREATE TRIGGER skip_result BEFORE UPDATE ON axa_queue
                 FOR EACH ROW WHEN (NEW.name = 'Once' AND NEW.status IN ('completed', 'failed', 'queued', 'needs_review'))
                 EXECUTE FUNCTION skip_result()",
        ] {
            sqlx::query(sql).execute(queue.pool()).await.unwrap();
        }
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let pool = queue.pool().clone();
        queue.handle("Once", move |_| {
            count.fetch_add(1, Ordering::SeqCst);
            let pool = pool.clone();
            async move {
                if matches!(expected, JobState::Failed | JobState::Queued) {
                    return Err("failed once");
                }
                if expected == JobState::NeedsReview {
                    // Complete after the claim has been taken.
                    sqlx::query("UPDATE axa_queue SET attempts = attempts + 1")
                        .execute(&pool)
                        .await
                        .unwrap();
                }
                Ok(())
            }
        });
        let id = queue
            .enqueue("Once", serde_json::Value::Null)
            .await
            .unwrap();
        let queue = Arc::new(queue);
        let worker = queue.clone();
        let run = tokio::spawn(async move { worker.run_one().await });
        let skipped = wait_until(async || {
            sqlx::query_scalar::<_, bool>("SELECT is_called FROM skipped_results")
                .fetch_one(queue.pool())
                .await
                .unwrap()
        })
        .await;
        for sql in [
            "DROP TRIGGER skip_result ON axa_queue",
            "DROP FUNCTION skip_result()",
        ] {
            sqlx::query(sql).execute(queue.pool()).await.unwrap();
        }
        sqlx::query("DROP SEQUENCE skipped_results")
            .execute(queue.pool())
            .await
            .unwrap();
        assert!(skipped, "the database never saw the {expected:?} write");
        assert!(
            tokio::time::timeout(Duration::from_secs(8), run)
                .await
                .unwrap()
                .unwrap()
                .unwrap()
        );
        assert_eq!(state(&queue, id).await, expected);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_claim_that_did_not_start_never_runs_the_handler() {
    let mut queue = fresh(quick()).await;
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    queue.handle("Once", move |_| {
        count.fetch_add(1, Ordering::SeqCst);
        async { Ok::<(), String>(()) }
    });
    let id = queue
        .enqueue("Once", serde_json::Value::Null)
        .await
        .unwrap();
    for sql in [
        "CREATE OR REPLACE FUNCTION skip_claim() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN RETURN OLD; END $$",
        "CREATE TRIGGER skip_claim BEFORE UPDATE ON axa_queue
             FOR EACH ROW WHEN (NEW.status = 'running') EXECUTE FUNCTION skip_claim()",
    ] {
        sqlx::query(sql).execute(queue.pool()).await.unwrap();
    }
    let result = queue.run_one().await;
    for sql in [
        "DROP TRIGGER skip_claim ON axa_queue",
        "DROP FUNCTION skip_claim()",
    ] {
        sqlx::query(sql).execute(queue.pool()).await.unwrap();
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(result.is_err(), "{result:?}");
    assert_eq!(state(&queue, id).await, JobState::Queued);
    assert_one_run(&queue).await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let job = queue.job(id).await.unwrap().unwrap();
    assert_eq!((job.state, job.attempts), (JobState::Completed, 1_i32));
}

// A claim whose check cannot be made is no claim.

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_claim_leaves_no_job_running_when_the_pool_gives_no_second_connection() {
    let first = fresh(quick()).await;
    let id = first
        .enqueue("Once", serde_json::Value::Null)
        .await
        .unwrap();
    // One connection, closed as it is given back, and none opened after it until the
    // handler runs.
    let armed = Arc::new(AtomicBool::new(false));
    let refusing = Arc::new(AtomicBool::new(false));
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_millis(500))
        .after_release({
            let (armed, refusing) = (armed.clone(), refusing.clone());
            move |_, _| {
                let release = armed.swap(false, Ordering::SeqCst);
                if release {
                    refusing.store(true, Ordering::SeqCst);
                }
                Box::pin(async move { Ok(!release) })
            }
        })
        .after_connect({
            let refusing = refusing.clone();
            move |_, _| {
                let refused = refusing.load(Ordering::SeqCst);
                Box::pin(async move {
                    if refused {
                        Err(sqlx::Error::PoolTimedOut)
                    } else {
                        Ok(())
                    }
                })
            }
        })
        .connect(&uri())
        .await
        .unwrap();
    let mut queue = Queue::from_pool(pool, quick()).unwrap();
    let ran = Arc::new(AtomicUsize::new(0));
    queue.handle("Once", {
        let (ran, refusing) = (ran.clone(), refusing.clone());
        move |_| {
            ran.fetch_add(1, Ordering::SeqCst);
            refusing.store(false, Ordering::SeqCst);
            async { Ok::<(), String>(()) }
        }
    });
    armed.store(true, Ordering::SeqCst);
    assert_one_run(&queue).await;
    assert_eq!(ran.load(Ordering::SeqCst), 1);
    assert_eq!(state(&first, id).await, JobState::Completed);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_claim_a_deferred_trigger_reverts_never_runs_the_handler() {
    let mut queue = fresh(quick()).await;
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    queue.handle("Once", move |_| {
        count.fetch_add(1, Ordering::SeqCst);
        async { Ok::<(), String>(()) }
    });
    let id = queue
        .enqueue("Once", serde_json::Value::Null)
        .await
        .unwrap();
    for sql in [
        "CREATE OR REPLACE FUNCTION revert_claim() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN
                 UPDATE axa_queue SET status = 'queued' WHERE id = NEW.id;
                 RETURN NULL;
             END $$",
        "CREATE CONSTRAINT TRIGGER revert_claim AFTER UPDATE ON axa_queue
             DEFERRABLE INITIALLY DEFERRED
             FOR EACH ROW WHEN (NEW.status = 'running') EXECUTE FUNCTION revert_claim()",
    ] {
        sqlx::query(sql).execute(queue.pool()).await.unwrap();
    }
    let result = queue.run_one().await;
    for sql in [
        "DROP TRIGGER revert_claim ON axa_queue",
        "DROP FUNCTION revert_claim()",
    ] {
        sqlx::query(sql).execute(queue.pool()).await.unwrap();
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(result.is_err(), "{result:?}");
    assert_eq!(state(&queue, id).await, JobState::Queued);
}

// WRK-47: what a run came to is not lost to a database error that passes.

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_result_the_database_refuses_is_written_once_it_takes_it() {
    let mut queue = fresh(quick()).await;
    for statement in [
        "DROP TABLE IF EXISTS axa_test_refusing",
        "CREATE TABLE axa_test_refusing AS SELECT 1 AS one",
        "CREATE OR REPLACE FUNCTION axa_test_refuse() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
             IF NEW.name = 'Refused' AND NEW.status = 'completed'
                 AND EXISTS (SELECT 1 FROM axa_test_refusing) THEN
                 RAISE EXCEPTION 'refused for now';
             END IF;
             RETURN NEW;
         END $$",
        "CREATE OR REPLACE TRIGGER axa_test_refuse BEFORE UPDATE ON axa_queue
         FOR EACH ROW EXECUTE FUNCTION axa_test_refuse()",
    ] {
        sqlx::query(statement).execute(queue.pool()).await.unwrap();
    }
    let ran = Arc::new(AtomicUsize::new(0));
    let told = ran.clone();
    queue.handle("Refused", move |_| {
        told.fetch_add(1, Ordering::SeqCst);
        async { Ok::<(), String>(()) }
    });
    let id = queue
        .enqueue("Refused", serde_json::Value::Null)
        .await
        .unwrap();
    let queue = Arc::new(queue);
    let run = {
        let queue = queue.clone();
        tokio::spawn(async move { queue.run_one().await })
    };
    until(async || ran.load(Ordering::SeqCst) == 1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!run.is_finished());
    assert_eq!(state(&queue, id).await, JobState::Running);
    sqlx::query("DELETE FROM axa_test_refusing")
        .execute(queue.pool())
        .await
        .unwrap();
    assert!(run.await.unwrap().unwrap());
    assert_eq!(state(&queue, id).await, JobState::Completed);
    assert_eq!(ran.load(Ordering::SeqCst), 1);
    for statement in [
        "DROP TRIGGER axa_test_refuse ON axa_queue",
        "DROP TABLE axa_test_refusing",
    ] {
        sqlx::query(statement).execute(queue.pool()).await.unwrap();
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_result_written_but_not_heard_of_is_not_taken_for_a_lost_claim() {
    let mut queue = fresh(QueueOptions {
        heartbeat_interval: Duration::from_millis(100),
        max_attempts: 1,
        ..quick()
    })
    .await;
    // The first try is given up on after five seconds, and is written a second later.
    for statement in [
        "CREATE OR REPLACE FUNCTION axa_test_slow() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
             IF NEW.name = 'Slow' AND NEW.status = 'failed' THEN
                 PERFORM pg_sleep(6);
             END IF;
             RETURN NEW;
         END $$",
        "CREATE OR REPLACE TRIGGER axa_test_slow BEFORE UPDATE ON axa_queue
         FOR EACH ROW EXECUTE FUNCTION axa_test_slow()",
    ] {
        sqlx::query(statement).execute(queue.pool()).await.unwrap();
    }
    queue.handle("Slow", |_| async { Err::<(), _>("no") });
    let id = queue
        .enqueue("Slow", serde_json::Value::Null)
        .await
        .unwrap();
    let began = Instant::now();
    assert!(queue.run_one().await.unwrap());
    assert!(began.elapsed() >= Duration::from_secs(5));
    let job = queue.job(id).await.unwrap().unwrap();
    assert_eq!(job.state, JobState::Failed);
    assert_eq!(job.error.as_deref(), Some("no"));
    sqlx::query("DROP TRIGGER axa_test_slow ON axa_queue")
        .execute(queue.pool())
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_job_error_with_a_nul_in_it_is_kept() {
    let mut queue = fresh(QueueOptions {
        max_attempts: 1,
        ..quick()
    })
    .await;
    queue.handle("Nul", |_| async { Err::<(), _>("a\0b") });
    let id = queue.enqueue("Nul", serde_json::Value::Null).await.unwrap();
    assert!(queue.run_one().await.unwrap());
    let job = queue.job(id).await.unwrap().unwrap();
    assert_eq!(job.state, JobState::Failed);
    assert_eq!(job.error.as_deref(), Some("a\u{FFFD}b"));
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_skipped_schedule_update_rolls_back_only_its_job() {
    let mut queue = fresh(quick()).await;
    cron(&mut queue, "annual", "0 0 1 1 *");
    cron(&mut queue, "final", "0 0 0 1 1 * 2020");
    assert_eq!(queue.tick_schedules().await.unwrap(), 0);
    // Model the final occurrence that fell due while no worker was up.
    sqlx::query("UPDATE axa_schedule SET ended_at = NULL WHERE name = 'final'")
        .execute(queue.pool())
        .await
        .unwrap();
    for name in ["annual", "final"] {
        set_due(queue.pool(), name, 60.0).await;
    }
    every(&mut queue, "hourly", Duration::from_hours(1));
    every(&mut queue, "good", Duration::from_hours(1));
    for sql in [
        "CREATE OR REPLACE FUNCTION skip_advance() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN RETURN NULL; END $$",
        "CREATE TRIGGER skip_advance BEFORE UPDATE OF last_job ON axa_schedule
             FOR EACH ROW WHEN (OLD.name <> 'good') EXECUTE FUNCTION skip_advance()",
    ] {
        sqlx::query(sql).execute(queue.pool()).await.unwrap();
    }
    let result = queue.tick_schedules().await;
    for sql in [
        "DROP TRIGGER skip_advance ON axa_schedule",
        "DROP FUNCTION skip_advance()",
    ] {
        sqlx::query(sql).execute(queue.pool()).await.unwrap();
    }
    assert!(result.is_err(), "{result:?}");
    assert_eq!(jobs_named(queue.pool(), "Tick").await, 1);
    let rows = queue.schedules().await.unwrap();
    assert_eq!(rows.len(), 4);
    for row in rows {
        assert_eq!(row.last_job.is_some(), row.name == "good", "{}", row.name);
        assert!(row.ended_at.is_none());
    }
    assert_eq!(queue.tick_schedules().await.unwrap(), 3);
    assert_eq!(queue.tick_schedules().await.unwrap(), 0);
    assert_eq!(jobs_named(queue.pool(), "Tick").await, 4);
    for row in queue.schedules().await.unwrap() {
        assert!(row.last_job.is_some());
        assert_eq!(row.ended_at.is_some(), row.name == "final");
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_skipped_first_sync_keeps_the_right_to_replace() {
    let mut queue = fresh(quick()).await;
    every(&mut queue, "change", Duration::from_hours(1));
    assert_eq!(queue.tick_schedules().await.unwrap(), 1);
    let mut replacement = replica(quick()).await;
    let interval = Duration::from_hours(2);
    every(&mut replacement, "change", interval);
    for sql in [
        "CREATE OR REPLACE FUNCTION skip_sync() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN RETURN NULL; END $$",
        "CREATE TRIGGER skip_sync BEFORE UPDATE OF interval_ms ON axa_schedule
             FOR EACH ROW EXECUTE FUNCTION skip_sync()",
    ] {
        sqlx::query(sql).execute(queue.pool()).await.unwrap();
    }
    let result = replacement.tick_schedules().await;
    for sql in [
        "DROP TRIGGER skip_sync ON axa_schedule",
        "DROP FUNCTION skip_sync()",
    ] {
        sqlx::query(sql).execute(queue.pool()).await.unwrap();
    }
    assert!(result.is_err(), "{result:?}");
    // No wait for the throttle or for the previous definition to go stale.
    assert_eq!(replacement.tick_schedules().await.unwrap(), 0);
    assert_eq!(queue.schedules().await.unwrap()[0].interval, Some(interval));
    assert_eq!(jobs_named(queue.pool(), "Tick").await, 1);
}

// WRK-48: a schedule that fails holds up no other.

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_schedule_that_fails_holds_up_no_other() {
    let mut queue = fresh(quick()).await;
    // The table refuses this name, which nothing before it does.
    let bad = NewJob::new("Bad\0".to_string(), serde_json::Value::Null);
    queue
        .schedule(Schedule::every("bad", Duration::from_hours(1), bad).unwrap())
        .unwrap();
    every(&mut queue, "good", Duration::from_hours(1));
    assert!(queue.tick_schedules().await.is_err());
    assert_eq!(jobs_named(queue.pool(), "Tick").await, 1);
    // The one that failed is still due, and the other is not queued twice.
    assert!(queue.tick_schedules().await.is_err());
    assert_eq!(jobs_named(queue.pool(), "Tick").await, 1);
}

// WRK-49: no job starts once the process is told to stop, even one claimed by then.

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_job_claimed_as_the_process_stops_is_given_back() {
    for limit in [None, Some(i32::MAX - 1_i32), Some(i32::MAX)] {
        let mut first = fresh(quick()).await;
        let job = NewJob::new("Late", serde_json::Value::Null).max_attempts(limit);
        let id = first.enqueue_job(&job).await.unwrap();
        let returned = give_back_at_shutdown(&first, id).await;
        assert_eq!(
            returned,
            (
                1_i32,
                Some(if limit.is_none() {
                    quick().max_attempts + 1_i32
                } else {
                    i32::MAX
                })
            )
        );
        if limit.is_some() {
            assert_eq!(
                give_back_at_shutdown(&first, id).await,
                (2_i32, Some(i32::MAX))
            );
        }
        first.handle("Late", |_| async { Ok::<(), String>(()) });
        assert!(first.run_one().await.unwrap());
        assert_eq!(
            first.job(id).await.unwrap().unwrap().state,
            JobState::Completed
        );
    }
}

async fn give_back_at_shutdown(first: &Queue, id: Uuid) -> (i32, Option<i32>) {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .connect(&uri())
        .await
        .unwrap();
    let mut queue = Queue::from_pool(
        pool.clone(),
        QueueOptions {
            workers: 1,
            ..quick()
        },
    )
    .unwrap();
    let ran = Arc::new(AtomicUsize::new(0));
    let told = ran.clone();
    queue.handle("Late", move |_| {
        told.fetch_add(1, Ordering::SeqCst);
        async { Ok::<(), String>(()) }
    });
    // With every connection taken, the loop's claim waits for one.
    let mut held = Vec::new();
    for _ in 0_i32..4_i32 {
        held.push(pool.acquire().await.unwrap());
    }
    let (_, stop, run) = start(queue);
    tokio::time::sleep(Duration::from_millis(300)).await;
    stop.send(true).unwrap();
    drop(held);
    tokio::time::timeout(Duration::from_secs(5), run)
        .await
        .unwrap()
        .unwrap();
    let job = first.job(id).await.unwrap().unwrap();
    assert_eq!(ran.load(Ordering::SeqCst), 0);
    assert_eq!(job.state, JobState::Queued);
    (job.attempts, job.max_attempts)
}

// WRK-50: setup does not hold up the queue behind a transaction left open.

/// How long the longest of many small writes to the queue took, over `span`.
async fn slowest_enqueue(queue: &Queue, span: Duration) -> Duration {
    let until = Instant::now() + span;
    let mut slowest = Duration::ZERO;
    while Instant::now() < until {
        let began = Instant::now();
        queue
            .enqueue("Other", serde_json::Value::Null)
            .await
            .unwrap();
        slowest = slowest.max(began.elapsed());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    slowest
}

/// WRK-50: only a lock is waited for. A service that may not make the tables is told so when
/// it starts, and does not try for ever.
#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_setup_the_database_refuses_fails_at_once() {
    let queue = fresh(quick()).await;
    sqlx::query("DROP TABLE axa_job_acts")
        .execute(queue.pool())
        .await
        .unwrap();
    let separator = if uri().contains('?') { '&' } else { '?' };
    let read_only = format!(
        "{}{separator}options=-c%20default_transaction_read_only%3Don",
        uri()
    );
    let tried = tokio::time::timeout(Duration::from_secs(10), Queue::connect(&read_only, quick()))
        .await
        .expect("connect gave up");
    let Err(Error::Database(sqlx::Error::Database(error))) = tried else {
        panic!("not the database's own error");
    };
    assert_eq!(error.code().as_deref(), Some("25006"), "{error}");
    // One that may makes them.
    assert!(Queue::connect(&uri(), quick()).await.is_ok());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_booting_replica_does_not_stop_the_queue() {
    let queue = fresh(quick()).await;
    let mut open = queue.pool().begin().await.unwrap();
    sqlx::query("SELECT count(*) FROM axa_queue")
        .execute(&mut *open)
        .await
        .unwrap();
    // Set up already, so there is nothing to wait for.
    tokio::time::timeout(Duration::from_secs(5), Queue::connect(&uri(), quick()))
        .await
        .expect("connect waited for the open transaction")
        .unwrap();
    // Set up by another version, so setup must wait, and the queue must not.
    sqlx::query("COMMENT ON FUNCTION axa_queue_notify() IS NULL")
        .execute(queue.pool())
        .await
        .unwrap();
    let booting = tokio::spawn(async { Queue::connect(&uri(), quick()).await });
    let slowest = slowest_enqueue(&queue, Duration::from_secs(5)).await;
    assert!(!booting.is_finished());
    assert!(slowest < Duration::from_secs(3), "{slowest:?}");
    open.commit().await.unwrap();
    booting.await.unwrap().unwrap();
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_dropped_index_is_made_again_at_boot() {
    let queue = fresh(quick()).await;
    sqlx::query("DROP INDEX axa_queue_claim")
        .execute(queue.pool())
        .await
        .unwrap();
    Queue::connect(&uri(), quick()).await.unwrap();
    let found = "SELECT count(*) FROM pg_indexes WHERE indexname = 'axa_queue_claim'";
    assert_eq!(count(queue.pool(), found).await, 1);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_lost_run_waits_for_a_retry_being_made_and_leaves_it_alone() {
    let mut queue = fresh(QueueOptions {
        heartbeat_interval: Duration::from_millis(50),
        ..quick()
    })
    .await;
    let entered = Arc::new(tokio::sync::Notify::new());
    {
        let entered = entered.clone();
        queue.handle("Slow", move |_| {
            let entered = entered.clone();
            async move {
                entered.notify_one();
                std::future::pending::<()>().await;
                Ok::<(), String>(())
            }
        });
    }
    let id = queue
        .enqueue("Slow", serde_json::Value::Null)
        .await
        .unwrap();
    let queue = Arc::new(queue);
    let run = tokio::spawn({
        let queue = queue.clone();
        async move { queue.run_one().await }
    });
    entered.notified().await;
    sqlx::query("UPDATE axa_queue SET status = 'failed' WHERE id = $1")
        .bind(id)
        .execute(queue.pool())
        .await
        .unwrap();
    // A person's retry, not yet committed when the run finds its claim gone.
    let mut transaction = queue.pool().begin().await.unwrap();
    assert!(
        axa_postgres_job_queue::retry(&mut transaction, id, "ops:alice", "test_retry")
            .await
            .unwrap()
    );
    // Long enough for the run to report in, find its claim gone, and try to mark the job.
    tokio::time::sleep(Duration::from_millis(400)).await;
    transaction.commit().await.unwrap();

    let _ = run.await.unwrap();
    assert_eq!(state(&queue, id).await, JobState::Queued);
}

// WRK-51: stale recovery reads the running jobs alone, however many finished ones are
// kept, and a heartbeat writes to no index.
#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn stale_recovery_has_an_index_that_a_heartbeat_does_not_write_to() {
    let queue = fresh(quick()).await;
    sqlx::query(
        "INSERT INTO axa_queue (id, name, args, status)
         SELECT gen_random_uuid(), 'Kept', '{}', 'completed' FROM generate_series(1, 20000)",
    )
    .execute(queue.pool())
    .await
    .unwrap();
    sqlx::query("ANALYZE axa_queue")
        .execute(queue.pool())
        .await
        .unwrap();
    let plan: Vec<String> = sqlx::query_scalar(
        "EXPLAIN SELECT 1 FROM axa_queue
         WHERE status = 'running' AND updated_at < now() - make_interval(mins => 60)",
    )
    .fetch_all(queue.pool())
    .await
    .unwrap();
    let plan = plan.join("\n");
    assert!(plan.contains("axa_queue_running"), "{plan}");

    let on_updated_at = "SELECT count(*) FROM pg_index i
        JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = ANY (i.indkey)
        WHERE i.indrelid = 'axa_queue'::regclass AND a.attname = 'updated_at'";
    assert_eq!(count(queue.pool(), on_updated_at).await, 0);
}

/// Take one of the queue's tables away from under it, or put it back.
async fn rename(pool: &PgPool, from: &str, to: &str) {
    let statement = format!("ALTER TABLE {from} RENAME TO {to}");
    sqlx::query(sqlx::AssertSqlSafe(statement))
        .execute(pool)
        .await
        .unwrap();
}

// WRK-52: a database that fails every statement for a while stops no loop.
#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_queue_outlasts_a_database_that_refuses_it_for_a_while() {
    let mut queue = fresh(QueueOptions {
        maintenance_interval: Duration::from_millis(30),
        ..quick()
    })
    .await;
    let gauge = Gauge::default();
    queue.handle("Fine", gauge.handler(0));
    every(&mut queue, "through", Duration::from_secs(1));
    let (queue, stop, run) = start(queue);
    until(async || jobs_named(queue.pool(), "Tick").await == 1).await;

    for (from, to) in [
        ("axa_queue", "axa_queue_away"),
        ("axa_schedule", "axa_schedule_away"),
    ] {
        rename(queue.pool(), from, to).await;
    }
    // Long enough for every loop, the housekeeping, and the schedule to fail many times.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(queue.run_one().await.is_err(), "the table is away");
    assert!(!run.is_finished(), "a loop ended the run");
    for (from, to) in [
        ("axa_queue_away", "axa_queue"),
        ("axa_schedule_away", "axa_schedule"),
    ] {
        rename(queue.pool(), from, to).await;
    }

    let stale = queue
        .enqueue("Fine", serde_json::Value::Null)
        .await
        .unwrap();
    until(async || state(&queue, stale).await == JobState::Completed).await;
    assert_eq!(gauge.done(), 1);
    // Housekeeping is back too: a finished job past its time goes.
    let old = "UPDATE axa_queue SET updated_at = now() - interval '30 days' WHERE name = 'Fine'";
    sqlx::query(old).execute(queue.pool()).await.unwrap();
    until(async || jobs_named(queue.pool(), "Fine").await == 0).await;
    stop.send(true).unwrap();
    run.await.unwrap();
}

// A pool closed while a job runs: no try at writing its result could succeed, so the run
// ends with the error, and the job is left to stale recovery.
#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_run_whose_pool_is_closed_ends_with_the_error() {
    let mut queue = fresh(quick()).await;
    let pool = queue.pool().clone();
    queue.handle("Closes", move |_| {
        let pool = pool.clone();
        async move {
            pool.close().await;
            Ok::<(), String>(())
        }
    });
    let id = queue
        .enqueue("Closes", serde_json::Value::Null)
        .await
        .unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(10), queue.run_one())
        .await
        .expect("the run ended");
    assert!(
        matches!(ended, Err(Error::Database(sqlx::Error::PoolClosed))),
        "{ended:?}"
    );
    let again = replica(quick()).await;
    assert_eq!(state(&again, id).await, JobState::Running);
}

// A retry that waits on another transaction's job of the same key, and loses to it when
// that commits, answers `false`, and leaves the caller's own transaction usable.
#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_retry_that_loses_its_key_to_a_job_being_queued_leaves_the_transaction_usable() {
    let queue = fresh(quick()).await;
    let job = NewJob::new("Sync", serde_json::Value::Null).unique("sync:7");
    let failed = queue.enqueue_job(&job).await.unwrap();
    let note = queue
        .enqueue("Note", serde_json::Value::Null)
        .await
        .unwrap();
    sqlx::query("UPDATE axa_queue SET status = 'failed' WHERE name = 'Sync'")
        .execute(queue.pool())
        .await
        .unwrap();

    let mut other = queue.pool().begin().await.unwrap();
    enqueue_all_on(&mut other, std::slice::from_ref(&job))
        .await
        .unwrap();
    let mut mine = queue.pool().begin().await.unwrap();
    sqlx::query("UPDATE axa_queue SET priority = 7 WHERE name = 'Note'")
        .execute(&mut *mine)
        .await
        .unwrap();
    let retrying = async {
        let retried =
            axa_postgres_job_queue::retry(&mut mine, failed, "ops:alice", "test_retry").await;
        (retried, mine)
    };
    let committing = async {
        // Long enough for the retry to reach the key and wait there.
        tokio::time::sleep(Duration::from_millis(400)).await;
        other.commit().await.unwrap();
    };
    let ((retried, mine), ()) = tokio::join!(retrying, committing);
    assert!(!retried.unwrap(), "two jobs of one key");
    mine.commit().await.unwrap();

    assert_eq!(state(&queue, failed).await, JobState::Failed);
    assert!(queue.acts(failed).await.unwrap().is_empty());
    assert_eq!(
        queue.job(note).await.unwrap().unwrap().priority,
        7,
        "the caller's own change was lost"
    );
}

// WRK-42: the database drops every connection, the listener's among them. The queue goes
// on, and a job queued afterwards still wakes an idle loop, long before its next poll.
#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_listener_whose_connection_is_dropped_listens_again() {
    let mut queue = fresh(QueueOptions {
        poll_interval: Duration::from_mins(1),
        ..quick()
    })
    .await;
    let gauge = Gauge::default();
    queue.handle("Ping", gauge.handler(0));
    let (queue, stop, run) = start(queue);
    let listening = "SELECT count(*) FROM pg_stat_activity
        WHERE datname = current_database() AND query LIKE 'LISTEN%'";
    let admin = PgPool::connect(&uri()).await.unwrap();
    until(async || count(&admin, listening).await == 1).await;
    // Each loop has looked once, so all are idle.
    tokio::time::sleep(Duration::from_millis(300)).await;

    let dropped = "SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity
        WHERE datname = current_database() AND usename = current_user
          AND pid <> pg_backend_pid()";
    assert!(count(&admin, dropped).await >= 1);
    until(async || count(&admin, listening).await == 1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;

    let began = Instant::now();
    queue
        .enqueue("Ping", serde_json::Value::Null)
        .await
        .unwrap();
    until(async || gauge.done() == 1).await;
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "{:?}",
        began.elapsed()
    );
    stop.send(true).unwrap();
    run.await.unwrap();
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_broader_index_cannot_hide_a_new_job() {
    let queue = fresh(quick()).await;
    let job = NewJob::new("Sync", serde_json::Value::Null).unique("sync");
    let scoped = NewJob::new("Sync", serde_json::Value::Null)
        .unique("sync")
        .tenant("north");
    for job in [&job, &scoped] {
        queue.enqueue_job(job).await.unwrap();
    }
    sqlx::query("UPDATE axa_queue SET status = 'completed'")
        .execute(queue.pool())
        .await
        .unwrap();
    for (create, drop_index) in [
        (
            "CREATE UNIQUE INDEX extra_unique ON axa_queue (name, (coalesce(tenant, '')), unique_key)",
            "DROP INDEX extra_unique",
        ),
        (
            "CREATE UNIQUE INDEX axa_queue_unique ON axa_queue (name, (coalesce(tenant, '')), unique_key)",
            "DROP INDEX axa_queue_unique",
        ),
    ] {
        let mut migration = queue.pool().begin().await.unwrap();
        if drop_index == "DROP INDEX axa_queue_unique" {
            sqlx::query(drop_index)
                .execute(&mut *migration)
                .await
                .unwrap();
        }
        sqlx::query(create).execute(&mut *migration).await.unwrap();
        migration.commit().await.unwrap();
        let rejected = queue.check().await.is_err()
            && Queue::connect_existing(&uri(), quick()).await.is_err()
            && Queue::connect(&uri(), quick()).await.is_err();
        let blocked =
            queue.enqueue_job(&job).await.is_err() && queue.enqueue_job(&scoped).await.is_err();
        sqlx::query(drop_index).execute(queue.pool()).await.unwrap();
        Queue::connect(&uri(), quick()).await.unwrap();
        assert!(
            rejected && blocked,
            "index {create} accepted at boot or enqueue"
        );
    }
    queue.enqueue_job(&job).await.unwrap();
    queue.enqueue_job(&scoped).await.unwrap();
    assert_eq!(jobs_named(queue.pool(), "Sync").await, 4);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_surviving_ticker_recovers_a_stale_replacement() {
    let mut survivor = fresh(QueueOptions {
        heartbeat_interval: Duration::from_millis(20),
        ..quick()
    })
    .await;
    let interval = Duration::from_secs(300);
    every(&mut survivor, "change", interval);
    survivor.tick_schedules().await.unwrap();
    sqlx::query("UPDATE axa_queue SET status = 'completed'")
        .execute(survivor.pool())
        .await
        .unwrap();

    let mut canary = replica(quick()).await;
    every(&mut canary, "change", Duration::from_hours(1));
    canary.tick_schedules().await.unwrap();
    drop(canary);
    set_due(survivor.pool(), "change", 1.0).await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(survivor.tick_schedules().await.unwrap(), 0);

    // Only the database clock decides when the other definition is stale.
    sqlx::query("UPDATE axa_schedule SET seen_at = now() - interval '2 hours'")
        .execute(survivor.pool())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(survivor.tick_schedules().await.unwrap(), 1);
    assert_eq!(
        survivor.schedules().await.unwrap()[0].interval,
        Some(interval)
    );
    assert_eq!(survivor.tick_schedules().await.unwrap(), 0);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn an_old_ticker_cannot_advance_or_restore_a_replaced_schedule() {
    let mut old = fresh(QueueOptions {
        heartbeat_interval: Duration::from_millis(200),
        ..quick()
    })
    .await;
    every(&mut old, "change", Duration::from_secs(300));
    old.tick_schedules().await.unwrap();
    sqlx::query("UPDATE axa_queue SET status = 'completed'")
        .execute(old.pool())
        .await
        .unwrap();
    let mut new = replica(quick()).await;
    every(&mut new, "change", Duration::from_hours(1));
    new.tick_schedules().await.unwrap();
    set_due(old.pool(), "change", 1.0).await;
    assert_eq!(old.tick_schedules().await.unwrap(), 0);
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(old.tick_schedules().await.unwrap(), 0);
    assert_eq!(
        new.schedules().await.unwrap()[0].interval,
        Some(Duration::from_hours(1))
    );
    assert_eq!(new.tick_schedules().await.unwrap(), 1);
    let mut changed = replica(quick()).await;
    cron(&mut changed, "change", "0 2 * * *");
    changed.tick_schedules().await.unwrap();
    set_due(old.pool(), "change", 1.0).await;
    let before = changed.schedules().await.unwrap()[0].due_at;
    new.tick_schedules().await.unwrap();
    assert_eq!(changed.schedules().await.unwrap()[0].due_at, before);
}
