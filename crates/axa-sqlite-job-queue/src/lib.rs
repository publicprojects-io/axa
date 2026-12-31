//! A SQLite job queue, worker pool, and recurring schedules: the SQLite twin of
//! `axa-postgres-job-queue`, with the same API and the same behaviour, for a service
//! on one machine.
//!
//! Jobs live in one `axa_queue` table. Each job loop claims the ready job with the
//! highest priority, oldest first, in a single `UPDATE ... RETURNING`. SQLite runs one
//! writer at a time, so two loops, or two processes on the same file, can never claim
//! the same row, and no broker is needed. The database is opened in WAL mode, with a
//! five-second wait for the write lock.
//!
//! Every time is kept as microseconds since the Unix epoch, in UTC, on the database's
//! clock. SQLite is a file: every process using a queue must be on the machine that
//! holds it.
//!
//! ```no_run
//! use std::time::Duration;
//! use axa_sqlite_job_queue::{NewJob, Queue, QueueOptions, Schedule};
//! use tokio::sync::watch;
//!
//! # async fn example(uri: &str) -> axa_sqlite_job_queue::Result<()> {
//! let mut queue = Queue::connect(uri, QueueOptions::default()).await?;
//! queue.handle("Report", |args| async move {
//!     let id = args["id"].as_i64().ok_or("no id")?;
//!     println!("report {id}");
//!     Ok::<(), &str>(())
//! });
//! queue.limit("Report", 1); // at most one at a time in this process
//! queue.schedule(Schedule::every(
//!     "nightly-report",
//!     Duration::from_hours(24),
//!     NewJob::new("Report", serde_json::json!({ "id": 0 })),
//! )?)?;
//!
//! let id = queue
//!     .enqueue_job(&NewJob::new("Report", serde_json::json!({ "id": 7 })).run_in(Duration::from_mins(5)))
//!     .await?;
//! let queue = std::sync::Arc::new(queue);
//! let (stop, stopped) = watch::channel(false);
//! let jobs = tokio::spawn(queue.clone().run(stopped));
//! // ... serve until told to stop, then:
//! let _ = stop.send(true);
//! let _ = jobs.await;
//! # let _ = id;
//! # Ok(())
//! # }
//! ```
//!
//! A job moves from `queued` to `running` to `completed` or `failed`, with the
//! failure text kept on the row. A queued job can be `cancelled`.
//!
//! # A person's acts
//!
//! A job row is state: it changes as the job runs, and retention deletes it. What a
//! person does to a job is a record. [`cancel()`] stops a queued job, and [`retry()`]
//! queues a failed one again or releases one from review. Each takes the caller's
//! transaction and a `by` and `reason`, and appends the act to `axa_job_acts`.
//! The queue checks both the job and its act before releasing a savepoint.
//! They commit with the service's own audit row. An act that
//! does not apply, such as cancelling a running job, changes nothing and writes no
//! act.
//!
//! ```no_run
//! # async fn example(queue: &axa_sqlite_job_queue::Queue, id: uuid::Uuid) -> axa_sqlite_job_queue::Result<()> {
//! let mut transaction = queue.pool().begin().await?;
//! let cancelled = axa_sqlite_job_queue::cancel(&mut transaction, id, "ops:alice", "customer_asked").await?;
//! // ... write the service's own audit row on the same transaction ...
//! transaction.commit().await?;
//! # let _ = cancelled;
//! # Ok(())
//! # }
//! ```
//!
//! `by` and `reason` are codes, not content: at most [`MAX_REASON_CHARS`] characters
//! with no line breaks, and the table refuses anything else. `axa_job_acts` is only
//! ever inserted into, and its triggers refuse `UPDATE` and `DELETE`, whoever sends
//! them. SQLite has no `TRUNCATE`. An act names its job by id, with no foreign key, so
//! it outlives the job's row. [`Queue::acts`] reads a job's acts.
//!
//! # Attempts
//!
//! A job gets [`QueueOptions::max_attempts`] tries, unless it was queued with its
//! own limit. The default is one, because a retry repeats the job's work, and only
//! its author knows that is safe. Each retry waits about twice as long as the last,
//! starting from [`QueueOptions::retry_backoff`], spread at random over the upper
//! half of that wait so jobs that failed together do not all come back at once. A
//! handler that knows better, such as from a receiver's `Retry-After`, returns
//! [`RetryAfter`] as its error. A job that panics counts as failed, and its loop
//! carries on.
//!
//! # Lost jobs
//!
//! A running job reports in every [`QueueOptions::heartbeat_interval`], so a job
//! may run for as long as it needs. The worker checks that the running attempt
//! stored the requested heartbeat time. It retries a skipped heartbeat while
//! the handler runs and stops the handler if the claim is gone. A job unheard for
//! [`QueueOptions::stale_minutes`] is assumed lost with its worker. It may have done
//! part of its work, or all of it, or still be running, cut off from the database, so
//! it is marked `needs_review` and nothing runs it again until a person calls
//! [`retry()`].
//!
//! A job written to be repeated says so with [`NewJob::safe_to_repeat`]. A lost one is
//! queued again if it has attempts left, and otherwise it is marked failed, so a crash
//! can never loop for ever. Attempts alone do not say this: they are for a run that
//! reported its failure.
//!
//! Each claim is identified by its attempt, so a run that was given up on cannot then
//! overwrite the result of its replacement.
//!
//! # How many at once
//!
//! A process runs [`QueueOptions::workers`] job loops, so at most that many jobs at
//! once. [`Queue::limit`] caps one job type below that, in this process. A limit is
//! per process and not across replicas: three processes with a limit of one may run
//! three. Work that must never overlap anywhere needs a lock of its own.
//!
//! # When a job runs
//!
//! [`NewJob::run_in`] and [`NewJob::run_at`] delay a job, and [`NewJob::priority`]
//! puts it ahead of others that are ready. Delay is measured on the database's
//! clock. A delayed job is claimed only once it is due, and then about as soon as a
//! loop next polls.
//!
//! # Schedules
//!
//! A [`Schedule`] queues a job every interval. Each due time becomes one ordinary
//! job, so its retries, status, limit, and recovery are the queue's. The schedule's
//! row in `axa_schedule` is locked while its job is queued, in the same
//! transaction, so across any number of replicas each due time is queued once.
//!
//! - **No drift.** The next time is counted from when the last was due, not from
//!   when it ran.
//! - **Missed times run once.** After every process was down, one job is queued,
//!   and the schedule keeps its place: the next time is still a whole number of
//!   intervals from the first.
//! - **No stacking.** When the schedule's last job is still queued or running at a
//!   due time, that time is skipped.
//! - **The first time** is [`Schedule::first_at`], or as soon as the row is made.
//!   It applies only when the row is made, so a schedule every 24 hours first due
//!   at 02:00 runs at 02:00 each day, on the database's clock in UTC.
//!
//! [`Schedule::cron`] queues a job at the times a cron pattern names, such as
//! `"0 2 * * *"` for 02:00 each day, in UTC on the database's clock. Its due times
//! are the pattern's, so the same three rules hold: each due time is queued once, times
//! missed while every process was down queue one job and the next time is the
//! pattern's next after now, and a due time is skipped while the last job is queued or
//! running. Its first time is the pattern's next after the row is made, and a changed
//! pattern takes its next time from the new pattern.
//!
//! [`Queue::run`] ticks the schedules on every poll, and a service with no job
//! loops can call [`Queue::tick_schedules`] itself. A schedule's job type must be
//! handled by some worker, or its jobs wait. A schedule removed from code leaves a
//! row that nothing reads.
//!
//! # One job at a time per key
//!
//! [`NewJob::unique`] names a key, such as `"sync:42"`, and while a job of the same
//! name, tenant, and key is queued or running, queuing another adds nothing and
//! answers the id of the one there. The first job's arguments, priority, and time
//! stand. Once it completes, fails, is cancelled, or goes to review, the key is free
//! again. The table holds to this with a unique index, so it holds across
//! replicas and for a job queued in a transaction that has not yet committed: a
//! second enqueue of the key waits for that transaction, and then either finds its
//! job or queues its own. [`retry()`] leaves a failed job alone while another of its
//! key is queued or running.
//!
//! # Queuing inside a transaction
//!
//! [`enqueue_on`] takes the caller's transaction, so a job and the record it is
//! about commit together or not at all. [`Queue::enqueue`] uses its own
//! connection, so a job queued that way can outlive a rollback.
//!
//! # Personal data
//!
//! The `args` column is plain JSON text, and finished rows are deleted after
//! [`QueueOptions::retention_days`], so a job table does not become a second copy
//! of the data. Prefer an id to a snapshot, and never put a secret in arguments.
//! [`JobInfo`] leaves the arguments out. Its error text is whatever the job's
//! error said, so it is for operators, and is not to be sent to a client. An act
//! keeps no arguments either, and nothing logs its `by` or `reason`.

use std::{
    collections::{HashMap, HashSet},
    fmt,
    future::Future,
    pin::Pin,
    sync::Arc,
    time::Duration,
};

use sqlx::{
    AssertSqlSafe, Row, Sqlite, SqliteConnection, SqliteExecutor, SqlitePool, Transaction,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use uuid::Uuid;

/// An instant, in UTC: every time the queue keeps or takes. Re-exported from `jiff`, so
/// a service needs no dependency of its own to name one.
pub use jiff::Timestamp;

/// What this crate's functions return.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// What went wrong.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The database refused or could not be reached.
    Database(sqlx::Error),
    /// A job's arguments could not be encoded.
    Encode(serde_json::Error),
    /// A job failed, or the queue met something it cannot read.
    Job(String),
    /// Who or why, given for a person's act, or a job's unique key, is empty,
    /// longer than [`MAX_REASON_CHARS`], or has a line break.
    NotACode {
        /// Which it was: `by`, `reason`, or `unique key`.
        what: &'static str,
    },
    /// A job's tenant is not a tenant id: see [`is_tenant_id`].
    NotATenant,
    /// A schedule is a mistake in code, found at boot: a name that is empty, over 200
    /// characters, or used twice, an interval under a second, or a cron pattern that does
    /// not parse or can never match.
    Schedule(String),
    /// A figure was too large to compute: a count, or a time that does not fit.
    Overflow(&'static str),
    /// A figure given is out of range, so it is refused, not held to a limit: a setting
    /// in [`QueueOptions`], or the delay of a [`RetryAfter`].
    OutOfRange(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Database(error) => error.fmt(f),
            Self::Encode(error) => error.fmt(f),
            Self::Job(text) => write!(f, "worker error: {text}"),
            Self::NotACode { what } => write!(
                f,
                "`{what}` must be 1 to {MAX_REASON_CHARS} characters with no line breaks"
            ),
            Self::Schedule(text) => write!(f, "schedule error: {text}"),
            Self::Overflow(figure) => write!(f, "{figure}: the value is too large to compute"),
            Self::OutOfRange(figure) => write!(f, "{figure}: the value is out of range"),
            Self::NotATenant => f.write_str(
                "a job's tenant must be 1 to 63 lower-case letters, digits, and hyphens, \
                 not starting or ending with a hyphen",
            ),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Database(error) => Some(error),
            Self::Encode(error) => Some(error),
            Self::Job(_)
            | Self::NotACode { .. }
            | Self::NotATenant
            | Self::Schedule(_)
            | Self::Overflow(_)
            | Self::OutOfRange(_) => None,
        }
    }
}

impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::Encode(error)
    }
}

type JobFuture = Pin<Box<dyn Future<Output = Result<(), Failure>> + Send>>;
type Handler = Arc<dyn Fn(Option<String>, serde_json::Value) -> JobFuture + Send + Sync>;

/// What a job queued for a tenant fails with when its handler takes no tenant.
const NO_TENANT_HANDLER: &str =
    "the job has a tenant, and its handler takes none: register it with handle_with_tenant";

/// Now, as microseconds since the Unix epoch, on the database's clock. SQLite keeps
/// one `now` for a whole statement, so every use in a statement agrees.
macro_rules! now {
    () => {
        "CAST(unixepoch('subsec') * 1000000 AS INTEGER)"
    };
}

/// The columns of `axa_queue`, for [`SETUP`] and the rebuild in [`ADD_NUL_CHECKS`].
/// Times are microseconds since the Unix epoch, in UTC, so they compare exactly.
macro_rules! queue_columns {
    () => {
        "(
    id BLOB PRIMARY KEY,
    name TEXT NOT NULL,
    args TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'queued',
    error TEXT,
    attempts INTEGER NOT NULL DEFAULT 0,
    max_attempts INTEGER,
    priority INTEGER NOT NULL DEFAULT 0,
    timeout_ms INTEGER,
    tenant TEXT CHECK (tenant IS NULL OR (length(tenant) BETWEEN 1 AND 63
        AND instr(CAST(tenant AS BLOB), X'00') = 0
        AND tenant NOT GLOB '*[^a-z0-9-]*' AND tenant NOT GLOB '-*' AND tenant NOT GLOB '*-')),
    unique_key TEXT CHECK (unique_key IS NULL OR (length(unique_key) BETWEEN 1 AND 200
        AND instr(CAST(unique_key AS BLOB), X'00') = 0
        AND NOT unique_key GLOB ('*[' || char(1) || '-' || char(31) || char(127) || '-' || char(159) || ']*'))),
    run_at INTEGER NOT NULL,
    started_at INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    safe_to_repeat INTEGER NOT NULL DEFAULT 0
) STRICT"
    };
}
const SETUP: &str = concat!("CREATE TABLE IF NOT EXISTS axa_queue ", queue_columns!());
const SETUP_CLAIM_INDEX: &str = "CREATE INDEX IF NOT EXISTS axa_queue_claim
    ON axa_queue (priority DESC, run_at) WHERE status = 'queued'";
/// At most one job queued or running per name, tenant, and key.
const SETUP_UNIQUE_INDEX: &str = "CREATE UNIQUE INDEX IF NOT EXISTS axa_queue_unique
    ON axa_queue (name, coalesce(tenant, ''), unique_key)
    WHERE unique_key IS NOT NULL AND status IN ('queued', 'running')";
const SETUP_STALE_INDEX: &str = "CREATE INDEX IF NOT EXISTS axa_queue_stale
    ON axa_queue (status, updated_at)";
const SETUP_SCHEDULE: &str = "CREATE TABLE IF NOT EXISTS axa_schedule (
    name TEXT PRIMARY KEY,
    due_at INTEGER NOT NULL,
    last_job BLOB,
    interval_ms INTEGER,
    cron TEXT,
    ended_at INTEGER,
    seen_at INTEGER NOT NULL,
    archived_at INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT";
/// A person's acts on jobs. This table is a record (P-7): it is only ever inserted
/// into, and its triggers refuse every change. A job row is state, and retention
/// deletes it, so an act names its job by id with no foreign key, and keeps the job's
/// name and attempts as they were when the act was done. A code may hold no control
/// character, C0 or C1, as Rust's `char::is_control` has them.
macro_rules! acts_columns {
    () => {
        "(
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    job_id BLOB NOT NULL,
    job_name TEXT NOT NULL,
    act TEXT NOT NULL CHECK (act IN ('cancelled', 'retried', 'released')),
    attempts INTEGER NOT NULL,
    by TEXT NOT NULL CHECK (length(by) BETWEEN 1 AND 200
        AND instr(CAST(by AS BLOB), X'00') = 0
        AND NOT by GLOB ('*[' || char(1) || '-' || char(31) || char(127) || '-' || char(159) || ']*')),
    reason TEXT NOT NULL CHECK (length(reason) BETWEEN 1 AND 200
        AND instr(CAST(reason AS BLOB), X'00') = 0
        AND NOT reason GLOB ('*[' || char(1) || '-' || char(31) || char(127) || '-' || char(159) || ']*')),
    at INTEGER NOT NULL
) STRICT"
    };
}
const SETUP_ACTS: &str = concat!("CREATE TABLE IF NOT EXISTS axa_job_acts ", acts_columns!());
const SETUP_ACTS_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS axa_job_acts_job ON axa_job_acts (job_id, id)";
/// Refuses an `UPDATE`, whoever sends it.
const SETUP_ACTS_UPDATE: &str = "CREATE TRIGGER IF NOT EXISTS axa_job_acts_refuse_update
    BEFORE UPDATE ON axa_job_acts
    BEGIN
        SELECT RAISE(ABORT, 'UPDATE on axa_job_acts is refused: acts on jobs are only ever added to');
    END";
/// Refuses a `DELETE`, whoever sends it. SQLite has no `TRUNCATE`: a `DELETE` with no
/// `WHERE` fires this too.
const SETUP_ACTS_DELETE: &str = "CREATE TRIGGER IF NOT EXISTS axa_job_acts_refuse_delete
    BEFORE DELETE ON axa_job_acts
    BEGIN
        SELECT RAISE(ABORT, 'DELETE on axa_job_acts is refused: acts on jobs are only ever added to');
    END";
/// The refusing triggers [`Queue::check`] requires.
const ACTS_TRIGGERS: [&str; 2] = ["axa_job_acts_refuse_update", "axa_job_acts_refuse_delete"];
const PRESENT_TRIGGERS: &str = "SELECT name FROM sqlite_schema
    WHERE type = 'trigger' AND tbl_name = 'axa_job_acts'";
/// A write transaction from the start, so that two processes setting up, or ticking
/// a schedule, take turns.
const IMMEDIATE: &str = "BEGIN IMMEDIATE";

const ENQUEUE: &str = concat!(
    "INSERT INTO axa_queue
    (id, name, args, max_attempts, priority, run_at, timeout_ms, tenant,
        safe_to_repeat, created_at, updated_at)
    VALUES (?1, ?2, ?3, ?4, ?5, COALESCE(?6, ",
    now!(),
    " + ?7), ?8, ?9, ?10, ",
    now!(),
    ", ",
    now!(),
    ")"
);
/// Queue a job with a key, or answer the one of its name, tenant, and key already
/// queued or running. `DO UPDATE`, which changes nothing, so that `RETURNING` gives
/// the job there.
const ENQUEUE_UNIQUE: &str = concat!(
    "INSERT INTO axa_queue
    (id, name, args, max_attempts, priority, run_at, timeout_ms, tenant,
        safe_to_repeat, unique_key,
        created_at, updated_at)
    VALUES (?1, ?2, ?3, ?4, ?5, COALESCE(?6, ",
    now!(),
    " + ?7), ?8, ?9, ?10, ?11, ",
    now!(),
    ", ",
    now!(),
    ")
    ON CONFLICT (name, coalesce(tenant, ''), unique_key)
        WHERE unique_key IS NOT NULL AND status IN ('queued', 'running')
    DO UPDATE SET unique_key = excluded.unique_key
    WHERE axa_queue.status IN ('queued', 'running')
    RETURNING id"
);
/// Claim the ready job with the highest priority, oldest first, among `names`, which
/// [`placeholders`] fills in. One statement, and SQLite runs one writer at a time, so
/// two loops can never claim the same row.
const CLAIM: &str = concat!(
    "UPDATE axa_queue
    SET status = 'running', started_at = ",
    now!(),
    ", updated_at = ",
    now!(),
    ", attempts = attempts + 1
    WHERE id = (
        SELECT id FROM axa_queue
        WHERE status = 'queued' AND run_at <= ",
    now!(),
    " AND name IN ({names})
        ORDER BY priority DESC, run_at
        LIMIT 1
    )
    RETURNING id, name, args, attempts, max_attempts, timeout_ms, tenant"
);
const CLAIMED_CHECK: &str = "SELECT 1 FROM axa_queue
    WHERE id = ?1 AND attempts = ?2 AND status = 'running' AND started_at IS NOT NULL";
/// `attempts` identifies this run of the job, so a run that was given up on
/// finds no row here and changes nothing.
const HEARTBEAT: &str = concat!(
    "UPDATE axa_queue SET updated_at = ",
    now!(),
    " WHERE id = ?1 AND attempts = ?2 AND status = 'running' RETURNING ",
    now!()
);
const LAST_BEAT: &str = "SELECT updated_at FROM axa_queue
    WHERE id = ?1 AND attempts = ?2 AND status = 'running'";
const FINISH: &str = concat!(
    "UPDATE axa_queue SET status = ?1, error = ?2, updated_at = ",
    now!(),
    " WHERE id = ?3 AND attempts = ?4 AND status = 'running'"
);
const RETRY: &str = concat!(
    "UPDATE axa_queue
    SET status = 'queued', error = ?1, started_at = NULL, updated_at = ",
    now!(),
    ", run_at = ",
    now!(),
    " + ?2 WHERE id = ?3 AND attempts = ?4 AND status = 'running'"
);
/// A run claimed as its process was told to stop, and never started. It had no try, so
/// refund one up to the largest attempt number. Keep `attempts` to fence a
/// retry of this update after another worker has claimed the job.
const RETURN: &str = concat!(
    "UPDATE axa_queue SET status = 'queued', started_at = NULL, updated_at = ",
    now!(),
    ", max_attempts = ?1
    WHERE id = ?2 AND attempts = ?3 AND status = 'running'"
);
/// Stale running jobs, read inside a write transaction for recovery.
const STALE_JOBS: &str = concat!(
    "SELECT id, attempts, max_attempts, safe_to_repeat FROM axa_queue
    WHERE status = 'running' AND updated_at < ",
    now!(),
    " - ?1 * 60000000"
);
/// A job lost with its worker may have done part of its work, so it waits for a person,
/// unless it was queued as safe to repeat.
const REVIEW_STALE: &str = "UPDATE axa_queue
    SET status = 'needs_review', error = 'abandoned by its worker', updated_at = ?1
    WHERE id = ?2 AND attempts = ?3 AND status = 'running'";
const REVIEW_STALE_CHECK: &str = "SELECT 1 FROM axa_queue
    WHERE id = ?1 AND attempts = ?2 AND status = 'needs_review'
      AND error = 'abandoned by its worker' AND updated_at = ?3";
const REQUEUE_STALE: &str = "UPDATE axa_queue
    SET status = 'queued', started_at = NULL, updated_at = ?1
    WHERE id = ?2 AND attempts = ?3 AND status = 'running'";
const REQUEUE_STALE_CHECK: &str = "SELECT 1 FROM axa_queue
    WHERE id = ?1 AND attempts = ?2 AND status = 'queued'
      AND started_at IS NULL AND updated_at = ?3";
const FAIL_STALE: &str = "UPDATE axa_queue
    SET status = 'failed', error = 'abandoned by its worker', updated_at = ?1
    WHERE id = ?2 AND attempts = ?3 AND status = 'running'";
const FAIL_STALE_CHECK: &str = "SELECT 1 FROM axa_queue
    WHERE id = ?1 AND attempts = ?2 AND status = 'failed'
      AND error = 'abandoned by its worker' AND updated_at = ?3";
const PURGE: &str = concat!(
    "DELETE FROM axa_queue
    WHERE status IN ('completed', 'failed', 'cancelled')
      AND updated_at < ",
    now!(),
    " - ?1 * 86400000000"
);
const STATUS: &str = "SELECT id, name, status, attempts, max_attempts, priority, error,
    timeout_ms, tenant, unique_key, run_at, started_at, created_at, updated_at FROM axa_queue WHERE id = ?1";
/// A run that lost its claim stops, and its job waits for a person. Another run
/// may hold the row by now, and this stops that one too, at its next report.
/// A row already completed or already released/retried at or after this run's attempt
/// is left alone.
const MARK_LOST: &str = concat!(
    "UPDATE axa_queue SET status = 'needs_review', error = ?1, updated_at = ",
    now!(),
    " WHERE id = ?2 AND status IN ('queued', 'running', 'failed')
      AND NOT EXISTS (
          SELECT 1 FROM axa_job_acts
          WHERE job_id = ?2 AND act IN ('released', 'retried') AND attempts >= ?3
      )"
);
/// A skipped write needs another try only while the job is still eligible.
/// A retry or release by an operator always takes precedence.
const REVIEW_PENDING: &str = "SELECT 1 FROM axa_queue
    WHERE id = ?1 AND status IN ('queued', 'running', 'failed')
      AND NOT EXISTS (
          SELECT 1 FROM axa_job_acts
          WHERE job_id = ?1 AND act IN ('released', 'retried') AND attempts >= ?2
      )";
/// Recheck the same target after a trigger ignores a write. The first
/// UPDATE has already taken the write lock, even when no row was returned.
macro_rules! retry_target {
    () => {
        "WHERE id = ?1 AND status = ?2 AND NOT EXISTS (
        SELECT 1 FROM axa_queue other
        WHERE other.unique_key = axa_queue.unique_key AND other.name = axa_queue.name
          AND coalesce(other.tenant, '') = coalesce(axa_queue.tenant, '')
          AND other.status IN ('queued', 'running')
    )"
    };
}
const RETRY_PENDING: &str = concat!("SELECT 1 FROM axa_queue ", retry_target!());
const CANCEL_PENDING: &str = "SELECT 1 FROM axa_queue WHERE id = ?1 AND status = 'queued'";

/// Cancel a job if it is still queued, as the first write of the caller's
/// transaction.
const CANCEL: &str = concat!(
    "UPDATE axa_queue SET status = 'cancelled', updated_at = ",
    now!(),
    " WHERE id = ?1 AND status = 'queued' RETURNING name, attempts"
);
/// A retried job gets one more try. `attempts` keeps rising, as it identifies
/// each run, so a run given up on still cannot write over the new one. `?2` is the
/// state it must be in, `failed` or `needs_review`.
const RETRY_FAILED: &str = concat!(
    "UPDATE axa_queue
    SET status = 'queued', run_at = ",
    now!(),
    ", started_at = NULL, updated_at = ",
    now!(),
    ", max_attempts = attempts + 1
    ",
    retry_target!(),
    " RETURNING name, attempts"
);
const ACT_KEEP: &str = concat!(
    "INSERT INTO axa_job_acts (job_id, job_name, act, attempts, by, reason, at)
    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ",
    now!(),
    ")"
);
/// Read the job and the new act together after triggers have run. A row
/// count or a returned row alone cannot prove the requested change stuck.
const ACT_CHECK: &str = "SELECT 1 FROM axa_queue q
    JOIN axa_job_acts a ON a.job_id = q.id AND a.job_name = q.name AND a.attempts = q.attempts
    WHERE q.id = ?1 AND a.id = ?2 AND a.act = ?3 AND a.by = ?4 AND a.reason = ?5
      AND q.name = ?6 AND q.attempts = ?7
      AND ((a.act = 'cancelled' AND q.status = 'cancelled')
        OR (a.act IN ('retried', 'released') AND q.status = 'queued'
            AND q.started_at IS NULL AND q.max_attempts = q.attempts + 1
            AND q.run_at = q.updated_at))";
const ACTS: &str = "SELECT id, job_id, job_name, act, attempts, by, reason, at
    FROM axa_job_acts WHERE job_id = ?1 ORDER BY id";
const COUNTS: &str = concat!(
    "SELECT
    count(*) FILTER (WHERE status = 'queued' AND run_at <= ",
    now!(),
    ") AS ready,
    count(*) FILTER (WHERE status = 'queued' AND run_at > ",
    now!(),
    ") AS waiting,
    count(*) FILTER (WHERE status = 'running') AS running,
    count(*) FILTER (WHERE status = 'completed') AS completed,
    count(*) FILTER (WHERE status = 'failed') AS failed,
    count(*) FILTER (WHERE status = 'cancelled') AS cancelled,
    count(*) FILTER (WHERE status = 'needs_review') AS needs_review,
    (",
    now!(),
    " - min(run_at) FILTER (WHERE status = 'queued' AND run_at <= ",
    now!(),
    ")) / 1e6 AS oldest
    FROM axa_queue"
);
/// Make the row, or say this schedule is still in code: restore it if it was
/// archived, and note the interval or pattern. A changed pattern takes its next time,
/// `?2`, from the new pattern. `seen_at` moves at most once a minute, so a tick does
/// not write each poll. A cron schedule's first time is `?2`, its next after now.
const SCHEDULE_CREATE: &str = concat!(
    "INSERT INTO axa_schedule (name, due_at, interval_ms, cron, ended_at, seen_at, created_at, updated_at)
    VALUES (?1, COALESCE(?2, ",
    now!(),
    "), ?3, ?4, CASE WHEN ?5 THEN ",
    now!(),
    " ELSE NULL END, ",
    now!(),
    ", ",
    now!(),
    ", ",
    now!(),
    ")
    ON CONFLICT (name) DO UPDATE
    SET seen_at = ",
    now!(),
    ", archived_at = NULL, interval_ms = excluded.interval_ms, cron = excluded.cron,
        due_at = CASE WHEN excluded.cron IS NOT NULL AND axa_schedule.cron IS NOT excluded.cron
                 THEN excluded.due_at
                 WHEN excluded.cron IS NULL AND axa_schedule.cron IS NOT NULL
                 THEN excluded.due_at ELSE axa_schedule.due_at END,
        ended_at = CASE WHEN excluded.cron IS NOT axa_schedule.cron
                      OR excluded.interval_ms IS NOT axa_schedule.interval_ms
                 THEN excluded.ended_at ELSE axa_schedule.ended_at END
    WHERE ?6 OR axa_schedule.seen_at < ",
    now!(),
    " - ?7 * 60000000
          OR (axa_schedule.interval_ms IS excluded.interval_ms AND axa_schedule.cron IS excluded.cron)
    RETURNING archived_at IS NULL AND interval_ms IS ?3 AND cron IS ?4"
);
const SCHEDULE_LOCK: &str = concat!(
    "SELECT last_job, interval_ms, cron, due_at <= ",
    now!(),
    " AS due, ",
    now!(),
    " AS now FROM axa_schedule WHERE name = ?1 AND archived_at IS NULL AND ended_at IS NULL"
);
const SCHEDULE_EXISTS: &str = "SELECT EXISTS (SELECT 1 FROM axa_schedule WHERE name = ?1)";
/// Archive schedules no live process has in code. A row any process still ticks
/// is seen within a minute, so one unseen for `stale_minutes` is in none, and an
/// old replica in a rolling deploy keeps its schedules until it stops. `{kept}`
/// leaves out the names this process has.
const SCHEDULE_ARCHIVE_CANDIDATES: &str = concat!(
    "SELECT name FROM axa_schedule
    WHERE archived_at IS NULL AND seen_at < ",
    now!(),
    " - ?1 * 60000000{kept}"
);
const SCHEDULE_ARCHIVE: &str = "UPDATE axa_schedule SET archived_at = ?1, updated_at = ?1
    WHERE name = ?2 AND archived_at IS NULL";
const SCHEDULE_ARCHIVE_CHECK: &str = "SELECT 1 FROM axa_schedule
    WHERE name = ?1 AND archived_at = ?2 AND updated_at = ?2";
const SCHEDULES: &str = "SELECT s.name, s.interval_ms, s.cron, s.due_at, s.last_job, s.seen_at,
    s.archived_at, s.ended_at, s.created_at, q.status AS last_status, q.error AS last_error
    FROM axa_schedule s LEFT JOIN axa_queue q ON q.id = s.last_job ORDER BY s.name";
const SCHEDULE_BUSY: &str = "SELECT EXISTS (SELECT 1 FROM axa_queue
    WHERE id = ?1 AND status IN ('queued', 'running')) AS busy";
/// The next due time after now, a whole number of intervals from the last, on the
/// database's clock. One expression gives no drift, one catch-up, and no stacking.
const SCHEDULE_ADVANCE: &str = concat!(
    "UPDATE axa_schedule
    SET due_at = due_at + ?1 * ((?2 - due_at) / ?1 + 1),
        last_job = COALESCE(?3, last_job), seen_at = ",
    now!(),
    ", updated_at = ",
    now!(),
    " WHERE name = ?4"
);
/// A cron schedule's next due time, `?1`, the pattern's next after now.
const SCHEDULE_ADVANCE_TO: &str = concat!(
    "UPDATE axa_schedule SET due_at = ?1, last_job = COALESCE(?2, last_job), seen_at = ",
    now!(),
    ", updated_at = ",
    now!(),
    " WHERE name = ?3"
);
/// Marks a cron schedule ended after its final occurrence.
const SCHEDULE_END: &str = concat!(
    "UPDATE axa_schedule SET ended_at = ",
    now!(),
    ", last_job = COALESCE(?1, last_job), seen_at = ",
    now!(),
    ", updated_at = ",
    now!(),
    " WHERE name = ?2"
);
/// Check the due time against the clock used to decide this tick. Even a
/// successful UPDATE can leave the row unchanged if a trigger intervenes.
const SCHEDULE_ADVANCED: &str = "SELECT 1 FROM axa_schedule
    WHERE name = ?1 AND last_job = ?2 AND CASE WHEN ?3 THEN ended_at IS NOT NULL
        ELSE ended_at IS NULL AND due_at > ?4 END";

/// Adds the `safe_to_repeat` column to an `axa_queue` made by 0.3 or earlier, which has
/// none. [`Queue::connect`] runs it where the column is missing. A service on
/// [`Queue::connect_existing`] runs it once in a migration: SQLite cannot add a column
/// only where there is none, so a second run fails, and it is not among
/// [`SETUP_STATEMENTS`].
pub const ADD_SAFE_TO_REPEAT: &str =
    "ALTER TABLE axa_queue ADD COLUMN safe_to_repeat INTEGER NOT NULL DEFAULT 0";

/// Adds the `ended_at` column to an `axa_schedule` made before cron exhaustion support,
/// which has none. [`Queue::connect`] runs it where the column is missing. A service on
/// [`Queue::connect_existing`] runs it once in a migration.
pub const ADD_SCHEDULE_ENDED: &str = "ALTER TABLE axa_schedule ADD COLUMN ended_at INTEGER";

/// Rebuilds `axa_queue` and `axa_job_acts` made by `axa-sqlite-job-queue` 0.3.0 or
/// earlier, whose declarations lack the checks that refuse a NUL character in a tenant
/// id, a unique key, or an act's `by` and `reason`. SQLite cannot add a check to a
/// table, so each table is made again under another name, its rows copied with their
/// ids, the old one dropped, and the new one renamed, then its indexes and the acts'
/// triggers are made again. The acts keep their ids, and the next act's id stays above
/// every earlier one.
///
/// [`Queue::connect`] runs these, in its setup transaction, where
/// [`Queue::check`] finds the checks missing. A service on
/// [`Queue::connect_existing`] runs them once in a migration, in order and in one
/// transaction, after [`ADD_SAFE_TO_REPEAT`] where that was needed: they are not safe
/// to repeat, and are not among [`SETUP_STATEMENTS`]. A row that already holds a NUL
/// character fails its check, and the whole rebuild rolls back.
pub const ADD_NUL_CHECKS: [&str; 16] = [
    concat!("CREATE TABLE axa_queue_rebuilt ", queue_columns!()),
    "INSERT INTO axa_queue_rebuilt (id, name, args, status, error, attempts, max_attempts,
        priority, timeout_ms, tenant, unique_key, run_at, started_at, created_at, updated_at,
        safe_to_repeat)
    SELECT id, name, args, status, error, attempts, max_attempts,
        priority, timeout_ms, tenant, unique_key, run_at, started_at, created_at, updated_at,
        safe_to_repeat
    FROM axa_queue",
    "DROP TABLE axa_queue",
    "ALTER TABLE axa_queue_rebuilt RENAME TO axa_queue",
    SETUP_CLAIM_INDEX,
    SETUP_UNIQUE_INDEX,
    SETUP_STALE_INDEX,
    concat!("CREATE TABLE axa_job_acts_rebuilt ", acts_columns!()),
    "INSERT INTO axa_job_acts_rebuilt (id, job_id, job_name, act, attempts, by, reason, at)
    SELECT id, job_id, job_name, act, attempts, by, reason, at FROM axa_job_acts ORDER BY id",
    // An act's id never comes again, even past the largest kept.
    "INSERT INTO sqlite_sequence (name, seq)
    SELECT 'axa_job_acts_rebuilt', seq FROM sqlite_sequence WHERE name = 'axa_job_acts'
      AND NOT EXISTS (SELECT 1 FROM sqlite_sequence WHERE name = 'axa_job_acts_rebuilt')",
    "UPDATE sqlite_sequence SET seq = (SELECT max(seq) FROM sqlite_sequence
        WHERE name IN ('axa_job_acts', 'axa_job_acts_rebuilt'))
    WHERE name = 'axa_job_acts_rebuilt'",
    "DROP TABLE axa_job_acts",
    "ALTER TABLE axa_job_acts_rebuilt RENAME TO axa_job_acts",
    SETUP_ACTS_INDEX,
    SETUP_ACTS_UPDATE,
    SETUP_ACTS_DELETE,
];

/// The checks that refuse a NUL character, by table, as the declarations of
/// [`SETUP_STATEMENTS`] and [`ADD_NUL_CHECKS`] have them and older ones do not.
const NUL_CHECKS: [(&str, &str); 4] = [
    ("axa_queue", "instr(CAST(tenant AS BLOB), X'00') = 0"),
    ("axa_queue", "instr(CAST(unique_key AS BLOB), X'00') = 0"),
    ("axa_job_acts", "instr(CAST(by AS BLOB), X'00') = 0"),
    ("axa_job_acts", "instr(CAST(reason AS BLOB), X'00') = 0"),
];

/// The statements that make the queue's tables, in order, each safe to repeat. A
/// service whose role may not change the schema runs these in a migration, and calls
/// [`Queue::connect_existing`]. They need SQLite 3.38 or later, which sqlx bundles.
pub const SETUP_STATEMENTS: [&str; 9] = [
    SETUP,
    SETUP_CLAIM_INDEX,
    SETUP_UNIQUE_INDEX,
    SETUP_STALE_INDEX,
    SETUP_SCHEDULE,
    SETUP_ACTS,
    SETUP_ACTS_INDEX,
    SETUP_ACTS_UPDATE,
    SETUP_ACTS_DELETE,
];

/// The longest `by` or `reason` kept on an act, in characters.
pub const MAX_REASON_CHARS: usize = 200;

/// The shortest gap between heartbeats, so a zero setting cannot spin.
const MIN_HEARTBEAT: Duration = Duration::from_millis(20);

/// The least time one try at writing a job's result may take. A heartbeat shorter than
/// this, as a test has, must not cut every try short.
const RESULT_TRY: Duration = Duration::from_secs(5);

/// The longest wait between attempts.
const MAX_BACKOFF: Duration = Duration::from_hours(1);

/// The longest error text kept on a row.
const MAX_ERROR: usize = 1024;

/// How long to wait before the attempt after `attempts`, doubling each time.
#[must_use]
pub fn backoff(base: Duration, attempts: i32) -> Option<Duration> {
    let doublings = u32::try_from(attempts.checked_sub(1)?).ok()?;
    if base.is_zero() {
        return Some(Duration::ZERO);
    }
    // Even one nanosecond reaches an hour in 42 steps. Stop at the duration
    // limit rather than an arbitrary number of doublings (ARI-2).
    let mut wait = base.min(MAX_BACKOFF);
    for _ in 0..doublings {
        if wait == MAX_BACKOFF {
            break;
        }
        wait = wait.checked_mul(2).unwrap_or(MAX_BACKOFF).min(MAX_BACKOFF);
    }
    Some(wait)
}

/// The shortest delay a job may choose with [`RetryAfter`].
pub const MIN_RETRY_AFTER: Duration = Duration::from_secs(1);

/// A job's error that also says when to try it again, such as a receiver's
/// `Retry-After`. Return it as a handler's error: the next attempt waits `delay`,
/// which is from [`MIN_RETRY_AFTER`] to an hour, rather than the backoff. It still
/// counts as an attempt, so a job out of attempts fails as any other.
#[derive(Debug, Clone)]
pub struct RetryAfter {
    delay: Duration,
    reason: String,
}

impl RetryAfter {
    /// Try again after `delay`, keeping `reason` as the job's error.
    ///
    /// # Errors
    ///
    /// [`Error::OutOfRange`] when `delay` is under [`MIN_RETRY_AFTER`] or over an hour.
    /// It is refused, not held to those limits.
    pub fn new(delay: Duration, reason: impl Into<String>) -> Result<Self> {
        if !(MIN_RETRY_AFTER..=MAX_BACKOFF).contains(&delay) {
            return Err(Error::OutOfRange("retry after"));
        }
        Ok(Self {
            delay,
            reason: reason.into(),
        })
    }

    /// The delay the job asked for.
    #[must_use]
    pub const fn delay(&self) -> Duration {
        self.delay
    }
}

impl fmt::Display for RetryAfter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.reason)
    }
}

impl std::error::Error for RetryAfter {}

/// How a run failed: the text kept on the row, and any delay the job chose.
struct Failure {
    text: String,
    retry_in: Option<Duration>,
}

impl Failure {
    fn from_error<E: fmt::Display + 'static>(error: E) -> Self {
        let any: &dyn std::any::Any = &error;
        // A handler's own error, or one boxed, as `axa`'s workers hand theirs on.
        let retry_in = any
            .downcast_ref::<RetryAfter>()
            .or_else(|| {
                any.downcast_ref::<Box<dyn std::error::Error + Send + Sync>>()
                    .and_then(|boxed| boxed.downcast_ref::<RetryAfter>())
            })
            .map(RetryAfter::delay);
        Self {
            text: error.to_string(),
            retry_in,
        }
    }
}

impl From<String> for Failure {
    fn from(text: String) -> Self {
        Self {
            text,
            retry_in: None,
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// Spread `wait` over its upper half at random, so jobs that failed together do
/// not all try again at once. `None` when the spread does not fit a `Duration`.
#[must_use]
pub fn jittered(wait: Duration) -> Option<Duration> {
    // Below one million, so the spread is from one half to the whole of `wait`.
    let random = u32::try_from(Uuid::new_v4().as_u128() % 1_000_000).ok()?;
    wait.checked_mul(1_000_000_u32.checked_add(random)?)?
        .checked_div(2_000_000)
}

/// How long to wait before the attempt after `attempts`: the delay a job chose,
/// held between [`MIN_RETRY_AFTER`] and an hour, or else the doubling backoff
/// from `base`, jittered.
#[must_use]
pub fn retry_wait(base: Duration, attempts: i32, chosen: Option<Duration>) -> Option<Duration> {
    match chosen {
        // WRK-41: a delay a job chose is between the shortest and the longest wait, or
        // it has no wait.
        Some(delay) => (MIN_RETRY_AFTER..=MAX_BACKOFF)
            .contains(&delay)
            .then_some(delay),
        None => backoff(base, attempts).and_then(jittered),
    }
}

/// Cut `text` to at most [`MAX_ERROR`] bytes, on a character boundary, with U+FFFD in
/// place of each NUL, which a Postgres text column refuses.
fn cut(text: String) -> String {
    let mut text = if text.contains('\0') {
        text.replace('\0', "\u{FFFD}")
    } else {
        text
    };
    if text.len() > MAX_ERROR {
        let end = text.floor_char_boundary(MAX_ERROR);
        text.truncate(end);
    }
    text
}

/// Why a run is stopped when its times do not fit.
const TIMING: &str = "a time for the run is too large to compute";

/// When a worker stops a job it cannot report on: two heartbeats before another worker
/// may take it. `None` when the times do not fit. [`QueueOptions::check`] keeps
/// the heartbeat to a quarter of the stale time, so this is at half of it or later.
fn give_up_after(stale_minutes: i32, every: Duration) -> Option<Duration> {
    let stale = Duration::from_secs(u64::try_from(stale_minutes).ok()?.checked_mul(60)?);
    stale.checked_sub(every.checked_mul(2)?)
}

fn millis(duration: Duration) -> i64 {
    i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
}

fn micros(duration: Duration) -> i64 {
    i64::try_from(duration.as_micros()).unwrap_or(i64::MAX)
}

/// `?, ?, ?` for `count` values, as SQLite has no array to bind. Each `?` takes the
/// next number after those written before it, so place these last.
fn placeholders(count: usize) -> String {
    vec!["?"; count].join(", ")
}

/// A time kept as microseconds since the Unix epoch.
fn at(micros: i64) -> Result<Timestamp> {
    Timestamp::from_microsecond(micros).map_err(|_| Error::Job("a time out of range".to_string()))
}

/// A time that may be missing, kept as microseconds since the Unix epoch.
fn at_or_none(micros: Option<i64>) -> Result<Option<Timestamp>> {
    micros.map(at).transpose()
}

fn from_millis(millis: i64) -> Duration {
    Duration::from_millis(u64::try_from(millis).unwrap_or(0))
}

/// When a new job may first run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum When {
    Now,
    At(Timestamp),
    In(Duration),
}

/// A job to queue: its type, its arguments, and when and how it runs.
#[derive(Clone)]
pub struct NewJob {
    name: String,
    args: serde_json::Value,
    max_attempts: Option<i32>,
    safe_to_repeat: bool,
    priority: i16,
    when: When,
    timeout: Option<Duration>,
    tenant: Option<String>,
    unique_key: Option<String>,
}

impl fmt::Debug for NewJob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewJob")
            .field("name", &self.name)
            .field("max_attempts", &self.max_attempts)
            .field("safe_to_repeat", &self.safe_to_repeat)
            .field("priority", &self.priority)
            .field("when", &self.when)
            .field("timeout", &self.timeout)
            .field("tenant", &self.tenant)
            .field("unique_key", &self.unique_key)
            .finish_non_exhaustive()
    }
}

impl NewJob {
    /// A job for the handler named `name`, ready now, with the queue's limit on
    /// tries and priority zero.
    pub fn new(name: impl Into<String>, args: serde_json::Value) -> Self {
        Self {
            name: name.into(),
            args,
            max_attempts: None,
            safe_to_repeat: false,
            priority: 0,
            when: When::Now,
            timeout: None,
            tenant: None,
            unique_key: None,
        }
    }

    /// Queue this job only if no job of its name, tenant, and `key` is queued or
    /// running: otherwise queuing it adds nothing and answers the id of the one
    /// there, whose arguments, priority, and time stand. The key is a code, at most
    /// [`MAX_REASON_CHARS`] characters with no line breaks, such as `"sync:42"`, and
    /// is kept on the job's row, so it holds no secret or personal data. Enqueuing
    /// refuses any other key with [`Error::NotACode`].
    #[must_use]
    pub fn unique(mut self, key: impl Into<String>) -> Self {
        self.unique_key = Some(key.into());
        self
    }

    /// Run this job for `tenant`, the id an auth crate's `Tenant` gives, which its
    /// handler receives beside the arguments, so that it can open its own tenant
    /// transaction. Only a handler registered with [`Queue::handle_with_tenant`] runs
    /// it. Enqueuing refuses an id that is not a tenant id, with
    /// [`Error::NotATenant`].
    #[must_use]
    pub fn tenant(mut self, tenant: impl Into<String>) -> Self {
        self.tenant = Some(tenant.into());
        self
    }

    /// Stop a run of this job past `limit`, and count it as failed with the reason.
    /// A job has no time limit unless it is given one.
    #[must_use]
    pub const fn timeout(mut self, limit: Duration) -> Self {
        self.timeout = Some(limit);
        self
    }

    /// Tries this job gets, including the first, or the queue's when `None`.
    #[must_use]
    pub const fn max_attempts(mut self, max_attempts: Option<i32>) -> Self {
        self.max_attempts = max_attempts;
        self
    }

    /// Declare that this job's work may be done again after a run of it was lost,
    /// with part or all of the work done, or while the lost run still goes on. A lost
    /// job that says so is queued again if it has attempts left, which
    /// [`NewJob::max_attempts`] or [`QueueOptions::max_attempts`] gives, and fails
    /// otherwise. A job that does not say so waits for a person, in `needs_review`.
    #[must_use]
    pub const fn safe_to_repeat(mut self) -> Self {
        self.safe_to_repeat = true;
        self
    }

    /// Run ahead of ready jobs with a lower priority. Zero by default, and may be
    /// negative.
    #[must_use]
    pub const fn priority(mut self, priority: i16) -> Self {
        self.priority = priority;
        self
    }

    /// Run no sooner than `delay` from now, on the database's clock.
    #[must_use]
    pub const fn run_in(mut self, delay: Duration) -> Self {
        self.when = When::In(delay);
        self
    }

    /// Run no sooner than `at`.
    #[must_use]
    pub const fn run_at(mut self, at: Timestamp) -> Self {
        self.when = When::At(at);
        self
    }

    /// The handler this job is for.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The tenant this job runs for, if any.
    #[must_use]
    pub fn tenant_id(&self) -> Option<&str> {
        self.tenant.as_deref()
    }

    /// The key this job is unique by, if any.
    #[must_use]
    pub fn unique_key(&self) -> Option<&str> {
        self.unique_key.as_deref()
    }
}

/// The longest tenant id, which a DNS label also allows.
pub const MAX_TENANT_ID_LEN: usize = 63;

/// Whether `id` is a tenant id: lower-case ASCII letters, digits, and hyphens, not
/// starting or ending with a hyphen, from 1 to 63 characters, as a DNS label is, and as
/// the auth crates' `Tenant` holds. The table's check holds to the same rule.
#[must_use]
pub fn is_tenant_id(id: &str) -> bool {
    (1..=MAX_TENANT_ID_LEN).contains(&id.len())
        && !id.starts_with('-')
        && !id.ends_with('-')
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// SQLite exposes expression indexes as SQL. Compare the definition made by
/// setup and reject competing unique indexes on these columns. The primary
/// key has no expression and cannot be a candidate for this conflict target.
async fn check_unique_index<'e, E: SqliteExecutor<'e>>(executor: E) -> Result<()> {
    let definitions: Vec<String> = sqlx::query_scalar(
        "SELECT s.sql FROM pragma_index_list('axa_queue') i
         JOIN sqlite_schema s ON s.name = i.name AND s.type = 'index'
         WHERE i.[unique] = 1 AND (i.name = 'axa_queue_unique' OR
           (s.sql LIKE '%tenant%' AND EXISTS (
              SELECT count(*) FROM pragma_index_xinfo(i.name) WHERE key = 1
              HAVING count(*) = 3 AND sum(name = 'name') = 1
                AND sum(name = 'unique_key') = 1 AND sum(cid = -2) = 1)))",
    )
    .fetch_all(executor)
    .await?;
    let expected = SETUP_UNIQUE_INDEX.replace("IF NOT EXISTS ", "");
    let valid = matches!(definitions.as_slice(), [sql] if sql.split_whitespace().eq(expected.split_whitespace()));
    if !valid {
        return Err(Error::Database(sqlx::Error::Configuration(
            "axa_queue_unique must cover only queued and running jobs. Check for conflicting unique indexes and run SETUP_STATEMENTS".into(),
        )));
    }
    Ok(())
}

/// Add `job` on `executor`, usually the caller's transaction, and return its id.
/// The job then commits or rolls back with the transaction. A job with a
/// [`NewJob::unique`] key that is already queued or running adds nothing, and the id
/// is that job's.
///
/// # Errors
///
/// Fails on a database error, with [`Error::NotATenant`] for a tenant that is not a
/// tenant id, and with [`Error::NotACode`] for a key that is not a code, before
/// anything is written.
pub async fn enqueue_on<'e, E: SqliteExecutor<'e>>(executor: E, job: &NewJob) -> Result<Uuid> {
    check_job(job)?;
    let id = Uuid::new_v4();
    let (at, delay) = match job.when {
        When::Now => (None, 0),
        When::At(at) => (Some(at.as_microsecond()), 0),
        When::In(delay) => (None, micros(delay)),
    };
    let query = sqlx::query(if job.unique_key.is_some() {
        ENQUEUE_UNIQUE
    } else {
        ENQUEUE
    })
    .bind(id)
    .bind(&job.name)
    .bind(&job.args)
    .bind(job.max_attempts)
    .bind(job.priority)
    .bind(at)
    .bind(delay)
    .bind(job.timeout.map(millis))
    .bind(job.tenant.as_deref())
    .bind(job.safe_to_repeat);
    if let Some(key) = job.unique_key.as_deref() {
        let row = query
            .bind(key)
            .fetch_optional(executor)
            .await?
            .ok_or_else(|| {
                sqlx::Error::Configuration(
                    "a unique index on axa_queue still holds a finished job's key".into(),
                )
            })?;
        Ok(row.try_get("id")?)
    } else {
        // A trigger can skip the insert without an error.
        if query.execute(executor).await?.rows_affected() != 1 {
            return Err(sqlx::Error::RowNotFound.into());
        }
        Ok(id)
    }
}

/// Add every job in `jobs` on `connection`, returning their ids in order.
/// In a transaction opened through sqlx, a savepoint keeps the batch together.
/// On a bare connection a database error can leave earlier inserts committed.
/// Use [`Queue::enqueue_all`] to open a transaction for the batch.
///
/// # Errors
///
/// Fails on invalid job data or a database error. If the database aborts the
/// whole transaction, start a new one.
pub async fn enqueue_all_on(
    connection: &mut SqliteConnection,
    jobs: &[NewJob],
) -> Result<Vec<Uuid>> {
    if !sqlx::Connection::is_in_transaction(connection) {
        // Leave control of any transaction opened outside sqlx to the caller.
        // Check the entire batch before a bare connection can commit a prefix.
        jobs.iter().try_for_each(check_job)?;
        return enqueue_batch(connection, jobs).await;
    }
    let mut point = sqlx::Acquire::begin(&mut *connection).await?;
    let ids = enqueue_batch(&mut point, jobs).await?;
    point.commit().await?;
    Ok(ids)
}

async fn enqueue_batch(connection: &mut SqliteConnection, jobs: &[NewJob]) -> Result<Vec<Uuid>> {
    let mut ids = Vec::with_capacity(jobs.len());
    for job in jobs {
        ids.push(enqueue_on(&mut *connection, job).await?);
    }
    Ok(ids)
}

/// Refuse a job that the table would not take.
fn check_job(job: &NewJob) -> Result<()> {
    if job
        .tenant
        .as_deref()
        .is_some_and(|tenant| !is_tenant_id(tenant))
    {
        return Err(Error::NotATenant);
    }
    if let Some(key) = job.unique_key.as_deref() {
        check_code(key, "unique key")?;
    }
    if job.max_attempts.is_some_and(|attempts| attempts < 1_i32) {
        return Err(Error::OutOfRange("max_attempts"));
    }
    Ok(())
}

/// Refuse who or why for a person's act unless it is a code.
fn check_code(text: &str, what: &'static str) -> Result<()> {
    if text.is_empty()
        || text.chars().count() > MAX_REASON_CHARS
        || text.chars().any(char::is_control)
    {
        Err(Error::NotACode { what })
    } else {
        Ok(())
    }
}

/// Cancel the job `id` if it is still queued, as an act of `by`, for `reason`, kept in
/// `axa_job_acts` in the caller's transaction, so that the caller's own audit row
/// commits with it. Answers whether it was cancelled. A job already claimed runs on:
/// cancelling cannot stop work in progress. A job in any other state, or no such job,
/// changes nothing and writes no act.
///
/// The job's row stays locked until the transaction ends, so keep it short.
///
/// # Errors
///
/// A missing or incorrect job change or audit record rolls back this act
/// and returns an error.
/// If SQLite ends the entire transaction, start a new one. Also fails
/// with [`Error::NotACode`] when `by` or `reason` is empty, longer than
/// [`MAX_REASON_CHARS`], or has a line break, before anything is written.
pub async fn cancel(
    transaction: &mut Transaction<'_, Sqlite>,
    id: Uuid,
    by: &str,
    reason: &str,
) -> Result<bool> {
    act(transaction, Wanted::Cancel, id, by, reason).await
}

/// Queue the job `id` again, now, for one more try, if it failed or waits for review,
/// as an act of `by`, for `reason`, kept in `axa_job_acts` in the caller's
/// transaction. The act is [`ActKind::Retried`] for a failed job and
/// [`ActKind::Released`] for one in review. Answers whether it was queued again. A job
/// in any other state, or no such job, changes nothing and writes no act. Its last
/// error stays until it next runs.
///
/// # Errors
///
/// A missing or incorrect job change or audit record rolls back this act
/// and returns an error.
/// If SQLite ends the entire transaction, start a new one. Also fails
/// with [`Error::NotACode`] when `by` or `reason` is empty, longer than
/// [`MAX_REASON_CHARS`], or has a line break, before anything is written.
pub async fn retry(
    transaction: &mut Transaction<'_, Sqlite>,
    id: Uuid,
    by: &str,
    reason: &str,
) -> Result<bool> {
    act(transaction, Wanted::Retry, id, by, reason).await
}

/// Which act a person asked for.
#[derive(Clone, Copy)]
enum Wanted {
    Cancel,
    Retry,
}

/// When the act applies to the job's state, change the job and keep the act, all in
/// the caller's transaction. The change is the transaction's first write, so it
/// holds SQLite's write lock from there until the transaction ends.
async fn act(
    transaction: &mut Transaction<'_, Sqlite>,
    wanted: Wanted,
    id: Uuid,
    by: &str,
    reason: &str,
) -> Result<bool> {
    check_code(by, "by")?;
    check_code(reason, "reason")?;
    let tries: &[(&'static str, Option<&str>, &str)] = match wanted {
        Wanted::Cancel => &[(CANCEL, None, "cancelled")],
        Wanted::Retry => &[
            (RETRY_FAILED, Some("failed"), "retried"),
            (RETRY_FAILED, Some("needs_review"), "released"),
        ],
    };
    // ABORT rolls back only the failing statement, so keep the preceding
    // change under a savepoint. Dropping it also covers an interrupted insert.
    let mut point = sqlx::Acquire::begin(&mut **transaction).await?;
    for (statement, from, act) in tries {
        let mut query = sqlx::query(*statement).bind(id);
        if let Some(from) = from {
            query = query.bind(*from);
        }
        let Some(row) = query.fetch_optional(&mut *point).await? else {
            let pending = match from {
                Some(status) => sqlx::query(RETRY_PENDING).bind(id).bind(*status),
                None => sqlx::query(CANCEL_PENDING).bind(id),
            };
            if pending.fetch_optional(&mut *point).await?.is_some() {
                point.rollback().await?;
                return Err(Error::Job("the database skipped the job change".into()));
            }
            continue;
        };
        let name: String = row.try_get("name")?;
        let attempts: i32 = row.try_get("attempts")?;
        let kept = sqlx::query(ACT_KEEP)
            .bind(id)
            .bind(&name)
            .bind(*act)
            .bind(attempts)
            .bind(by)
            .bind(reason)
            .execute(&mut *point)
            .await?;
        if kept.rows_affected() != 1
            || sqlx::query(ACT_CHECK)
                .bind(id)
                .bind(kept.last_insert_rowid())
                .bind(*act)
                .bind(by)
                .bind(reason)
                .bind(name)
                .bind(attempts)
                .fetch_optional(&mut *point)
                .await?
                .is_none()
        {
            point.rollback().await?;
            return Err(Error::Job(
                "the job and its act did not match the request".into(),
            ));
        }

        point.commit().await?;
        return Ok(true);
    }
    point.commit().await?;
    Ok(false)
}

/// What a person did to a job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ActKind {
    /// Cancelled it while it was queued.
    Cancelled,
    /// Queued it again after it failed.
    Retried,
    /// Released it from review, to run again.
    Released,
}

impl ActKind {
    fn parse(text: &str) -> Result<Self> {
        match text {
            "cancelled" => Ok(Self::Cancelled),
            "retried" => Ok(Self::Retried),
            "released" => Ok(Self::Released),
            _ => Err(Error::Job("an act with an unknown kind".to_string())),
        }
    }
}

/// One act of a person on a job, as `axa_job_acts` keeps it. It outlives the job's
/// row, which retention deletes.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Act {
    /// The act's row. It rises with each act.
    pub id: i64,
    /// The job it was done to.
    pub job_id: Uuid,
    /// The handler that job is for.
    pub job_name: String,
    /// What was done.
    pub kind: ActKind,
    /// The job's runs so far when it was done.
    pub attempts: i32,
    /// Who did it, as the service named them.
    pub by: String,
    /// Why, as a short code.
    pub reason: String,
    /// When, on the database's clock.
    pub at: Timestamp,
}

/// Where a job is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState {
    /// Waiting to be claimed, now or at its time.
    Queued,
    /// Claimed by a job loop.
    Running,
    /// Finished.
    Completed,
    /// Out of tries, or given up on.
    Failed,
    /// Cancelled before it ran.
    Cancelled,
    /// Its run lost its claim and was stopped, so it may have run in part or
    /// twice. It is never retried by itself: a person looks, and calls
    /// [`retry()`] to release it.
    NeedsReview,
}

impl JobState {
    fn parse(text: &str) -> Result<Self> {
        match text {
            "queued" => Ok(Self::Queued),
            "running" => Ok(Self::Running),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            "cancelled" => Ok(Self::Cancelled),
            "needs_review" => Ok(Self::NeedsReview),
            _ => Err(Error::Job("a job row with an unknown status".to_string())),
        }
    }
}

/// What the queue knows of one job. Its arguments are left out.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct JobInfo {
    /// The job's id.
    pub id: Uuid,
    /// The handler it is for.
    pub name: String,
    /// Where it is.
    pub state: JobState,
    /// Runs so far, including one in progress.
    pub attempts: i32,
    /// Its own limit on tries, or `None` for the queue's.
    pub max_attempts: Option<i32>,
    /// Its priority.
    pub priority: i16,
    /// Its time limit, if it was given one.
    pub timeout: Option<Duration>,
    /// The tenant it runs for, if any.
    pub tenant: Option<String>,
    /// The key it is unique by while queued or running, if any.
    pub unique_key: Option<String>,
    /// The text of its last failure. For operators only: it is whatever the job's
    /// error said.
    pub error: Option<String>,
    /// When it may run next, or last could.
    pub run_at: Timestamp,
    /// When its latest run started.
    pub started_at: Option<Timestamp>,
    /// When it was queued.
    pub created_at: Timestamp,
    /// When its row last changed.
    pub updated_at: Timestamp,
}

/// How many jobs are in each state, for metrics.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub struct Counts {
    /// Queued and due.
    pub ready: i64,
    /// Queued for a later time.
    pub waiting: i64,
    /// Claimed and running.
    pub running: i64,
    /// Finished, and not yet deleted by retention.
    pub completed: i64,
    /// Failed, and not yet deleted by retention.
    pub failed: i64,
    /// Cancelled, and not yet deleted by retention.
    pub cancelled: i64,
    /// Stopped after losing their claim, waiting for a person. Never deleted by
    /// retention.
    pub needs_review: i64,
    /// Seconds the oldest ready job has waited, or zero. A rising value means jobs
    /// are not being run.
    pub oldest_ready_seconds: f64,
}

/// A job queued every interval, or at the times a cron pattern names. See
/// [Schedules](crate#schedules).
#[derive(Clone)]
pub struct Schedule {
    name: String,
    times: Times,
    first: Option<Timestamp>,
    job: NewJob,
}

/// When a schedule is due.
#[derive(Clone)]
enum Times {
    Every(Duration),
    /// The parsed pattern, and the pattern as written, which `croner` would rewrite.
    Cron(Box<croner::Cron>, String),
}

impl Times {
    fn interval(&self) -> Option<Duration> {
        match self {
            Self::Every(interval) => Some(*interval),
            Self::Cron(..) => None,
        }
    }

    fn pattern(&self) -> Option<&str> {
        match self {
            Self::Every(_) => None,
            Self::Cron(_, pattern) => Some(pattern),
        }
    }
}

/// The time after `now` a cron pattern names, in UTC, or `None` when the pattern has no
/// more occurrences.
fn next_after(cron: &croner::Cron, now: Timestamp) -> Result<Option<Timestamp>> {
    match cron.find_next_occurrence(&InUtc(now), false) {
        Ok(next) => Ok(Some(next.0)),
        Err(croner::errors::CronError::TimeSearchLimitExceeded) => Ok(None),
        Err(error) => Err(Error::Job(format!(
            "the cron pattern has no next time: {error}"
        ))),
    }
}

/// Whether a cron pattern named any time up to `now`, so that one with none to come has
/// ended, and is not one that can never match.
fn matched_before(cron: &croner::Cron, now: Timestamp) -> bool {
    cron.find_previous_occurrence(&InUtc(now), true).is_ok()
}

/// An instant as `croner` reads it, on a wall clock in UTC, which has no daylight
/// saving, so every wall clock time is one instant. `croner`'s own `jiff` support is for
/// an older `jiff`, so the crate gives it this one time zone itself.
#[derive(Clone, Copy)]
struct InUtc(Timestamp);

impl croner::CronDateTime for InUtc {
    fn to_civil(&self) -> croner::CivilDateTime {
        let time = jiff::tz::TimeZone::UTC.to_datetime(self.0);
        croner::CivilDateTime::new(
            croner::CivilDate::from_parts_unchecked(
                i32::from(time.year()),
                time.month().unsigned_abs().into(),
                time.day().unsigned_abs().into(),
            ),
            croner::CivilTime::from_parts_unchecked(
                time.hour().unsigned_abs().into(),
                time.minute().unsigned_abs().into(),
                time.second().unsigned_abs().into(),
            ),
        )
    }

    fn civil_weekday(&self) -> croner::Weekday {
        let day = jiff::tz::TimeZone::UTC
            .to_datetime(self.0)
            .weekday()
            .to_sunday_zero_offset();
        croner::Weekday::from_days_from_sunday(day.unsigned_abs().into())
    }

    fn resolve_civil(
        &self,
        civil: croner::CivilDateTime,
    ) -> Result<croner::Resolution<Self>, croner::errors::CronError> {
        let part =
            |value: u32| i8::try_from(value).map_err(|_| croner::errors::CronError::InvalidDate);
        let year =
            i16::try_from(civil.year()).map_err(|_| croner::errors::CronError::InvalidDate)?;
        let time = jiff::civil::DateTime::new(
            year,
            part(civil.month())?,
            part(civil.day())?,
            part(civil.hour())?,
            part(civil.minute())?,
            part(civil.second())?,
            0,
        )
        .and_then(|time| jiff::tz::TimeZone::UTC.to_timestamp(time))
        .map_err(|_| croner::errors::CronError::InvalidDate)?;
        Ok(croner::Resolution::Single(Self(time)))
    }

    fn checked_add_seconds(&self, seconds: i64) -> Option<Self> {
        self.0
            .checked_add(jiff::SignedDuration::from_secs(seconds))
            .ok()
            .map(Self)
    }

    fn cmp_instant(&self, other: &Self) -> std::cmp::Ordering {
        self.0.cmp(&other.0)
    }
}

impl fmt::Debug for Schedule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Schedule")
            .field("name", &self.name)
            .field("interval", &self.times.interval())
            .field("cron", &self.times.pattern())
            .field("first", &self.first)
            .field("job", &self.job)
            .finish()
    }
}

impl Schedule {
    /// Queue `job` every `interval`, under the schedule name `name`. The name keys
    /// its row, so keep it stable across releases. A delay set on `job` is ignored.
    ///
    /// # Errors
    ///
    /// [`Error::Schedule`] when the name is empty or over 200 characters, or the
    /// interval is under a second, or the job cannot be queued, as with a unique key that
    /// is not a code: these are mistakes in code, found at boot.
    pub fn every(name: impl Into<String>, interval: Duration, job: NewJob) -> Result<Self> {
        let name = checked_name(name.into())?;
        if interval < Duration::from_secs(1) {
            return Err(Error::Schedule(format!(
                "the schedule {name} needs an interval of at least a second"
            )));
        }
        Ok(Self {
            times: Times::Every(interval),
            first: None,
            job: scheduled_job(&name, job)?,
            name,
        })
    }

    /// Queue `job` at each time the cron `pattern` names, in UTC on the database's
    /// clock, under the schedule name `name`. The pattern has five fields, minute to
    /// day of week, or six with seconds first, as `croner` reads them: `"0 2 * * *"` is
    /// 02:00 each day, and `"0 9 * * MON-FRI"` 09:00 each weekday. A delay set on `job`
    /// is ignored. The first time is the pattern's next after the row is made.
    ///
    /// # Errors
    ///
    /// [`Error::Schedule`] when the name is empty or over 200 characters, or the
    /// pattern does not parse or can never match, such as the 30th of February, or the job
    /// cannot be queued: these are mistakes in code, found at boot. A pattern limited to
    /// years that are over is not one: its schedule has ended, a warning is logged, and it
    /// queues nothing but a last time still due.
    pub fn cron(name: impl Into<String>, pattern: &str, job: NewJob) -> Result<Self> {
        let name = checked_name(name.into())?;
        if pattern.len() > 255 {
            return Err(Error::Schedule(format!(
                "the schedule {name} has a cron pattern over 255 bytes"
            )));
        }
        let cron: croner::Cron = pattern.parse().map_err(|error| {
            Error::Schedule(format!(
                "the schedule {name} has a bad cron pattern: {error}"
            ))
        })?;
        let now = Timestamp::now();
        match next_after(&cron, now) {
            Ok(Some(_)) => {}
            Ok(None) if matched_before(&cron, now) => tracing::warn!(
                schedule = %name,
                pattern,
                "cron schedule has ended, as its pattern names no time to come: remove it, or \
                 change its year if that is a mistake"
            ),
            Ok(None) | Err(_) => {
                return Err(Error::Schedule(format!(
                    "the cron pattern of the schedule {name} can never match"
                )));
            }
        }
        Ok(Self {
            times: Times::Cron(Box::new(cron), pattern.to_string()),
            first: None,
            job: scheduled_job(&name, job)?,
            name,
        })
    }

    /// The first due time, used only when the schedule's row is made. With an
    /// interval of 24 hours and a first time at 02:00 UTC, the job runs at 02:00
    /// each day. Without one, the first is as soon as the row is made. A cron
    /// schedule's first time is its pattern's, and it ignores this.
    #[must_use]
    pub const fn first_at(mut self, first: Timestamp) -> Self {
        self.first = Some(first);
        self
    }

    /// The schedule's interval, or `None` for a cron schedule.
    #[must_use]
    pub fn interval(&self) -> Option<Duration> {
        self.times.interval()
    }

    /// The schedule's cron pattern, or `None` for one every interval.
    #[must_use]
    pub fn cron_pattern(&self) -> Option<&str> {
        self.times.pattern()
    }

    /// The schedule's name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// A busy schedule still advances, keeping its previous job id.
    async fn enqueue_if_idle(
        &self,
        connection: &mut SqliteConnection,
        last_job: Option<Uuid>,
    ) -> Result<Option<Uuid>> {
        if let Some(last) = last_job
            && sqlx::query_scalar::<_, i64>(SCHEDULE_BUSY)
                .bind(last)
                .fetch_one(&mut *connection)
                .await?
                != 0
        {
            tracing::info!(schedule = %self.name, "schedule skipped, its last job has not finished");
            return Ok(None);
        }
        enqueue_on(connection, &self.job).await.map(Some)
    }
}

/// The job a schedule named `name` queues, refused at boot if no tick could queue it, and
/// with no delay of its own.
fn scheduled_job(name: &str, job: NewJob) -> Result<NewJob> {
    check_job(&job).map_err(|error| {
        Error::Schedule(format!(
            "the schedule {name} has a job that cannot be queued: {error}"
        ))
    })?;
    Ok(NewJob {
        when: When::Now,
        ..job
    })
}

/// Refuse a schedule name that is empty or over 200 characters.
fn checked_name(name: String) -> Result<String> {
    if name.is_empty() || name.chars().count() > 200 {
        return Err(Error::Schedule(
            "a schedule name must be 1 to 200 characters".to_string(),
        ));
    }
    Ok(name)
}

/// What the table holds of one schedule.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ScheduleInfo {
    /// Its name.
    pub name: String,
    /// Its interval, as the code last had it, or `None` for a cron schedule.
    pub interval: Option<Duration>,
    /// Its cron pattern, as the code last had it, or `None` for one every interval.
    pub cron: Option<String>,
    /// When it is next due.
    pub due_at: Timestamp,
    /// The last job it queued.
    pub last_job: Option<Uuid>,
    /// That job's state, unless retention deleted it.
    pub last_state: Option<JobState>,
    /// That job's last failure text. For operators only.
    pub last_error: Option<String>,
    /// When a live process last had it in code, to within a minute.
    pub seen_at: Timestamp,
    /// When it was archived, as no live process had it in code. An archived
    /// schedule queues nothing, and a schedule of that name in code restores it.
    pub archived_at: Option<Timestamp>,
    /// When a cron schedule ran its final occurrence and has no more times to come.
    pub ended_at: Option<Timestamp>,
    /// When its row was made.
    pub created_at: Timestamp,
}

/// Queue tuning.
#[derive(Debug, Clone)]
pub struct QueueOptions {
    /// Concurrent job loops, so the most jobs this process runs at once.
    pub workers: usize,
    /// Sleep between polls of an empty queue, and between schedule ticks.
    pub poll_interval: Duration,
    /// A running job not heard from for this many minutes is assumed lost with
    /// its worker.
    pub stale_minutes: i32,
    /// How often a running job reports in: at least 20 ms, and at most a quarter of
    /// `stale_minutes`. [`QueueOptions::check`] refuses anything else.
    pub heartbeat_interval: Duration,
    /// Tries a job gets, including the first, unless it has its own limit. One
    /// means no retries.
    pub max_attempts: i32,
    /// The wait before the first retry.
    pub retry_backoff: Duration,
    /// Days to keep finished and cancelled rows.
    pub retention_days: i32,
    /// How often to recover stale jobs and delete old rows.
    pub maintenance_interval: Duration,
}

impl QueueOptions {
    /// Whether these settings can run a queue. A setting out of range is refused here,
    /// not held to a limit.
    ///
    /// # Errors
    ///
    /// [`Error::OutOfRange`], naming the setting: `workers` that do not fit a `u32`;
    /// `stale_minutes` under one or too many to count in seconds; a
    /// `heartbeat_interval` under 20 ms or over a quarter of `stale_minutes`, so that a
    /// run gives up two heartbeats before it is stale, and no earlier than half of it;
    /// zero `poll_interval` or `maintenance_interval`; `max_attempts` under one; or
    /// negative `retention_days`.
    pub fn check(&self) -> Result<()> {
        if u32::try_from(self.workers).is_err() {
            return Err(Error::OutOfRange("workers"));
        }
        let stale = u64::try_from(self.stale_minutes)
            .ok()
            .filter(|minutes| *minutes >= 1 && *minutes <= 5_256_000)
            .and_then(|minutes| minutes.checked_mul(60))
            .map(Duration::from_secs)
            .ok_or(Error::OutOfRange("stale_minutes"))?;
        let fits = self.heartbeat_interval >= MIN_HEARTBEAT
            && self
                .heartbeat_interval
                .checked_mul(4)
                .is_some_and(|four| four <= stale);
        if !fits {
            return Err(Error::OutOfRange("heartbeat_interval"));
        }
        if self.poll_interval.is_zero() {
            return Err(Error::OutOfRange("poll_interval"));
        }
        if self.maintenance_interval.is_zero() {
            return Err(Error::OutOfRange("maintenance_interval"));
        }
        if self.max_attempts < 1_i32 {
            return Err(Error::OutOfRange("max_attempts"));
        }
        if !(0_i32..=36_500_i32).contains(&self.retention_days) {
            return Err(Error::OutOfRange("retention_days"));
        }
        Ok(())
    }
}

impl Default for QueueOptions {
    fn default() -> Self {
        Self {
            workers: 2,
            poll_interval: Duration::from_secs(1),
            stale_minutes: 60,
            heartbeat_interval: Duration::from_mins(1),
            max_attempts: 1,
            retry_backoff: Duration::from_secs(30),
            retention_days: 7,
            maintenance_interval: Duration::from_mins(5),
        }
    }
}

/// A SQLite-backed job queue.
pub struct Queue {
    pool: SqlitePool,
    handlers: HashMap<String, Handler>,
    limits: HashMap<String, Arc<Semaphore>>,
    schedules: Vec<Schedule>,
    synced: tokio::sync::Mutex<HashMap<String, tokio::time::Instant>>,
    options: QueueOptions,
}

impl fmt::Debug for Queue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Queue")
            .field("handlers", &self.handlers.len())
            .field("limits", &self.limits.len())
            .field("schedules", &self.schedules.len())
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

/// A claimed job, as `run_one` holds it.
struct Claimed {
    id: Uuid,
    name: String,
    args: serde_json::Value,
    attempts: i32,
    limit: i32,
    timeout: Option<Duration>,
    tenant: Option<String>,
}

/// What a run's row is to say, now that the run is over.
enum Ending {
    Completed,
    Failed(String),
    /// Failed with this text, to be tried again after this wait.
    Retry(String, Duration),
    /// Claimed as the process was told to stop, and never started.
    Returned,
}

impl Ending {
    /// Whether `job`, read back after a write that may have been made, says this for the
    /// run numbered `attempts`. A later run follows only from a queued job, which is what
    /// `Retry` and `Returned` leave.
    fn is_on(&self, job: &JobInfo, attempts: i32) -> bool {
        match self {
            Self::Completed => job.state == JobState::Completed && job.attempts == attempts,
            Self::Failed(text) => {
                job.state == JobState::Failed
                    && job.attempts == attempts
                    && job.error.as_deref() == Some(text)
            }
            Self::Retry(..) | Self::Returned => {
                job.attempts > attempts || job.state == JobState::Queued
            }
        }
    }
}

/// What the database kept of a heartbeat.
enum Heartbeat {
    Renewed,
    Skipped,
    Lost,
}

/// How a run ended.
enum Outcome {
    /// The job answered, or failed, timed out, or panicked, with this text.
    Done(Result<(), Failure>),
    /// The run lost its claim and was stopped, for this reason.
    Lost(String),
}

impl Queue {
    /// A queue on `pool`, checking and changing nothing. Call [`Queue::check`] at
    /// boot. Give the pool at least `workers + 2` connections.
    ///
    /// # Errors
    ///
    /// [`Error::OutOfRange`] when `options` fail [`QueueOptions::check`].
    pub fn from_pool(pool: SqlitePool, options: QueueOptions) -> Result<Self> {
        options.check()?;
        Ok(Self {
            pool,
            handlers: HashMap::new(),
            limits: HashMap::new(),
            schedules: Vec::new(),
            synced: tokio::sync::Mutex::new(HashMap::new()),
            options,
        })
    }

    /// Open a pool sized for the job loops, without touching the schema.
    async fn open(uri: &str, options: QueueOptions, create_if_missing: bool) -> Result<Self> {
        options.check()?;
        let loops = u32::try_from(options.workers).map_err(|_| Error::OutOfRange("workers"))?;
        let connect = uri
            .parse::<SqliteConnectOptions>()?
            .create_if_missing(create_if_missing)
            .journal_mode(SqliteJournalMode::Wal)
            .busy_timeout(Duration::from_secs(5));
        let mut pool = SqlitePoolOptions::new()
            .max_connections(loops.checked_add(2).ok_or(Error::Overflow("connections"))?);
        if uri.contains(":memory:") || uri.contains("mode=memory") {
            // The database goes with its last connection, so they are kept, however idle
            // or old.
            pool = pool.idle_timeout(None).max_lifetime(None);
        }
        let pool = pool.connect_with(connect).await?;
        Self::from_pool(pool, options)
    }

    /// Connect to tables that a migration made, and change no schema, for a database
    /// role that may not. A migration runs [`SETUP_STATEMENTS`].
    ///
    /// # Errors
    ///
    /// Fails when the database cannot be reached, a table is missing or out of date,
    /// or a trigger of `axa_job_acts` is missing or not set to fire always, so a
    /// service finds out at boot rather than at its first job. There is no way to run
    /// without the triggers.
    pub async fn connect_existing(uri: &str, options: QueueOptions) -> Result<Self> {
        let queue = Self::open(uri, options, false).await?;
        queue.check().await?;
        Ok(queue)
    }

    /// Connect and create the tables if needed, which runs DDL at boot. Use
    /// [`Queue::connect_existing`] where a service's role may not.
    ///
    /// # Errors
    ///
    /// Fails when the database cannot be reached or the tables not created.
    pub async fn connect(uri: &str, options: QueueOptions) -> Result<Self> {
        let queue = Self::open(uri, options, true).await?;
        // Two services booting together run setup one at a time: a write
        // transaction from the start holds the file's write lock.
        let mut setup = queue.pool.begin_with(IMMEDIATE).await?;
        run_setup(&mut setup).await?;
        let has_column: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('axa_queue')
                WHERE name = 'safe_to_repeat')",
        )
        .fetch_one(&mut *setup)
        .await?;
        if !has_column {
            sqlx::raw_sql(ADD_SAFE_TO_REPEAT)
                .execute(&mut *setup)
                .await?;
        }
        let has_ended: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('axa_schedule')
                WHERE name = 'ended_at')",
        )
        .fetch_one(&mut *setup)
        .await?;
        if !has_ended {
            sqlx::raw_sql(ADD_SCHEDULE_ENDED)
                .execute(&mut *setup)
                .await?;
        }
        if !lacking_nul_checks(&mut *setup).await?.is_empty() {
            for statement in ADD_NUL_CHECKS {
                sqlx::raw_sql(statement).execute(&mut *setup).await?;
            }
        }
        check_unique_index(&mut *setup).await?;
        setup.commit().await?;
        Ok(queue)
    }

    /// Check that the tables exist and are up to date, and that the triggers of
    /// `axa_job_acts` are there and set to fire always.
    ///
    /// # Errors
    ///
    /// Fails when the database cannot be reached, a table is missing or out of date,
    /// or a trigger is missing or turned off.
    pub async fn check(&self) -> Result<()> {
        sqlx::query(
            "SELECT attempts, max_attempts, priority, timeout_ms, tenant, unique_key, safe_to_repeat FROM axa_queue LIMIT 0",
        )
        .execute(&self.pool)
        .await?;
        sqlx::query(
            "SELECT name, due_at, last_job, interval_ms, cron, seen_at, archived_at, ended_at FROM axa_schedule LIMIT 0",
        )
            .execute(&self.pool)
            .await?;
        sqlx::query(
            "SELECT id, job_id, job_name, act, attempts, by, reason, at FROM axa_job_acts LIMIT 0",
        )
        .execute(&self.pool)
        .await?;
        let present: Vec<String> = sqlx::query_scalar(PRESENT_TRIGGERS)
            .fetch_all(&self.pool)
            .await?;
        let missing: Vec<&str> = ACTS_TRIGGERS
            .into_iter()
            .filter(|name| !present.iter().any(|have| have == name))
            .collect();
        check_unique_index(&self.pool).await?;
        if !missing.is_empty() {
            return Err(Error::Database(sqlx::Error::Configuration(
                format!(
                    "the job queue is missing {}: run SETUP_STATEMENTS",
                    missing.join(", ")
                )
                .into(),
            )));
        }
        let lacking = lacking_nul_checks(&self.pool).await?;
        if lacking.is_empty() {
            Ok(())
        } else {
            Err(Error::Database(sqlx::Error::Configuration(
                format!(
                    "the job queue's {} predate its checks for NUL characters: run ADD_NUL_CHECKS once",
                    lacking.join(" and ")
                )
                .into(),
            )))
        }
    }

    /// The pool, for a service's own queries or [`enqueue_on`] outside a
    /// transaction.
    #[must_use]
    pub const fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// The options this queue runs with.
    #[must_use]
    pub const fn options(&self) -> &QueueOptions {
        &self.options
    }

    /// Run `handler` for jobs named `name`. Its error text is kept on the job's
    /// row. Registering a name again replaces its handler.
    ///
    /// A job queued for a tenant, with [`NewJob::tenant`], is failed rather than run
    /// here, as this handler would run it with no tenant: register a handler that
    /// takes one with [`Queue::handle_with_tenant`].
    pub fn handle<F, Fut, E>(&mut self, name: impl Into<String>, handler: F)
    where
        F: Fn(serde_json::Value) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = std::result::Result<(), E>> + Send + 'static,
        E: fmt::Display + 'static,
    {
        let handler = Arc::new(handler);
        let run: Handler = Arc::new(move |tenant, args| {
            if tenant.is_some() {
                return Box::pin(std::future::ready(Err(NO_TENANT_HANDLER
                    .to_string()
                    .into())));
            }
            let handler = Arc::clone(&handler);
            Box::pin(async move { handler(args).await.map_err(Failure::from_error) })
        });
        self.handlers.insert(name.into(), run);
    }

    /// Run `handler` for jobs named `name`, handing it the job's tenant, or `None` for
    /// a job queued with none, beside its arguments, so that it can open its own
    /// tenant transaction. Claiming stays fair across jobs, not tenants. Registering a
    /// name again replaces its handler.
    pub fn handle_with_tenant<F, Fut, E>(&mut self, name: impl Into<String>, handler: F)
    where
        F: Fn(Option<String>, serde_json::Value) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = std::result::Result<(), E>> + Send + 'static,
        E: fmt::Display + 'static,
    {
        let handler = Arc::new(handler);
        let run: Handler = Arc::new(move |tenant, args| {
            let handler = Arc::clone(&handler);
            Box::pin(async move { handler(tenant, args).await.map_err(Failure::from_error) })
        });
        self.handlers.insert(name.into(), run);
    }

    /// Run at most `jobs` jobs named `name` at once in this process, and at least
    /// one. Other jobs keep the remaining loops busy. A limit above
    /// [`Semaphore::MAX_PERMITS`], such as `usize::MAX`, is held to it, which no process
    /// reaches, rather than panicking.
    pub fn limit(&mut self, name: impl Into<String>, jobs: usize) {
        self.limits.insert(
            name.into(),
            Arc::new(Semaphore::new(jobs.clamp(1, Semaphore::MAX_PERMITS))),
        );
    }

    /// Queue a job on every due time of `schedule`.
    ///
    /// # Errors
    ///
    /// [`Error::Schedule`] when a schedule of that name was added already.
    pub fn schedule(&mut self, schedule: Schedule) -> Result<()> {
        if self.schedules.iter().any(|s| s.name == schedule.name) {
            return Err(Error::Schedule(format!(
                "the schedule {} was added twice",
                schedule.name
            )));
        }
        self.schedules.push(schedule);
        Ok(())
    }

    /// Add a job and return its id.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn enqueue(&self, name: &str, args: serde_json::Value) -> Result<Uuid> {
        enqueue_on(&self.pool, &NewJob::new(name, args)).await
    }

    /// Add a job with its own limit on tries, or the queue's when `None`.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn enqueue_limited(
        &self,
        name: &str,
        args: serde_json::Value,
        max_attempts: Option<i32>,
    ) -> Result<Uuid> {
        enqueue_on(
            &self.pool,
            &NewJob::new(name, args).max_attempts(max_attempts),
        )
        .await
    }

    /// Add `job` and return its id.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn enqueue_job(&self, job: &NewJob) -> Result<Uuid> {
        enqueue_on(&self.pool, job).await
    }

    /// Add every job in `jobs` in one transaction, so all are queued or none.
    ///
    /// # Errors
    ///
    /// Fails on a database error, and then none was queued.
    pub async fn enqueue_all(&self, jobs: &[NewJob]) -> Result<Vec<Uuid>> {
        let mut transaction = self.pool.begin().await?;
        let ids = enqueue_batch(&mut transaction, jobs).await?;
        transaction.commit().await?;
        Ok(ids)
    }

    /// What the queue knows of the job `id`, or `None` when there is no such job,
    /// as after retention deleted it.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn job(&self, id: Uuid) -> Result<Option<JobInfo>> {
        let Some(row) = sqlx::query(STATUS)
            .bind(id)
            .fetch_optional(&self.pool)
            .await?
        else {
            return Ok(None);
        };
        Ok(Some(JobInfo {
            id: row.try_get("id")?,
            name: row.try_get("name")?,
            state: JobState::parse(row.try_get::<&str, _>("status")?)?,
            attempts: row.try_get("attempts")?,
            max_attempts: row.try_get("max_attempts")?,
            priority: row.try_get("priority")?,
            timeout: row
                .try_get::<Option<i64>, _>("timeout_ms")?
                .map(from_millis),
            tenant: row.try_get("tenant")?,
            unique_key: row.try_get("unique_key")?,
            error: row.try_get("error")?,
            run_at: at(row.try_get("run_at")?)?,
            started_at: at_or_none(row.try_get("started_at")?)?,
            created_at: at(row.try_get("created_at")?)?,
            updated_at: at(row.try_get("updated_at")?)?,
        }))
    }

    /// Every act a person did to the job `id`, oldest first, for a service's own
    /// review screens. Acts are kept after retention deletes the job's row. A person
    /// acts with [`cancel()`] and [`retry()`], in the caller's transaction.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn acts(&self, id: Uuid) -> Result<Vec<Act>> {
        let rows = sqlx::query(ACTS).bind(id).fetch_all(&self.pool).await?;
        rows.iter()
            .map(|row| {
                Ok(Act {
                    id: row.try_get("id")?,
                    job_id: row.try_get("job_id")?,
                    job_name: row.try_get("job_name")?,
                    kind: ActKind::parse(row.try_get::<&str, _>("act")?)?,
                    attempts: row.try_get("attempts")?,
                    by: row.try_get("by")?,
                    reason: row.try_get("reason")?,
                    at: at(row.try_get("at")?)?,
                })
            })
            .collect()
    }

    /// How many jobs are in each state.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn counts(&self) -> Result<Counts> {
        let row = sqlx::query(COUNTS).fetch_one(&self.pool).await?;
        Ok(Counts {
            ready: row.try_get("ready")?,
            waiting: row.try_get("waiting")?,
            running: row.try_get("running")?,
            completed: row.try_get("completed")?,
            failed: row.try_get("failed")?,
            cancelled: row.try_get("cancelled")?,
            needs_review: row.try_get("needs_review")?,
            oldest_ready_seconds: row.try_get::<Option<f64>, _>("oldest")?.unwrap_or(0.0_f64),
        })
    }

    /// Check the database connection.
    ///
    /// # Errors
    ///
    /// Fails when the database does not answer.
    pub async fn ping(&self) -> Result<()> {
        sqlx::query("SELECT 1").execute(&self.pool).await?;
        Ok(())
    }

    /// Recover jobs abandoned by a worker that died, returning how many were queued
    /// again. A job queued as [`NewJob::safe_to_repeat`] is queued again if it has
    /// attempts left, and fails otherwise. Any other is marked `needs_review`.
    /// Each transition is read back after triggers finish; an unapplied write rolls
    /// back to its savepoint so the job stays stale for a later pass.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn requeue_stale(&self) -> Result<u64> {
        let mut transaction = self.begin().await?;
        let stale: Vec<(Uuid, i32, Option<i32>, bool)> = sqlx::query_as(STALE_JOBS)
            .bind(self.options.stale_minutes)
            .fetch_all(&mut *transaction)
            .await?;
        if stale.is_empty() {
            transaction.commit().await?;
            return Ok(0);
        }
        let stamp: i64 = sqlx::query_scalar(concat!("SELECT ", now!()))
            .fetch_one(&mut *transaction)
            .await?;
        let mut lost: u64 = 0;
        let mut requeued: u64 = 0;
        for (id, attempts, max_attempts, safe_to_repeat) in stale {
            let limit = max_attempts.unwrap_or(self.options.max_attempts);
            let (update, check) = if !safe_to_repeat {
                (REVIEW_STALE, REVIEW_STALE_CHECK)
            } else if attempts >= limit {
                (FAIL_STALE, FAIL_STALE_CHECK)
            } else {
                (REQUEUE_STALE, REQUEUE_STALE_CHECK)
            };
            let mut point = sqlx::Acquire::begin(&mut *transaction).await?;
            sqlx::query(update)
                .bind(stamp)
                .bind(id)
                .bind(attempts)
                .execute(&mut *point)
                .await?;
            let saved = sqlx::query(check)
                .bind(id)
                .bind(attempts)
                .bind(stamp)
                .fetch_optional(&mut *point)
                .await?
                .is_some();
            if saved {
                point.commit().await?;
                if !safe_to_repeat {
                    lost = lost.checked_add(1).ok_or(Error::Overflow("stale jobs"))?;
                } else if attempts < limit {
                    requeued = requeued
                        .checked_add(1)
                        .ok_or(Error::Overflow("stale jobs"))?;
                }
            } else {
                point.rollback().await?;
                tracing::warn!(%id, "stale job recovery was not saved");
            }
        }
        transaction.commit().await?;
        if lost > 0 {
            tracing::warn!(jobs = lost, "jobs lost with their workers wait for review");
        }
        Ok(requeued)
    }

    /// Delete finished and cancelled rows older than the retention period,
    /// returning how many went.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn purge_finished(&self) -> Result<u64> {
        let result = sqlx::query(PURGE)
            .bind(self.options.retention_days)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected())
    }

    /// Queue a job for each schedule that is due, returning how many were queued.
    /// [`Queue::run`] calls this on every poll. Any number of processes may call it
    /// at once: each due time is queued once.
    ///
    /// # Errors
    ///
    /// The first error met, once every schedule has had its turn, so that one that fails
    /// holds up no other. If its next due time or end was not saved,
    /// its job rolls back and the schedule stays due for the next tick.
    pub async fn tick_schedules(&self) -> Result<usize> {
        let mut queued: usize = 0;
        let mut failed = None;
        for schedule in &self.schedules {
            match self.tick(schedule).await {
                Ok(true) => {
                    queued = queued
                        .checked_add(1)
                        .ok_or(Error::Overflow("schedules queued"))?;
                }
                Ok(false) => {}
                Err(error) => {
                    tracing::error!(schedule = %schedule.name, %error, "could not tick a schedule");
                    failed.get_or_insert(error);
                }
            }
        }
        failed.map_or(Ok(queued), Err)
    }

    /// The first successful sync may replace a definition. Later syncs can
    /// replace a different definition only once it goes stale (WRK-38).
    /// Check the age in the update so a concurrent refresh wins under lock.
    /// Serialize local syncs so two concurrent first ticks cannot both replace it.
    async fn sync_schedule(&self, schedule: &Schedule, missing: bool) -> Result<bool> {
        let mut synced = self.synced.lock().await;
        let last = synced.get(&schedule.name);
        if !missing
            && let Some(last) = last
            && let Some(half) = self.options.heartbeat_interval.checked_div(2)
            && last.elapsed() < half.min(Duration::from_secs(30))
        {
            return Ok(false);
        }
        let replace = last.is_none();
        let (first, ended) = match &schedule.times {
            Times::Every(_) => (schedule.first, false),
            Times::Cron(cron, _) => {
                let now: i64 = sqlx::query_scalar(concat!("SELECT ", now!()))
                    .fetch_one(&self.pool)
                    .await?;
                let next = next_after(cron, at(now)?)?;
                (next, next.is_none())
            }
        };
        let refreshed: Option<bool> = sqlx::query_scalar(SCHEDULE_CREATE)
            .bind(&schedule.name)
            .bind(first.map(Timestamp::as_microsecond))
            .bind(schedule.times.interval().map(millis))
            .bind(schedule.times.pattern())
            .bind(ended)
            .bind(replace)
            .bind(self.options.stale_minutes)
            .fetch_optional(&self.pool)
            .await?;
        // The first sync must install this definition. Only a later sync
        // can legitimately skip a different, still active definition.
        if refreshed == Some(false) || (replace && refreshed.is_none()) {
            return Err(sqlx::Error::RowNotFound.into());
        }
        synced.insert(schedule.name.clone(), tokio::time::Instant::now());
        Ok(true)
    }

    /// One schedule's tick, returning whether it queued a job.
    async fn tick(&self, schedule: &Schedule) -> Result<bool> {
        // Outside the transaction: an upsert locks the row it meets, and replicas
        // would then wait on each other instead of skipping. Sync only on the first
        // tick and periodically thereafter to avoid per-second upsert churn.
        let synced = self.sync_schedule(schedule, false).await?;
        let mut transaction = self.begin().await?;
        // Another process holding the row is queuing this time already.
        let row = match sqlx::query(SCHEDULE_LOCK)
            .bind(&schedule.name)
            .fetch_optional(&mut *transaction)
            .await?
        {
            Some(row) => row,
            None if !synced => {
                drop(transaction);
                let exists: bool = sqlx::query_scalar(SCHEDULE_EXISTS)
                    .bind(&schedule.name)
                    .fetch_one(&self.pool)
                    .await?;
                if exists {
                    return Ok(false);
                }
                self.sync_schedule(schedule, true).await?;
                transaction = self.begin().await?;
                let Some(row) = sqlx::query(SCHEDULE_LOCK)
                    .bind(&schedule.name)
                    .fetch_optional(&mut *transaction)
                    .await?
                else {
                    return Ok(false);
                };
                row
            }
            None => return Ok(false),
        };
        // The definition can change between syncing and taking the row lock.
        if row.try_get::<Option<i64>, _>("interval_ms")? != schedule.times.interval().map(millis)
            || row.try_get::<Option<String>, _>("cron")?.as_deref() != schedule.times.pattern()
        {
            transaction.commit().await?;
            if synced {
                tracing::warn!(schedule = %schedule.name, "another definition is active, skipping schedule");
            }
            return Ok(false);
        }
        if row.try_get::<i64, _>("due")? == 0 {
            transaction.commit().await?;
            return Ok(false);
        }
        let last_job = row.try_get::<Option<Uuid>, _>("last_job")?;
        let job = schedule.enqueue_if_idle(&mut transaction, last_job).await?;
        let now: i64 = row.try_get("now")?;
        let ended = match &schedule.times {
            Times::Every(interval) => {
                sqlx::query(SCHEDULE_ADVANCE)
                    .bind(micros(*interval))
                    .bind(now)
                    .bind(job)
                    .bind(&schedule.name)
                    .execute(&mut *transaction)
                    .await?;
                false
            }
            Times::Cron(cron, _) => {
                if let Some(next) = next_after(cron, at(now)?)? {
                    sqlx::query(SCHEDULE_ADVANCE_TO)
                        .bind(next.as_microsecond())
                        .bind(job)
                        .bind(&schedule.name)
                        .execute(&mut *transaction)
                        .await?;
                    false
                } else {
                    sqlx::query(SCHEDULE_END)
                        .bind(job)
                        .bind(&schedule.name)
                        .execute(&mut *transaction)
                        .await?;
                    true
                }
            }
        };
        sqlx::query(SCHEDULE_ADVANCED)
            .bind(&schedule.name)
            .bind(job.or(last_job))
            .bind(ended)
            .bind(now)
            .fetch_one(&mut *transaction)
            .await?;
        transaction.commit().await?;
        if ended {
            tracing::info!(schedule = %schedule.name, "cron schedule reached its final occurrence");
        }
        if job.is_some() {
            tracing::debug!(schedule = %schedule.name, "schedule queued its job");
        }
        Ok(job.is_some())
    }

    /// Archive the schedules that no live process has in code, returning how many
    /// were archived. Rows are kept, for audit. Housekeeping runs this.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn archive_schedules(&self) -> Result<u64> {
        let kept = if self.schedules.is_empty() {
            String::new()
        } else {
            format!(" AND name NOT IN ({})", placeholders(self.schedules.len()))
        };
        // Only placeholders are added to the statement, never a value.
        let statement = SCHEDULE_ARCHIVE_CANDIDATES.replace("{kept}", &kept);
        let mut transaction = self.begin().await?;
        let mut query = sqlx::query_scalar::<_, String>(AssertSqlSafe(statement))
            .bind(self.options.stale_minutes);
        for schedule in &self.schedules {
            query = query.bind(&schedule.name);
        }
        let candidates = query.fetch_all(&mut *transaction).await?;
        if candidates.is_empty() {
            transaction.commit().await?;
            return Ok(0);
        }
        let stamp: i64 = sqlx::query_scalar(concat!("SELECT ", now!()))
            .fetch_one(&mut *transaction)
            .await?;
        let mut archived: u64 = 0;
        for name in candidates {
            let mut point = sqlx::Acquire::begin(&mut *transaction).await?;
            sqlx::query(SCHEDULE_ARCHIVE)
                .bind(stamp)
                .bind(&name)
                .execute(&mut *point)
                .await?;
            let saved = sqlx::query(SCHEDULE_ARCHIVE_CHECK)
                .bind(&name)
                .bind(stamp)
                .fetch_optional(&mut *point)
                .await?
                .is_some();
            if saved {
                point.commit().await?;
                archived = archived
                    .checked_add(1)
                    .ok_or(Error::Overflow("schedules archived"))?;
            } else {
                point.rollback().await?;
                tracing::warn!(schedule = %name, "schedule archive was not saved");
            }
        }
        transaction.commit().await?;
        Ok(archived)
    }

    /// Every schedule the table holds, archived or not, with its last job's state.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn schedules(&self) -> Result<Vec<ScheduleInfo>> {
        let rows = sqlx::query(SCHEDULES).fetch_all(&self.pool).await?;
        rows.iter()
            .map(|row| {
                Ok(ScheduleInfo {
                    name: row.try_get("name")?,
                    interval: row
                        .try_get::<Option<i64>, _>("interval_ms")?
                        .map(from_millis),
                    cron: row.try_get("cron")?,
                    due_at: at(row.try_get("due_at")?)?,
                    last_job: row.try_get("last_job")?,
                    last_state: row
                        .try_get::<Option<&str>, _>("last_status")?
                        .map(JobState::parse)
                        .transpose()?,
                    last_error: row.try_get("last_error")?,
                    seen_at: at(row.try_get("seen_at")?)?,
                    archived_at: at_or_none(row.try_get("archived_at")?)?,
                    ended_at: at_or_none(row.try_get("ended_at")?)?,
                    created_at: at(row.try_get("created_at")?)?,
                })
            })
            .collect()
    }

    /// One round of housekeeping. Failures are logged, because the next round
    /// can try again.
    async fn maintain(&self) {
        match self.archive_schedules().await {
            Ok(0) => {}
            Ok(archived) => tracing::info!(archived, "archived schedules no longer in code"),
            Err(error) => tracing::error!(%error, "could not archive schedules"),
        }
        if let Err(error) = self.requeue_stale().await {
            tracing::error!(%error, "could not recover stale jobs");
        }
        if let Err(error) = self.purge_finished().await {
            tracing::error!(%error, "could not delete old jobs");
        }
    }

    /// Read back the same running attempt after triggers have finished.
    /// Only a missing claim means we must stop the handler immediately.
    async fn heartbeat(&self, claim: &Claimed) -> Result<Heartbeat, sqlx::Error> {
        let mut connection = self.pool.acquire().await?;
        // RETURNING gives the time we requested, even if a trigger
        // substituted a different value. A skipped update returns no row.
        let expected: Option<i64> = sqlx::query_scalar(HEARTBEAT)
            .bind(claim.id)
            .bind(claim.attempts)
            .fetch_optional(&mut *connection)
            .await?;
        let last: Option<i64> = sqlx::query_scalar(LAST_BEAT)
            .bind(claim.id)
            .bind(claim.attempts)
            .fetch_optional(&mut *connection)
            .await?;
        Ok(match last {
            Some(stored) if Some(stored) == expected => Heartbeat::Renewed,
            Some(_) => Heartbeat::Skipped,
            None => Heartbeat::Lost,
        })
    }

    /// Run `job` to its end in its own task, reporting in as it goes, so a panic
    /// stops only the job. The job is stopped when its time limit passes, when its
    /// claim is found taken, or when this future is dropped.
    async fn supervise(&self, job: JobFuture, claim: &Claimed) -> Outcome {
        let mut job = AbortOnDrop(tokio::spawn(job));
        let every = self.options.heartbeat_interval;
        let Some(give_up) = give_up_after(self.options.stale_minutes, every) else {
            return Outcome::Lost(TIMING.to_string());
        };
        let mut last_heard = tokio::time::Instant::now();
        let Some(mut give_up_at) = last_heard.checked_add(give_up) else {
            return Outcome::Lost(TIMING.to_string());
        };
        // A heartbeat is given at most `every` to answer, and runs beside the job, so
        // a database that hangs holds up neither the job's time limit nor giving up.
        let beat = || tokio::time::timeout(every, self.heartbeat(claim));
        let mut beating = None;
        let Some(mut next_beat) = tokio::time::Instant::now().checked_add(every) else {
            return Outcome::Lost(TIMING.to_string());
        };
        let mut failing = false;
        let limit = match claim.timeout {
            Some(timeout) => match tokio::time::Instant::now().checked_add(timeout) {
                Some(at) => Some(at),
                None => return Outcome::Lost(TIMING.to_string()),
            },
            None => None,
        };
        let deadline = async {
            match limit {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                finished = &mut job.0 => {
                    return Outcome::Done(finished.unwrap_or_else(|_| {
                        Err(Error::Job("the job panicked".to_string()).to_string().into())
                    }));
                }
                () = &mut deadline => {
                    let limit = claim.timeout.unwrap_or(Duration::ZERO);
                    return Outcome::Done(Err(
                        Error::Job(format!("timed out after {}s", limit.as_secs_f64())).to_string().into(),
                    ));
                }
                () = tokio::time::sleep_until(give_up_at), if failing => {
                    return Outcome::Lost(format!(
                        "it could not report in for {}s, near the {} minutes after which another worker may take it",
                        give_up.as_secs(),
                        self.options.stale_minutes
                    ));
                }
                () = tokio::time::sleep_until(next_beat), if beating.is_none() => {
                    beating = Some(Box::pin(beat()));
                }
                answer = async {
                    match beating.as_mut() {
                        Some(beat) => beat.await,
                        None => std::future::pending().await,
                    }
                }, if beating.is_some() => {
                    beating = None;
                    let Some(next) = tokio::time::Instant::now().checked_add(every) else {
                        return Outcome::Lost(TIMING.to_string());
                    };
                    next_beat = next;
                    match answer {
                        Ok(Ok(Heartbeat::Renewed)) => {
                            last_heard = tokio::time::Instant::now();
                            let Some(at) = last_heard.checked_add(give_up) else {
                                return Outcome::Lost(TIMING.to_string());
                            };
                            give_up_at = at;
                            failing = false;
                        }
                        Ok(Ok(Heartbeat::Lost)) => return Outcome::Lost("another worker or recovery took its claim".to_string()),
                        Ok(Ok(Heartbeat::Skipped)) => {
                            tracing::warn!(id = %claim.id, "job heartbeat was not saved");
                            failing = true;
                        }
                        Ok(Err(error)) => {
                            tracing::warn!(id = %claim.id, %error, "job heartbeat failed");
                            failing = true;
                        }
                        Err(_) => {
                            tracing::warn!(id = %claim.id, "job heartbeat did not answer in time");
                            failing = true;
                        }
                    }
                }
            }
        }
    }

    /// Mark a run's job for review, trying until the database answers, as the
    /// run must not be taken for a crash, after which a job safe to repeat runs again. A shutdown does not stop it: a
    /// caller with a time limit drops the future at it, as [`Queue::run`] says.
    async fn mark_lost(&self, claim: &Claimed, reason: &str) {
        let text = Error::Job(format!("stopped: {reason}")).to_string();
        let every = self.options.heartbeat_interval;
        loop {
            match self.write_lost(claim, &text).await {
                Ok(()) => return,
                Err(error) => {
                    tracing::error!(id = %claim.id, %error, "could not mark a lost job for review");
                    if matches!(error, sqlx::Error::PoolClosed) {
                        return;
                    }
                    tokio::time::sleep(every).await;
                }
            }
        }
    }

    /// One try at [`Queue::mark_lost`].
    async fn write_lost(&self, claim: &Claimed, text: &str) -> Result<(), sqlx::Error> {
        sqlx::query(MARK_LOST)
            .bind(text)
            .bind(claim.id)
            .bind(claim.attempts)
            .execute(&self.pool)
            .await?;
        if sqlx::query(REVIEW_PENDING)
            .bind(claim.id)
            .bind(claim.attempts)
            .fetch_optional(&self.pool)
            .await?
            .is_some()
        {
            return Err(sqlx::Error::RowNotFound);
        }
        Ok(())
    }

    /// The job names this loop may claim now, holding a place under each limit
    /// that has one free. The places not used are given back when dropped.
    fn claimable(&self) -> (Vec<String>, HashMap<String, OwnedSemaphorePermit>) {
        let mut places = HashMap::new();
        let mut names = Vec::new();
        for name in self.handlers.keys() {
            match self.limits.get(name) {
                None => names.push(name.clone()),
                Some(limit) => {
                    if let Ok(place) = limit.clone().try_acquire_owned() {
                        places.insert(name.clone(), place);
                        names.push(name.clone());
                    }
                }
            }
        }
        (names, places)
    }

    /// A write transaction on the pool, for the queue's own work.
    async fn begin(&self) -> Result<Transaction<'static, Sqlite>> {
        Ok(self.pool.begin_with(IMMEDIATE).await?)
    }

    async fn claim(&self, names: &[String]) -> Result<Option<Claimed>> {
        // Only placeholders are added to the statement, never a value.
        let claim = CLAIM.replace("{names}", &placeholders(names.len()));
        let mut query = sqlx::query(AssertSqlSafe(claim));
        for name in names {
            query = query.bind(name);
        }
        // The claim and its check are one transaction, so a claim that cannot be
        // checked, or committed, leaves the job queued.
        let mut transaction = self.begin().await?;
        let Some(row) = query.fetch_optional(&mut *transaction).await? else {
            transaction.commit().await?;
            return Ok(None);
        };
        let id: Uuid = row.try_get("id")?;
        let attempts: i32 = row.try_get("attempts")?;
        // RETURNING runs before AFTER UPDATE triggers. Verify the stored row
        // so a reverted claim never starts a handler.
        if sqlx::query(CLAIMED_CHECK)
            .bind(id)
            .bind(attempts)
            .fetch_optional(&mut *transaction)
            .await?
            .is_none()
        {
            return Err(sqlx::Error::RowNotFound.into());
        }
        transaction.commit().await?;
        // Read after the commit: a row that cannot be read must not stay at the head
        // of the queue, holding up every job behind it.
        Ok(Some(Claimed {
            id,
            name: row.try_get("name")?,
            args: row.try_get("args")?,
            attempts,
            limit: row
                .try_get::<Option<i32>, _>("max_attempts")?
                .unwrap_or(self.options.max_attempts),
            timeout: row
                .try_get::<Option<i64>, _>("timeout_ms")?
                .map(from_millis),
            tenant: row.try_get("tenant")?,
        }))
    }

    /// Write how a run ended, trying until the database answers, as a result lost here
    /// would leave a finished job to be taken for a crash. Each try is also a sign of
    /// life, as it can land only where a heartbeat could. Answers whether the row says
    /// it: `false` when the claim had been taken.
    ///
    /// # Errors
    ///
    /// Fails only when the pool is closed, as no try could then succeed.
    async fn record(&self, claim: &Claimed, ending: &Ending) -> Result<bool> {
        let every = self.options.heartbeat_interval;
        let mut wait = MIN_HEARTBEAT;
        // Once a try has failed, it may still have been written.
        let mut unsure = false;
        loop {
            match tokio::time::timeout(
                every.max(RESULT_TRY),
                self.write_ending(claim, ending, unsure),
            )
            .await
            {
                Ok(Ok(written)) => return Ok(written),
                Ok(Err(Error::Database(sqlx::Error::PoolClosed))) => {
                    return Err(sqlx::Error::PoolClosed.into());
                }
                Ok(Err(error)) => {
                    tracing::error!(id = %claim.id, %error, "could not write a job's result, will try again");
                }
                Err(_) => {
                    tracing::error!(id = %claim.id, "writing a job's result did not answer in time, will try again");
                }
            }
            unsure = true;
            tokio::time::sleep(wait).await;
            wait = wait.checked_mul(2).map_or(every, |wait| wait.min(every));
        }
    }

    /// One try at [`Queue::record`]. Retry a skipped write for a live claim.
    /// If an earlier try is `unsure`, its result may already be on the row.
    async fn write_ending(&self, claim: &Claimed, ending: &Ending, unsure: bool) -> Result<bool> {
        let finish = |status: &'static str, error: Option<String>| {
            sqlx::query(FINISH)
                .bind(status)
                .bind(error)
                .bind(claim.id)
                .bind(claim.attempts)
        };
        let query = match ending {
            Ending::Completed => finish("completed", None),
            Ending::Failed(error) => finish("failed", Some(error.clone())),
            Ending::Retry(error, wait) => sqlx::query(RETRY)
                .bind(error)
                .bind(micros(*wait))
                .bind(claim.id)
                .bind(claim.attempts),
            Ending::Returned => sqlx::query(RETURN)
                // The next attempt must still fence this claim. The largest
                // representable attempt is also the last possible refund (ARI-14).
                .bind(claim.limit.checked_add(1).unwrap_or(i32::MAX))
                .bind(claim.id)
                .bind(claim.attempts),
        };
        // An AFTER UPDATE trigger can revert the row while still reporting one
        // affected row. Always check whether this attempt is still running.
        let matched = query.execute(&self.pool).await?.rows_affected() == 1;
        let job = self.job(claim.id).await?;
        if job
            .as_ref()
            .is_some_and(|row| row.state == JobState::Running && row.attempts == claim.attempts)
        {
            return Err(sqlx::Error::RowNotFound.into());
        }
        // A missing row was swept, which only a finished one can be.
        Ok(matched || (unsure && job.is_none_or(|row| ending.is_on(&row, claim.attempts))))
    }

    /// Claim and run one job, returning whether there was one. A job's own
    /// failure is recorded on its row, not returned. A result the database does not take
    /// is tried again until it does, so this can wait as long as the database is away.
    /// A skipped result retries only the write. The handler runs once per claim.
    ///
    /// # Errors
    ///
    /// Fails on a database error while claiming, or when the pool is closed.
    pub async fn run_one(&self) -> Result<bool> {
        self.round(None).await
    }

    /// [`Queue::run_one`], which starts no job once `shutdown` says to stop.
    async fn round(&self, shutdown: Option<&watch::Receiver<bool>>) -> Result<bool> {
        let (names, mut places) = self.claimable();
        if names.is_empty() {
            return Ok(false);
        }
        let Some(job) = self.claim(&names).await? else {
            return Ok(false);
        };
        // Keep only the place this job takes.
        let _place = places.remove(&job.name);
        drop(places);
        // The stop may have come while the claim waited for the database.
        if shutdown.is_some_and(stopping) {
            tracing::info!(job = %job.name, id = %job.id, "job given back, the process is stopping");
            self.record(&job, &Ending::Returned).await?;
            return Ok(false);
        }
        let outcome = match self.handlers.get(&job.name) {
            Some(handler) => {
                let run = handler(job.tenant.clone(), job.args.clone());
                self.supervise(run, &job).await
            }
            None => Outcome::Done(Err(Error::Job(format!("no handler for job {}", job.name))
                .to_string()
                .into())),
        };
        let (id, name, attempts) = (job.id, job.name.as_str(), job.attempts);
        let ending = match outcome {
            Outcome::Lost(reason) => {
                tracing::error!(job = %name, %id, attempts, %reason, "job stopped, it lost its claim");
                self.mark_lost(&job, &reason).await;
                return Ok(true);
            }
            Outcome::Done(Ok(())) => Ending::Completed,
            Outcome::Done(Err(error)) if attempts < job.limit => {
                tracing::warn!(job = %name, %id, attempts, %error, "job failed, will retry");
                let wait = retry_wait(self.options.retry_backoff, attempts, error.retry_in)
                    .ok_or(Error::Overflow("retry wait"))?;
                Ending::Retry(cut(error.text), wait)
            }
            Outcome::Done(Err(error)) => {
                tracing::error!(job = %name, %id, attempts, %error, "job failed");
                Ending::Failed(cut(error.text))
            }
        };
        if !self.record(&job, &ending).await? {
            // It ran to its end, but its claim had been taken, so the job may be
            // running again elsewhere.
            tracing::error!(job = %name, %id, "job finished after losing its claim");
            self.mark_lost(
                &job,
                "it finished after another worker or recovery took its claim",
            )
            .await;
        }
        Ok(true)
    }

    /// Run job loops, housekeeping, and schedules until `shutdown` changes to `true`, or
    /// until every sender of it is dropped, as nothing could then stop them. Neither takes
    /// a new job, and either ends a wait between rounds. Jobs in progress finish first, so
    /// a caller that must stop by a time limit drops this future at it, which aborts those
    /// jobs and leaves them for stale recovery. Housekeeping runs straight away, to recover
    /// anything a previous process left behind, and then on a timer.
    ///
    /// # Panics
    ///
    /// A loop panic stops its siblings and propagates to the caller. A panic
    /// inside an individual job is still recorded as a job failure.
    pub async fn run(self: Arc<Self>, shutdown: watch::Receiver<bool>) {
        let mut loops = tokio::task::JoinSet::new();
        loops.spawn(every_until(
            shutdown.clone(),
            self.options.maintenance_interval,
            {
                let queue = self.clone();
                move || {
                    let queue = queue.clone();
                    async move { queue.maintain().await }
                }
            },
        ));
        if !self.schedules.is_empty() {
            let queue = self.clone();
            loops.spawn(every_until(
                shutdown.clone(),
                self.options.poll_interval,
                move || {
                    let queue = queue.clone();
                    async move {
                        // Each failure is logged with its schedule's name, and the next
                        // tick tries again.
                        let _ = queue.tick_schedules().await;
                    }
                },
            ));
        }
        for _ in 0..self.options.workers.max(1) {
            let queue = self.clone();
            let mut shutdown = shutdown.clone();
            loops.spawn(async move {
                while !stopping(&shutdown) {
                    let worked = queue.round(Some(&shutdown)).await.unwrap_or_else(|error| {
                        tracing::error!(%error, "job queue error");
                        false
                    });
                    if !worked {
                        tokio::select! {
                            () = tokio::time::sleep(queue.options.poll_interval) => {},
                            _ = shutdown.changed() => {},
                        }
                    }
                }
            });
        }
        supervise_loops(loops).await;
    }

    /// The names of the job types this queue handles.
    #[must_use]
    pub fn handled(&self) -> HashSet<&str> {
        self.handlers.keys().map(String::as_str).collect()
    }
}

/// The queue's tables whose declarations lack a check of [`NUL_CHECKS`], so were made
/// before them and need [`ADD_NUL_CHECKS`].
async fn lacking_nul_checks<'e, E: SqliteExecutor<'e>>(executor: E) -> Result<Vec<&'static str>> {
    let declared: Vec<(String, String)> = sqlx::query_as(
        "SELECT name, sql FROM sqlite_schema
        WHERE type = 'table' AND name IN ('axa_queue', 'axa_job_acts')",
    )
    .fetch_all(executor)
    .await?;
    let mut lacking: Vec<&'static str> = Vec::new();
    for (table, check) in NUL_CHECKS {
        let has = declared
            .iter()
            .any(|(name, sql)| name == table && sql.contains(check));
        if !has && !lacking.contains(&table) {
            lacking.push(table);
        }
    }
    Ok(lacking)
}

/// Run each of [`SETUP_STATEMENTS`] as plain SQL on `connection`.
async fn run_setup(connection: &mut SqliteConnection) -> Result<()> {
    for statement in SETUP_STATEMENTS {
        sqlx::raw_sql(statement).execute(&mut *connection).await?;
    }
    Ok(())
}

/// Whether a loop should stop: `shutdown` is `true`, or every sender of it is gone, so
/// nothing can stop the queue any more and `changed` would answer at once on every round.
fn stopping(shutdown: &watch::Receiver<bool>) -> bool {
    *shutdown.borrow() || shutdown.has_changed().is_err()
}

/// Run `round` now and then every `gap`, until `stopping` says to stop.
async fn every_until<F, Fut>(mut shutdown: watch::Receiver<bool>, gap: Duration, round: F)
where
    F: Fn() -> Fut,
    Fut: Future<Output = ()>,
{
    while !stopping(&shutdown) {
        round().await;
        tokio::select! {
            () = tokio::time::sleep(gap) => {},
            _ = shutdown.changed() => {},
        }
    }
}

/// A task that is aborted when its handle is dropped, so that dropping
/// [`Queue::run`] stops its loops and their jobs instead of leaving them running.
struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Observe the first loop failure even if an earlier loop is still waiting.
/// Dropping the set aborts its remaining tasks, including on cancellation.
async fn supervise_loops(loops: tokio::task::JoinSet<()>) {
    loops.join_all().await;
}

#[cfg(test)]
#[expect(clippy::string_slice, reason = "RCA-SCOPE-4: tests may slice strings")]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

    #[tokio::test]
    async fn a_loop_panic_ends_its_pending_sibling() {
        let (holding, released) = tokio::sync::oneshot::channel::<()>();
        let mut loops = tokio::task::JoinSet::new();
        loops.spawn(async move {
            let _holding = holding;
            std::future::pending::<()>().await;
        });
        loops.spawn(async { std::panic::resume_unwind(Box::new("loop failure")) });
        let run = tokio::spawn(supervise_loops(loops));
        let timeout = std::time::Duration::from_secs(5);
        let failure = tokio::time::timeout(timeout, run).await;
        assert!(matches!(failure, Ok(Err(error)) if error.is_panic()));
        assert!(matches!(
            tokio::time::timeout(timeout, released).await,
            Ok(Err(_))
        ));
    }

    use super::*;

    #[test]
    fn the_time_to_give_up_is_two_heartbeats_before_the_stale_time() {
        let beat = Duration::from_secs(30);
        assert_eq!(give_up_after(60, beat), Some(Duration::from_mins(59)));
        // Two heartbeats that do not fit before the stale time have no time.
        assert_eq!(give_up_after(1, Duration::from_secs(40)), None);
        assert_eq!(give_up_after(60, Duration::MAX), None);
        // A stale time that does not fit, or is negative, has no time.
        assert_eq!(give_up_after(-1, beat), None);
        assert!(give_up_after(i32::MAX, Duration::ZERO).is_some());
    }

    #[test]
    fn options_out_of_range_are_refused() {
        assert!(QueueOptions::default().check().is_ok());
        let refused = |change: fn(&mut QueueOptions)| {
            let mut options = QueueOptions::default();
            change(&mut options);
            options.check()
        };
        // More workers than a `u32` holds (a platform with a narrower `usize` has none).
        if let Ok(over) = usize::try_from(u64::from(u32::MAX) + 1) {
            let options = QueueOptions {
                workers: over,
                ..QueueOptions::default()
            };
            assert!(matches!(options.check(), Err(Error::OutOfRange("workers"))));
        }
        assert!(matches!(
            refused(|o| o.stale_minutes = 0_i32),
            Err(Error::OutOfRange("stale_minutes"))
        ));
        assert!(matches!(
            refused(|o| o.stale_minutes = -1_i32),
            Err(Error::OutOfRange("stale_minutes"))
        ));
        // A heartbeat over a quarter of the stale time, or under the least.
        assert!(matches!(
            refused(|o| o.heartbeat_interval = Duration::from_mins(16)),
            Err(Error::OutOfRange("heartbeat_interval"))
        ));
        assert!(refused(|o| o.heartbeat_interval = Duration::from_mins(15)).is_ok());
        assert!(matches!(
            refused(|o| o.heartbeat_interval = Duration::ZERO),
            Err(Error::OutOfRange("heartbeat_interval"))
        ));
        assert!(matches!(
            refused(|o| o.heartbeat_interval = Duration::MAX),
            Err(Error::OutOfRange("heartbeat_interval"))
        ));
    }

    #[test]
    fn a_delay_out_of_range_is_refused() {
        assert!(RetryAfter::new(MIN_RETRY_AFTER, "x").is_ok());
        assert!(RetryAfter::new(MAX_BACKOFF, "x").is_ok());
        for delay in [
            Duration::ZERO,
            Duration::from_millis(999),
            MAX_BACKOFF + Duration::from_secs(1),
        ] {
            assert!(
                matches!(
                    RetryAfter::new(delay, "x"),
                    Err(Error::OutOfRange("retry after"))
                ),
                "{delay:?}"
            );
        }
        assert_eq!(
            Error::OutOfRange("retry after").to_string(),
            "retry after: the value is out of range"
        );
    }

    #[test]
    fn a_figure_too_large_to_compute_is_named_in_its_error() {
        let error = Error::Overflow("schedules queued");
        assert_eq!(
            error.to_string(),
            "schedules queued: the value is too large to compute"
        );
        assert!(std::error::Error::source(&error).is_none());
    }

    #[test]
    fn a_stored_word_that_is_not_a_known_state_or_act_is_refused() {
        assert!(JobState::parse("cancelled").is_ok());
        assert!(ActKind::parse("released").is_ok());
        let error = JobState::parse("lost").unwrap_err().to_string();
        assert!(error.contains("unknown status"), "{error}");
        let error = ActKind::parse("lost").unwrap_err().to_string();
        assert!(error.contains("unknown kind"), "{error}");
    }

    #[test]
    fn errors_say_what_is_wrong_with_a_tenant() {
        let error = Error::NotATenant.to_string();
        assert!(error.contains("lower-case letters"), "{error}");
    }

    #[test]
    fn each_retry_waits_twice_as_long_up_to_a_limit() {
        let short = Duration::from_millis(1);
        assert_eq!(backoff(short, 18), Some(Duration::from_millis(131_072)));
        assert_eq!(backoff(short, 23), Some(MAX_BACKOFF));
        assert_eq!(backoff(Duration::ZERO, i32::MAX), Some(Duration::ZERO));
        let base = Duration::from_secs(30);
        assert_eq!(backoff(base, 1), Some(base));
        assert_eq!(backoff(base, 2), Some(base * 2));
        assert_eq!(backoff(base, 3), Some(base * 4));
        assert_eq!(backoff(base, 1_000), Some(MAX_BACKOFF));
        assert_eq!(backoff(base, 0), None);
        assert_eq!(backoff(base, i32::MIN), None);
    }

    #[test]
    fn a_retry_waits_a_jittered_backoff_or_the_delay_the_job_chose() {
        let base = Duration::from_secs(30);
        for _ in 0_i32..200_i32 {
            let wait = retry_wait(base, 2, None).unwrap();
            assert!(wait >= base && wait <= base * 2, "{wait:?}");
        }
        let waits: HashSet<_> = (0_i32..20_i32)
            .map(|_| retry_wait(base, 1, None).unwrap())
            .collect();
        assert!(waits.len() > 1, "the waits are spread");
        assert_eq!(retry_wait(Duration::ZERO, 3, None), Some(Duration::ZERO));
        assert_eq!(retry_wait(base, 0, None), None);
        let chosen = Some(Duration::from_secs(90));
        assert_eq!(retry_wait(base, 1, chosen), Some(Duration::from_secs(90)));
        // A delay out of range has no wait.
        assert_eq!(retry_wait(base, 1, Some(Duration::ZERO)), None);
        assert_eq!(retry_wait(base, 1, Some(Duration::from_hours(9))), None);
    }

    #[test]
    fn a_jittered_wait_is_between_half_and_the_whole_and_one_that_does_not_fit_has_none() {
        let wait = Duration::from_secs(40);
        for _ in 0_i32..200_i32 {
            let spread = jittered(wait).unwrap();
            assert!(spread >= wait / 2 && spread <= wait, "{spread:?}");
        }
        assert_eq!(jittered(Duration::ZERO), Some(Duration::ZERO));
        assert_eq!(jittered(Duration::MAX), None);
    }

    #[test]
    fn a_retry_after_error_carries_its_delay_and_others_none() {
        let chosen = Failure::from_error(RetryAfter::new(Duration::from_secs(7), "busy").unwrap());
        assert_eq!(
            (chosen.text.as_str(), chosen.retry_in),
            ("busy", Some(Duration::from_secs(7)))
        );
        let boxed: Box<dyn std::error::Error + Send + Sync> =
            Box::new(RetryAfter::new(Duration::from_secs(8), "boxed").unwrap());
        assert_eq!(
            Failure::from_error(boxed).retry_in,
            Some(Duration::from_secs(8))
        );
        let plain = Failure::from_error("broken".to_string());
        assert_eq!((plain.text.as_str(), plain.retry_in), ("broken", None));
    }

    #[test]
    fn the_debug_text_leaves_out_arguments() {
        let job = NewJob::new("Report", serde_json::json!({ "nhs": "943 476 5919" }));
        let schedule = Schedule::every("nightly", Duration::from_hours(1), job.clone()).unwrap();
        let cron = Schedule::cron("at-two", "0 2 * * *", job.clone()).unwrap();
        for text in [
            format!("{job:?}"),
            format!("{schedule:?}"),
            format!("{cron:?}"),
        ] {
            assert!(text.contains("Report"), "{text}");
            assert!(!text.contains("943"), "{text}");
        }
    }

    #[test]
    fn a_by_or_reason_that_is_not_a_code_is_refused() {
        assert!(check_code("ops:alice", "by").is_ok());
        assert!(check_code(&"é".repeat(MAX_REASON_CHARS), "reason").is_ok());
        for bad in [
            String::new(),
            "é".repeat(MAX_REASON_CHARS + 1),
            "two\nlines".to_string(),
            "a\ttab".to_string(),
        ] {
            let error = check_code(&bad, "reason").unwrap_err();
            assert!(matches!(error, Error::NotACode { what: "reason" }));
            assert!(!error.to_string().contains("lines"), "the text is left out");
        }
    }

    #[test]
    fn a_long_error_is_cut_on_a_character_boundary() {
        // One byte first, so byte MAX_ERROR falls inside an `é`, and the cut steps back.
        let text = format!("a{}", "é".repeat(MAX_ERROR));
        let kept = cut(text);
        assert_eq!(kept.len(), MAX_ERROR - 1);
        assert!(kept[1..].chars().all(|c| c == 'é'));
        assert_eq!(cut("short".to_string()), "short");
    }

    #[test]
    fn a_schedule_under_a_second_is_refused_at_boot() {
        let error = Schedule::every(
            "fast",
            Duration::from_millis(10),
            NewJob::new("J", serde_json::Value::Null),
        )
        .unwrap_err();
        assert!(matches!(&error, Error::Schedule(_)), "{error:?}");
        assert!(error.to_string().contains("at least a second"), "{error}");
    }

    #[test]
    fn a_schedule_whose_job_cannot_be_queued_is_refused_at_boot() {
        let job = || NewJob::new("X", serde_json::Value::Null);
        for bad in [
            job().unique("two\nlines"),
            job().tenant("Not A Tenant"),
            job().max_attempts(Some(0_i32)),
        ] {
            for schedule in [
                Schedule::every("s", Duration::from_secs(60), bad.clone()),
                Schedule::cron("s", "0 2 * * *", bad.clone()),
            ] {
                assert!(
                    matches!(schedule, Err(Error::Schedule(text)) if text.contains("cannot be queued"))
                );
            }
        }
        assert!(Schedule::every("s", Duration::from_secs(60), job().unique("k")).is_ok());
    }

    #[test]
    fn a_row_read_back_says_whether_a_result_was_written() {
        let at = Timestamp::UNIX_EPOCH;
        let row = |state, attempts: i32, error: Option<&str>| JobInfo {
            id: Uuid::nil(),
            name: "X".to_string(),
            state,
            attempts,
            max_attempts: None,
            priority: 0,
            error: error.map(str::to_string),
            timeout: None,
            tenant: None,
            unique_key: None,
            run_at: at,
            started_at: None,
            created_at: at,
            updated_at: at,
        };
        let failed = Ending::Failed("no".to_string());
        let retry = Ending::Retry("no".to_string(), Duration::ZERO);
        assert!(Ending::Completed.is_on(&row(JobState::Completed, 2_i32, None), 2));
        assert!(!Ending::Completed.is_on(&row(JobState::Completed, 3_i32, None), 2));
        assert!(!Ending::Completed.is_on(&row(JobState::Queued, 2_i32, None), 2));
        assert!(failed.is_on(&row(JobState::Failed, 2_i32, Some("no")), 2));
        // Stale recovery failed it, or a later run did.
        assert!(!failed.is_on(&row(JobState::Failed, 2_i32, Some("abandoned")), 2));
        assert!(!failed.is_on(&row(JobState::Failed, 3_i32, Some("no")), 2));
        for ending in [&retry, &Ending::Returned] {
            assert!(ending.is_on(&row(JobState::Queued, 2_i32, Some("no")), 2));
            assert!(ending.is_on(&row(JobState::Running, 3_i32, Some("no")), 2));
            assert!(!ending.is_on(&row(JobState::NeedsReview, 2_i32, None), 2));
        }
    }

    #[test]
    fn a_bad_cron_pattern_is_refused_at_boot() {
        let error = Schedule::cron(
            "bad",
            "61 * * * *",
            NewJob::new("J", serde_json::Value::Null),
        )
        .unwrap_err();
        assert!(matches!(&error, Error::Schedule(_)), "{error:?}");
        assert!(error.to_string().contains("bad cron pattern"), "{error}");
    }

    #[test]
    fn a_cron_schedule_names_its_next_times_in_utc() {
        let schedule = Schedule::cron(
            "weekdays",
            "0 9 * * MON-FRI",
            NewJob::new("J", serde_json::Value::Null),
        )
        .unwrap();
        assert_eq!(schedule.cron_pattern(), Some("0 9 * * MON-FRI"));
        assert_eq!(schedule.interval(), None);
        let Times::Cron(cron, _) = &schedule.times else {
            panic!("a cron schedule")
        };
        // Friday 2026-11-13 09:00 UTC is due, so the next after it is Monday's.
        let friday: Timestamp = "2026-11-13T09:00:00Z".parse().unwrap();
        let monday: Timestamp = "2026-11-16T09:00:00Z".parse().unwrap();
        assert_eq!(next_after(cron, friday).unwrap(), Some(monday));
        assert_eq!(
            Schedule::every(
                "e",
                Duration::from_secs(5),
                NewJob::new("J", serde_json::Value::Null)
            )
            .unwrap()
            .interval(),
            Some(Duration::from_secs(5))
        );
    }

    #[test]
    fn a_cron_schedule_counts_in_utc_across_a_month_end_and_a_clock_change() {
        let next = |pattern: &str, after: &str| {
            let cron: croner::Cron = pattern.parse().unwrap();
            next_after(&cron, after.parse().unwrap())
                .unwrap()
                .unwrap()
                .to_string()
        };
        // The 31st skips a month of 30 days, and the year end is an ordinary midnight.
        assert_eq!(
            next("0 0 31 * *", "2026-11-15T00:00:00Z"),
            "2026-12-31T00:00:00Z"
        );
        assert_eq!(
            next("30 23 * * *", "2026-12-31T23:30:00Z"),
            "2027-01-01T23:30:00Z"
        );
        assert_eq!(
            next("0 12 29 2 *", "2026-03-01T00:00:00Z"),
            "2028-02-29T12:00:00Z"
        );
        // Clocks in Europe go forward at 01:00 UTC on 2026-03-29 and back at 01:00 UTC
        // on 2026-10-25, and in the US back on 2026-11-01. UTC has no such change, so
        // 01:30 comes once each day, 24 hours apart.
        assert_eq!(
            next("30 1 * * *", "2026-03-28T01:30:00Z"),
            "2026-03-29T01:30:00Z"
        );
        assert_eq!(
            next("30 1 * * *", "2026-10-25T01:30:00Z"),
            "2026-10-26T01:30:00Z"
        );
        assert_eq!(
            next("0 6 * * *", "2026-11-01T06:00:00Z"),
            "2026-11-02T06:00:00Z"
        );
        // A time part way through a second goes on to the next whole one.
        assert_eq!(
            next("* * * * * *", "2026-11-15T00:00:00.5Z"),
            "2026-11-15T00:00:01Z"
        );
    }

    #[test]
    fn a_schedule_with_no_name_is_refused_at_boot() {
        let error = Schedule::every(
            "",
            Duration::from_secs(1),
            NewJob::new("J", serde_json::Value::Null),
        )
        .unwrap_err();
        assert!(matches!(&error, Error::Schedule(_)), "{error:?}");
        assert!(error.to_string().contains("1 to 200 characters"), "{error}");
    }

    /// A run whose time cannot be worked out is stopped and given up on, not left to run
    /// with no limit. `check` refuses such options, so the queue is built without it.
    #[tokio::test]
    async fn a_run_with_a_time_too_large_to_compute_is_lost_and_not_run() {
        let pool = SqlitePoolOptions::new()
            .connect_lazy("sqlite::memory:")
            .unwrap();
        let mut queue = Queue::from_pool(pool, QueueOptions::default()).unwrap();
        let claim = |timeout| Claimed {
            id: Uuid::nil(),
            name: "J".to_string(),
            args: serde_json::Value::Null,
            attempts: 1,
            limit: 1,
            timeout,
            tenant: None,
        };
        let job = || -> JobFuture { Box::pin(async { Ok(()) }) };
        // A job time limit that passes the end of time.
        let outcome = queue.supervise(job(), &claim(Some(Duration::MAX))).await;
        assert!(matches!(&outcome, Outcome::Lost(why) if why == TIMING));
        // A stale time that is negative, so there is no time to give up at.
        queue.options.stale_minutes = -1_i32;
        let outcome = queue.supervise(job(), &claim(None)).await;
        assert!(matches!(&outcome, Outcome::Lost(why) if why == TIMING));
    }

    #[tokio::test(start_paused = true)]
    async fn a_schedule_sync_waits_until_the_deadline_unless_the_row_is_missing() {
        // A closed pool makes a database write distinguishable from a skipped sync,
        // without letting real SQLite I/O advance the paused clock.
        let pool = SqlitePoolOptions::new()
            .connect_lazy("sqlite::memory:")
            .unwrap();
        pool.close().await;
        let options = QueueOptions {
            heartbeat_interval: Duration::from_secs(10),
            ..QueueOptions::default()
        };
        let queue = Queue::from_pool(pool, options).unwrap();
        let job = NewJob::new("J", serde_json::Value::Null);
        let schedule = Schedule::every("a", Duration::from_secs(60), job).unwrap();
        queue
            .synced
            .lock()
            .await
            .insert(schedule.name.clone(), tokio::time::Instant::now());

        tokio::time::advance(Duration::from_millis(4999)).await;
        assert!(!queue.sync_schedule(&schedule, false).await.unwrap());
        assert!(matches!(
            queue.sync_schedule(&schedule, true).await,
            Err(Error::Database(sqlx::Error::PoolClosed))
        ));
        tokio::time::advance(Duration::from_millis(1)).await;
        assert!(matches!(
            queue.sync_schedule(&schedule, false).await,
            Err(Error::Database(sqlx::Error::PoolClosed))
        ));
    }

    #[tokio::test]
    async fn a_schedule_added_twice_is_refused_at_boot() {
        let pool = SqlitePoolOptions::new()
            .connect_lazy("sqlite::memory:")
            .unwrap();
        let mut queue = Queue::from_pool(pool, QueueOptions::default()).unwrap();
        let job = NewJob::new("J", serde_json::Value::Null);
        queue
            .schedule(Schedule::every("a", Duration::from_secs(5), job.clone()).unwrap())
            .unwrap();
        let error = queue
            .schedule(Schedule::every("a", Duration::from_secs(9), job).unwrap())
            .unwrap_err();
        assert!(error.to_string().contains("added twice"), "{error}");
    }

    #[test]
    fn a_schedule_ignores_a_delay_on_its_job() {
        let job = NewJob::new("J", serde_json::Value::Null).run_in(Duration::from_hours(1));
        let schedule = Schedule::every("s", Duration::from_secs(5), job.clone()).unwrap();
        assert_eq!(schedule.job.when, When::Now);
        let schedule = Schedule::cron("c", "0 2 * * *", job).unwrap();
        assert_eq!(schedule.job.when, When::Now);
    }

    #[test]
    fn a_schedule_name_may_be_200_characters_and_no_more() {
        let job = || NewJob::new("J", serde_json::Value::Null);
        let every = |name: String| Schedule::every(name, Duration::from_secs(5), job());
        assert!(every("s".repeat(200)).is_ok());
        assert!(every("é".repeat(200)).is_ok());
        assert!(matches!(every("s".repeat(201)), Err(Error::Schedule(_))));
        assert!(matches!(every("é".repeat(201)), Err(Error::Schedule(_))));
        assert!(Schedule::cron("s".repeat(200), "0 2 * * *", job()).is_ok());
        assert!(Schedule::cron("s".repeat(201), "0 2 * * *", job()).is_err());
    }

    #[test]
    fn queue_options_refuses_zero_intervals_and_impossible_limits() {
        for (opts, name) in [
            (
                QueueOptions {
                    poll_interval: Duration::ZERO,
                    ..QueueOptions::default()
                },
                "poll_interval",
            ),
            (
                QueueOptions {
                    maintenance_interval: Duration::ZERO,
                    ..QueueOptions::default()
                },
                "maintenance_interval",
            ),
            (
                QueueOptions {
                    max_attempts: 0,
                    ..QueueOptions::default()
                },
                "max_attempts",
            ),
            (
                QueueOptions {
                    retention_days: -1,
                    ..QueueOptions::default()
                },
                "retention_days",
            ),
            (
                QueueOptions {
                    retention_days: 36_501,
                    ..QueueOptions::default()
                },
                "retention_days",
            ),
            (
                QueueOptions {
                    stale_minutes: 5_256_001,
                    ..QueueOptions::default()
                },
                "stale_minutes",
            ),
        ] {
            let err = opts.check().unwrap_err();
            assert!(
                matches!(err, Error::OutOfRange(field) if field == name),
                "{name}: {err:?}"
            );
        }
        assert!(
            Schedule::cron(
                "too-long",
                &"0 2 * * * ".repeat(30),
                NewJob::new("J", serde_json::Value::Null)
            )
            .is_err()
        );
        assert!(
            QueueOptions {
                retention_days: 0,
                ..QueueOptions::default()
            }
            .check()
            .is_ok()
        );
    }

    #[test]
    fn a_tenant_id_is_lower_case_letters_digits_and_inner_hyphens() {
        for id in ["acme", "a1", "42", "acme-2"] {
            assert!(is_tenant_id(id), "{id}");
        }
        for id in ["", "Acme", "-acme", "acme-", "a_b", "a.b"] {
            assert!(!is_tenant_id(id), "{id}");
        }
    }

    #[test]
    fn an_error_keeps_what_caused_it_and_only_a_database_or_encoding_error_has_a_source() {
        use std::error::Error as _;
        let encoding = serde_json::from_str::<u8>("x").unwrap_err();
        let text = encoding.to_string();
        let error = Error::from(encoding);
        assert!(matches!(error, Error::Encode(_)));
        assert_eq!(error.to_string(), text);
        assert_eq!(error.source().map(ToString::to_string), Some(text));
        let database = Error::Database(sqlx::Error::RowNotFound);
        assert!(database.source().is_some());
        for none in [
            Error::Job("it broke".into()),
            Error::NotACode { what: "by" },
            Error::NotATenant,
        ] {
            assert!(none.source().is_none(), "{none}");
        }
    }

    #[test]
    fn a_cron_pattern_that_can_never_match_is_refused_at_boot() {
        // The 30th of February, and the 29th in a year with none, over and to come.
        for pattern in ["0 0 30 2 *", "0 0 0 29 2 * 2023", "0 0 0 29 2 * 2027"] {
            let job = NewJob::new("J", serde_json::Value::Null);
            let error = Schedule::cron("never", pattern, job).unwrap_err();
            assert!(matches!(&error, Error::Schedule(_)), "{error:?}");
            assert!(error.to_string().contains("can never match"), "{error}");
        }
    }

    #[test]
    fn a_cron_pattern_that_has_run_out_is_taken_at_boot() {
        for pattern in [
            "0 0 9 1 4 * 2025",
            "0 0 9 1 4 * 2020-2024",
            "0 0 0 29 2 * 2024",
        ] {
            let job = NewJob::new("J", serde_json::Value::Null);
            assert!(Schedule::cron("over", pattern, job).is_ok(), "{pattern}");
        }
    }

    #[test]
    fn a_job_and_a_schedule_say_their_names_and_a_failure_its_text() {
        let job = NewJob::new("SendMail", serde_json::Value::Null);
        assert_eq!(job.name(), "SendMail");
        let schedule = Schedule::every("hourly", Duration::from_hours(1), job).unwrap();
        assert_eq!(schedule.name(), "hourly");
        assert_eq!(
            Failure::from("the receiver is busy".to_string()).to_string(),
            "the receiver is busy"
        );
    }

    #[tokio::test]
    async fn a_queue_shows_how_much_it_holds_and_its_options_and_never_its_pool() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .connect_lazy("sqlite:///axa-no-such-folder/secret-password.sqlite3")
            .unwrap();
        let options = QueueOptions {
            workers: 3,
            ..QueueOptions::default()
        };
        let mut queue = Queue::from_pool(pool, options).unwrap();
        queue.handle("A", |_: serde_json::Value| async { Ok::<(), String>(()) });
        queue.limit("A", 1);
        queue
            .schedule(
                Schedule::every(
                    "hourly",
                    Duration::from_hours(1),
                    NewJob::new("A", serde_json::Value::Null),
                )
                .unwrap(),
            )
            .unwrap();
        assert_eq!(queue.options().workers, 3);
        let shown = format!("{queue:?}");
        assert!(
            shown.starts_with("Queue { handlers: 1, limits: 1, schedules: 1, options: "),
            "{shown}"
        );
        assert!(!shown.contains("secret-password"), "{shown}");
    }

    #[tokio::test]
    async fn sqlite_rejects_nul_bytes_zero_attempts_and_missing_connect_existing() {
        let dir = std::env::temp_dir().join(format!("axa-sqlite-q-{}", Uuid::new_v4()));
        let missing = dir.join("missing.sqlite3");
        let missing_uri = format!("sqlite://{}", missing.display());
        assert!(
            Queue::connect_existing(&missing_uri, QueueOptions::default())
                .await
                .is_err()
        );
        assert!(
            !missing.exists(),
            "connect_existing must not create missing DB"
        );

        let queue = Queue::connect("sqlite::memory:", QueueOptions::default())
            .await
            .unwrap();
        let bad_job = NewJob::new("J", serde_json::Value::Null).max_attempts(Some(0_i32));
        assert!(matches!(
            enqueue_on(queue.pool(), &bad_job).await,
            Err(Error::OutOfRange("max_attempts"))
        ));

        let nul_insert = sqlx::query(
            "INSERT INTO axa_queue (id, name, args, tenant, run_at, created_at, updated_at)
             VALUES (?1, 'J', '{}', ?2, 0, 0, 0)",
        )
        .bind(Uuid::new_v4())
        .bind("a\0b")
        .execute(queue.pool())
        .await;
        assert!(nul_insert.is_err(), "NUL byte in tenant must fail CHECK");

        let nul_act = sqlx::query(
            "INSERT INTO axa_job_acts (job_id, job_name, act, attempts, by, reason, at)
             VALUES (?1, 'J', 'cancelled', 0, 'op\0user', 'ok', 0)",
        )
        .bind(Uuid::new_v4())
        .execute(queue.pool())
        .await;
        assert!(nul_act.is_err(), "NUL byte in by must fail CHECK");
    }

    #[tokio::test]
    async fn a_limit_is_held_between_one_and_the_most_a_semaphore_allows() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .connect_lazy("sqlite:///axa-no-such-folder/queue.sqlite3")
            .unwrap();
        let mut queue = Queue::from_pool(pool, QueueOptions::default()).unwrap();
        let most = Semaphore::MAX_PERMITS;
        for (jobs, held) in [
            (0, 1),
            (1, 1),
            (most, most),
            (most.checked_add(1).unwrap_or(usize::MAX), most),
            (usize::MAX, most),
        ] {
            queue.limit("A", jobs);
            assert_eq!(queue.limits["A"].available_permits(), held, "limit {jobs}");
        }
    }

    #[tokio::test]
    async fn the_maintenance_loop_stops_when_its_sender_is_gone() {
        let rounds = std::sync::atomic::AtomicUsize::new(0);
        let round = || async {
            rounds.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        };
        // Gone before the loop starts: it takes no round at all.
        let (stop, shutdown) = watch::channel(false);
        drop(stop);
        tokio::time::timeout(
            Duration::from_secs(5),
            every_until(shutdown, Duration::from_hours(1), round),
        )
        .await
        .expect("the loop stopped before its first round");
        assert_eq!(rounds.load(std::sync::atomic::Ordering::SeqCst), 0);

        // Gone while the loop waits between rounds, the value still `false`.
        let (stop, shutdown) = watch::channel(false);
        let waiting = every_until(shutdown, Duration::from_hours(1), round);
        tokio::pin!(waiting);
        let early = tokio::time::timeout(Duration::from_millis(100), waiting.as_mut()).await;
        assert!(early.is_err(), "the loop waits while its sender lives");
        assert_eq!(rounds.load(std::sync::atomic::Ordering::SeqCst), 1);
        drop(stop);
        tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .expect("the loop stopped instead of waiting out its gap");
        assert_eq!(rounds.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    /// WRK-12 on a paused clock: a run whose every heartbeat fails is given up two
    /// heartbeats before `stale_minutes`, not sooner, and the job is stopped unfinished.
    /// `a_heartbeat_that_hangs_stops_the_job_before_another_worker_may_take_it` checks
    /// the same against a held write lock and the real clock.
    #[tokio::test(start_paused = true)]
    async fn a_run_that_cannot_report_in_is_given_up_two_heartbeats_before_stale() {
        // There is no such file, so every heartbeat fails or times out.
        let pool = SqlitePoolOptions::new()
            .connect_lazy("sqlite:///nowhere/none.db")
            .unwrap();
        let every = Duration::from_secs(1);
        let options = QueueOptions {
            heartbeat_interval: every,
            stale_minutes: 1,
            ..QueueOptions::default()
        };
        let queue = Queue::from_pool(pool, options).unwrap();
        let claim = Claimed {
            id: Uuid::nil(),
            name: "J".to_string(),
            args: serde_json::Value::Null,
            attempts: 1,
            limit: 1,
            timeout: None,
            tenant: None,
        };
        let finished = Arc::new(AtomicBool::new(false));
        let job: JobFuture = {
            let finished = finished.clone();
            Box::pin(async move {
                tokio::time::sleep(Duration::from_secs(90)).await;
                finished.store(true, AtomicOrdering::SeqCst);
                Ok(())
            })
        };
        let started = tokio::time::Instant::now();
        let outcome = queue.supervise(job, &claim).await;
        let waited = started.elapsed();
        let give_up = Duration::from_secs(58);
        assert!(
            waited >= give_up && waited <= give_up + every,
            "given up after {waited:?}"
        );
        assert!(
            matches!(&outcome, Outcome::Lost(why) if why.contains("could not report in for 58s")),
            "the run was not given up as unheard"
        );
        assert!(!finished.load(AtomicOrdering::SeqCst), "the job ran on");
    }

    /// WRK-47: a try that failed may still have been written, so the row says.
    #[tokio::test]
    async fn a_previous_result_counts_only_after_an_uncertain_write() {
        let queue = Queue::connect("sqlite::memory:", QueueOptions::default())
            .await
            .unwrap();
        let id = queue.enqueue("J", serde_json::Value::Null).await.unwrap();
        let claim = queue.claim(&["J".to_string()]).await.unwrap().unwrap();
        assert_eq!(claim.id, id);
        let done = Ending::Completed;
        assert!(queue.write_ending(&claim, &done, false).await.unwrap());
        // This run's own result, written by a try whose answer never came.
        assert!(queue.write_ending(&claim, &done, true).await.unwrap());
        // With no such try, a row out of this run's hands means that it lost its claim.
        assert!(!queue.write_ending(&claim, &done, false).await.unwrap());
    }

    #[tokio::test]
    async fn an_in_memory_queue_keeps_its_connections_and_a_file_does_not() {
        let dir = std::env::temp_dir().join(format!("axa-sqlite-q-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = format!("sqlite://{}", dir.join("q.sqlite3").display());
        for (uri, kept) in [
            ("sqlite::memory:", true),
            ("sqlite://q?mode=memory", true),
            (file.as_str(), false),
        ] {
            let queue = Queue::connect(uri, QueueOptions::default()).await.unwrap();
            let options = queue.pool().options();
            assert_eq!(options.get_idle_timeout().is_none(), kept, "{uri}");
            assert_eq!(options.get_max_lifetime().is_none(), kept, "{uri}");
            queue.pool().close().await;
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn schedule_debug_and_overlong_cron_pattern_are_handled() {
        let every = Schedule::every(
            "heartbeat",
            Duration::from_secs(30),
            NewJob::new("Ping", serde_json::Value::Null),
        )
        .unwrap();
        let shown = format!("{every:?}");
        assert!(shown.starts_with("Schedule {"), "{shown}");
        assert!(shown.contains("heartbeat"), "{shown}");
        assert!(shown.contains("interval: Some("), "{shown}");

        let cron = Schedule::cron(
            "nightly",
            "0 2 * * *",
            NewJob::new("Sweep", serde_json::Value::Null),
        )
        .unwrap();
        let shown = format!("{cron:?}");
        assert!(shown.contains("cron: Some(\"0 2 * * *\")"), "{shown}");

        let too_long = "0 ".repeat(130);
        let err = Schedule::cron(
            "long",
            &too_long,
            NewJob::new("Sweep", serde_json::Value::Null),
        )
        .unwrap_err();
        assert!(matches!(err, Error::Schedule(ref msg) if msg.contains("255")));

        // An exact 255-byte cron pattern is accepted, and `InUtc::checked_add_seconds` advances time.
        let exact_255 = format!("0 {}2 * * *", " ".repeat(246));
        assert_eq!(exact_255.len(), 255);
        assert!(
            Schedule::cron(
                "exact_255",
                &exact_255,
                NewJob::new("Sweep", serde_json::Value::Null),
            )
            .is_ok()
        );
        let epoch = InUtc(Timestamp::UNIX_EPOCH);
        let added = croner::CronDateTime::checked_add_seconds(&epoch, 60).unwrap();
        assert_eq!(added.0.as_second(), 60);
    }
}
