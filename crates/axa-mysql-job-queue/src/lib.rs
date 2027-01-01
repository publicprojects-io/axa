//! A MySQL job queue, worker pool, and recurring schedules: the MySQL twin of
//! `axa-postgres-job-queue`, with the same API and the same behaviour.
//!
//! Jobs live in one `axa_queue` table. Each job loop claims the ready job with the
//! highest priority, oldest first, in a short transaction using `FOR UPDATE SKIP
//! LOCKED`, so two loops can never claim the same row and no broker is needed.
//!
//! It needs MySQL 8.4 or later. MariaDB is not supported. Every time is UTC on the
//! database's clock, whatever the session's `time_zone`. Job names are at most 255
//! characters, and compared byte for byte. Tables made by 0.5.0 or earlier compare
//! with `utf8mb4_bin`, which pads with spaces, until [`UPGRADE_COLLATION`], one of
//! [`SETUP_STATEMENTS`], moves them, and [`Queue::connect_existing`] refuses them
//! until then.
//!
//! Setup creates two triggers. With binary logging on, as it is by default, MySQL
//! lets only a role with `SUPER` create one, unless `log_bin_trust_function_creators`
//! is on. Run [`SETUP_STATEMENTS`] in a migration as such a role, and give the
//! service [`Queue::connect_existing`].
//!
//! ```no_run
//! use std::time::Duration;
//! use axa_mysql_job_queue::{NewJob, Queue, QueueOptions, Schedule};
//! use tokio::sync::watch;
//!
//! # async fn example(uri: &str) -> axa_mysql_job_queue::Result<()> {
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
//! # async fn example(queue: &axa_mysql_job_queue::Queue, id: uuid::Uuid) -> axa_mysql_job_queue::Result<()> {
//! let mut transaction = queue.pool().begin().await?;
//! let cancelled = axa_mysql_job_queue::cancel(&mut transaction, id, "ops:alice", "customer_asked").await?;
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
//! them. MySQL has no trigger for `TRUNCATE`, which needs the `DROP` privilege, so
//! give the service's role no `DROP` on `axa_job_acts`. An act names its job by id,
//! with no foreign key, so it outlives the job's row. [`Queue::acts`] reads a job's
//! acts.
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
//! The `args` column is plain JSON, and finished rows are deleted after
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
    AssertSqlSafe, Connection, MySql, MySqlConnection, MySqlPool, Row, Transaction,
    mysql::{MySqlArguments, MySqlPoolOptions},
    pool::PoolConnection,
    query::Query,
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

/// Every table compares names byte for byte, so `Report` and `report` are two jobs.
const SETUP: &str = "CREATE TABLE IF NOT EXISTS axa_queue (
    id BINARY(16) NOT NULL PRIMARY KEY,
    name VARCHAR(255) NOT NULL,
    args JSON NOT NULL,
    status VARCHAR(16) NOT NULL DEFAULT 'queued',
    error TEXT,
    attempts INT NOT NULL DEFAULT 0,
    max_attempts INT,
    priority SMALLINT NOT NULL DEFAULT 0,
    timeout_ms BIGINT,
    run_at DATETIME(6) NOT NULL,
    started_at DATETIME(6),
    created_at DATETIME(6) NOT NULL,
    updated_at DATETIME(6) NOT NULL,
    INDEX axa_queue_claim (status, priority DESC, run_at),
    INDEX axa_queue_stale (status, updated_at)
) ENGINE = InnoDB DEFAULT CHARSET = utf8mb4 COLLATE = utf8mb4_0900_bin";
/// The tenant a job runs for, when it has one, as an auth crate's `Tenant` names it.
/// MySQL has no `ADD COLUMN IF NOT EXISTS`, so this adds the column only where
/// `information_schema` has none, and is safe to repeat. Its statements run on one
/// connection, in one string, as [`run_setup`] and a migration tool run them.
const SETUP_TENANT: &str = "SET @axa_queue_tenant = IF(
    (SELECT COUNT(*) FROM information_schema.columns
        WHERE table_schema = DATABASE() AND table_name = 'axa_queue'
          AND column_name = 'tenant') = 0,
    'ALTER TABLE axa_queue ADD COLUMN tenant VARCHAR(63) NULL,
        ADD CONSTRAINT axa_queue_tenant_id
        CHECK (REGEXP_LIKE(tenant, ''^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$'', ''c''))',
    'DO 0');
PREPARE axa_queue_tenant FROM @axa_queue_tenant;
EXECUTE axa_queue_tenant;
DEALLOCATE PREPARE axa_queue_tenant";
/// Whether a job lost with its worker may run again. No job queued before this column
/// said so. Added, as the tenant is, only where `information_schema` has none.
const SETUP_SAFE_TO_REPEAT: &str = "SET @axa_queue_repeat = IF(
    (SELECT COUNT(*) FROM information_schema.columns
        WHERE table_schema = DATABASE() AND table_name = 'axa_queue'
          AND column_name = 'safe_to_repeat') = 0,
    'ALTER TABLE axa_queue ADD COLUMN safe_to_repeat BOOLEAN NOT NULL DEFAULT FALSE',
    'DO 0');
PREPARE axa_queue_repeat FROM @axa_queue_repeat;
EXECUTE axa_queue_repeat;
DEALLOCATE PREPARE axa_queue_repeat";
/// The key a job is unique by while it is queued or running, when it has one. MySQL
/// has no partial index, so `unique_slot` is the tenant and key while the job is
/// queued or running and `NULL` otherwise, and a unique index holds one job per
/// name and slot, as it lets any number of `NULL`s by. A tenant id has no space, so
/// the slot names its tenant and key apart. Added, as the tenant is, only where
/// `information_schema` shows no `unique_key` column.
const SETUP_UNIQUE_KEY: &str = "SET @axa_queue_unique = IF(
    (SELECT COUNT(*) FROM information_schema.columns
        WHERE table_schema = DATABASE() AND table_name = 'axa_queue'
          AND column_name = 'unique_key') = 0,
    'ALTER TABLE axa_queue ADD COLUMN unique_key VARCHAR(200) NULL,
        ADD CONSTRAINT axa_queue_unique_key_code CHECK (
            CHAR_LENGTH(unique_key) BETWEEN 1 AND 200
            AND NOT REGEXP_LIKE(unique_key, ''[[:cntrl:]]'')),
        ADD COLUMN unique_slot VARCHAR(264) GENERATED ALWAYS AS (
            IF(unique_key IS NOT NULL AND status IN (''queued'', ''running''),
                CONCAT(COALESCE(tenant, ''''), '' '', unique_key), NULL)) VIRTUAL',
    'DO 0');
PREPARE axa_queue_unique FROM @axa_queue_unique;
EXECUTE axa_queue_unique;
DEALLOCATE PREPARE axa_queue_unique";
/// One job queued or running per name and slot, added where there is no such index.
const SETUP_UNIQUE_INDEX: &str = "SET @axa_queue_unique_index = IF(
    (SELECT COUNT(*) FROM information_schema.statistics
        WHERE table_schema = DATABASE() AND table_name = 'axa_queue'
          AND index_name = 'axa_queue_unique') = 0,
    'ALTER TABLE axa_queue ADD UNIQUE INDEX axa_queue_unique (name, unique_slot)',
    'DO 0');
PREPARE axa_queue_unique_index FROM @axa_queue_unique_index;
EXECUTE axa_queue_unique_index;
DEALLOCATE PREPARE axa_queue_unique_index";
const SETUP_SCHEDULE: &str = "CREATE TABLE IF NOT EXISTS axa_schedule (
    name VARCHAR(200) NOT NULL PRIMARY KEY,
    due_at DATETIME(6) NOT NULL,
    last_job BINARY(16),
    interval_ms BIGINT,
    seen_at DATETIME(6) NOT NULL,
    archived_at DATETIME(6),
    created_at DATETIME(6) NOT NULL,
    updated_at DATETIME(6) NOT NULL
) ENGINE = InnoDB DEFAULT CHARSET = utf8mb4 COLLATE = utf8mb4_0900_bin";
/// A schedule's cron pattern and termination time, added only where
/// `information_schema` shows none.
const SETUP_SCHEDULE_CRON: &str = "SET @axa_schedule_cron = (SELECT CASE
    WHEN COALESCE(SUM(column_name = 'cron'), 0) = 0
     AND COALESCE(SUM(column_name = 'ended_at'), 0) = 0
        THEN 'ALTER TABLE axa_schedule ADD COLUMN cron VARCHAR(255) NULL, ADD COLUMN ended_at DATETIME(6) NULL'
    WHEN COALESCE(SUM(column_name = 'cron'), 0) = 0
        THEN 'ALTER TABLE axa_schedule ADD COLUMN cron VARCHAR(255) NULL'
    WHEN COALESCE(SUM(column_name = 'ended_at'), 0) = 0
        THEN 'ALTER TABLE axa_schedule ADD COLUMN ended_at DATETIME(6) NULL'
    ELSE 'DO 0'
    END
    FROM information_schema.columns
    WHERE table_schema = DATABASE() AND table_name = 'axa_schedule');
PREPARE axa_schedule_cron FROM @axa_schedule_cron;
EXECUTE axa_schedule_cron;
DEALLOCATE PREPARE axa_schedule_cron";
/// A person's acts on jobs. This table is a record (P-7): it is only ever inserted
/// into, and its triggers refuse `UPDATE` and `DELETE`. A job row is state, and
/// retention deletes it, so an act names its job by id with no foreign key, and keeps
/// the job's name and attempts as they were when the act was done.
const SETUP_ACTS: &str = "CREATE TABLE IF NOT EXISTS axa_job_acts (
    id BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY,
    job_id BINARY(16) NOT NULL,
    job_name VARCHAR(255) NOT NULL,
    act VARCHAR(16) NOT NULL,
    attempts INT NOT NULL,
    `by` VARCHAR(200) NOT NULL,
    reason VARCHAR(200) NOT NULL,
    `at` DATETIME(6) NOT NULL,
    INDEX axa_job_acts_job (job_id, id),
    CONSTRAINT axa_job_acts_act CHECK (act IN ('cancelled', 'retried', 'released')),
    CONSTRAINT axa_job_acts_by CHECK (
        CHAR_LENGTH(`by`) BETWEEN 1 AND 200 AND NOT REGEXP_LIKE(`by`, '[[:cntrl:]]')),
    CONSTRAINT axa_job_acts_reason CHECK (
        CHAR_LENGTH(reason) BETWEEN 1 AND 200 AND NOT REGEXP_LIKE(reason, '[[:cntrl:]]'))
) ENGINE = InnoDB DEFAULT CHARSET = utf8mb4 COLLATE = utf8mb4_0900_bin";
/// Converts one table, and its text columns, to `utf8mb4_0900_bin` where
/// `information_schema` shows it or any of them on another collation, and does nothing
/// otherwise.
macro_rules! to_0900_bin {
    ($table:literal) => {
        concat!(
            "SET @axa_queue_collation = IF(
    (SELECT COUNT(*) FROM information_schema.columns
        WHERE table_schema = DATABASE() AND table_name = '",
            $table,
            "'
          AND collation_name IS NOT NULL AND collation_name <> 'utf8mb4_0900_bin')
    + (SELECT COUNT(*) FROM information_schema.tables
        WHERE table_schema = DATABASE() AND table_name = '",
            $table,
            "'
          AND table_collation <> 'utf8mb4_0900_bin') = 0,
    'DO 0',
    'ALTER TABLE ",
            $table,
            " CONVERT TO CHARACTER SET utf8mb4 COLLATE utf8mb4_0900_bin');
PREPARE axa_queue_collation FROM @axa_queue_collation;
EXECUTE axa_queue_collation;
DEALLOCATE PREPARE axa_queue_collation"
        )
    };
}

/// Moves tables made by `axa-mysql-job-queue` 0.5.0 or earlier from `utf8mb4_bin` to
/// `utf8mb4_0900_bin`. `utf8mb4_bin` pads with spaces, so on those tables the unique
/// keys `invoice` and `invoice ` named one job, and so did two such schedule names.
/// This converts every text column of `axa_queue`, `axa_schedule`, and
/// `axa_job_acts`, the generated `unique_slot` included, and so rebuilds their indexes:
/// a copy of each table, which takes time on a long one. No two rows that were apart
/// come together, as `utf8mb4_0900_bin` tells more strings apart, never fewer.
///
/// It is the eleventh of [`SETUP_STATEMENTS`], so [`Queue::connect`] runs it, and a
/// migration that runs [`SETUP_STATEMENTS`] again runs it. It is safe to repeat: a
/// table already converted is left alone. [`Queue::check`], and so
/// [`Queue::connect_existing`], refuse a table that has not been.
pub const UPGRADE_COLLATION: &str = concat!(
    to_0900_bin!("axa_queue"),
    ";\n",
    to_0900_bin!("axa_schedule"),
    ";\n",
    to_0900_bin!("axa_job_acts")
);
/// Refuses an `UPDATE`, whoever sends it.
const SETUP_ACTS_UPDATE: &str = "CREATE TRIGGER IF NOT EXISTS axa_job_acts_refuse_update
    BEFORE UPDATE ON axa_job_acts FOR EACH ROW
    SIGNAL SQLSTATE '45000'
    SET MESSAGE_TEXT = 'UPDATE on axa_job_acts is refused: acts on jobs are only ever added to'";
/// Refuses a `DELETE`, whoever sends it.
const SETUP_ACTS_DELETE: &str = "CREATE TRIGGER IF NOT EXISTS axa_job_acts_refuse_delete
    BEFORE DELETE ON axa_job_acts FOR EACH ROW
    SIGNAL SQLSTATE '45000'
    SET MESSAGE_TEXT = 'DELETE on axa_job_acts is refused: acts on jobs are only ever added to'";
/// The refusing triggers [`Queue::check`] requires, each with the change it refuses.
const ACTS_TRIGGERS: [(&str, &str); 2] = [
    ("axa_job_acts_refuse_update", "UPDATE"),
    ("axa_job_acts_refuse_delete", "DELETE"),
];
const PRESENT_TRIGGERS: &str = "SELECT TRIGGER_NAME AS name, EVENT_MANIPULATION AS event
    FROM information_schema.TRIGGERS
    WHERE EVENT_OBJECT_SCHEMA = DATABASE() AND EVENT_OBJECT_TABLE = 'axa_job_acts'
      AND ACTION_TIMING = 'BEFORE'";
/// Named lock for table setup, held by one connection at a time.
const SETUP_LOCK: &str = "SELECT GET_LOCK('axa_queue_setup', 60)";
const SETUP_UNLOCK: &str = "SELECT RELEASE_LOCK('axa_queue_setup')";

/// A `DATETIME(6)` column, which holds UTC, as microseconds since the Unix epoch.
/// `DATETIME` has no time zone, so the difference is exact whatever the session's
/// `time_zone`, which `UNIX_TIMESTAMP` would apply.
macro_rules! epoch_micros {
    ($column:literal) => {
        concat!(
            "TIMESTAMPDIFF(MICROSECOND, '1970-01-01 00:00:00', ",
            $column,
            ")"
        )
    };
}

/// A placeholder of microseconds since the Unix epoch, as a `DATETIME(6)` in UTC, and
/// `NULL` for `NULL`. `FROM_UNIXTIME` would read it in the session's `time_zone`.
macro_rules! from_epoch_micros {
    () => {
        "(CAST('1970-01-01' AS DATETIME(6)) + INTERVAL ? MICROSECOND)"
    };
}

const ENQUEUE: &str = concat!(
    "INSERT INTO axa_queue
    (id, name, args, max_attempts, priority, run_at, timeout_ms, tenant,
        safe_to_repeat, created_at, updated_at)
    VALUES (?, ?, ?, ?, ?, COALESCE(",
    from_epoch_micros!(),
    ", UTC_TIMESTAMP(6) + INTERVAL ? MICROSECOND), ?, ?, ?,
        UTC_TIMESTAMP(6), UTC_TIMESTAMP(6))"
);
/// Queue a job with a key, unless one of its name, tenant, and key is queued or
/// running. A duplicate changes nothing, and locks the job there until the
/// transaction ends, so that [`UNIQUE_FIND`] reads it.
const ENQUEUE_UNIQUE: &str = concat!(
    "INSERT INTO axa_queue
    (id, name, args, max_attempts, priority, run_at, timeout_ms, tenant,
        safe_to_repeat, unique_key,
        created_at, updated_at)
    VALUES (?, ?, ?, ?, ?, COALESCE(",
    from_epoch_micros!(),
    ", UTC_TIMESTAMP(6) + INTERVAL ? MICROSECOND), ?, ?, ?, ?,
        UTC_TIMESTAMP(6), UTC_TIMESTAMP(6))
    ON DUPLICATE KEY UPDATE unique_key = axa_queue.unique_key"
);
/// The job queued or running for a name, tenant, and key. A locking read, so it sees
/// the latest committed row whatever the transaction's snapshot.
const UNIQUE_FIND: &str = "SELECT id FROM axa_queue
    WHERE name = ? AND unique_slot = CONCAT(COALESCE(?, ''), ' ', ?) FOR SHARE";
/// The ready job with the highest priority, oldest first, among `names`, which
/// [`placeholders`] fills in.
const CLAIM_PICK: &str = "SELECT id, attempts FROM axa_queue
    WHERE status = 'queued' AND run_at <= UTC_TIMESTAMP(6) AND name IN ({names})
    ORDER BY priority DESC, run_at
    LIMIT 1
    FOR UPDATE SKIP LOCKED";
const CLAIM_MARK: &str = "UPDATE axa_queue
    SET status = 'running', started_at = UTC_TIMESTAMP(6), updated_at = UTC_TIMESTAMP(6),
        attempts = attempts + 1
    WHERE id = ?";
const CLAIMED: &str =
    "SELECT id, name, args, attempts, max_attempts, timeout_ms, tenant FROM axa_queue
     WHERE id = ? AND status = 'running' AND attempts = ? AND started_at IS NOT NULL";
/// `attempts` identifies this run of the job, so a run that was given up on
/// finds no row here and changes nothing.
const HEARTBEAT: &str = concat!(
    "UPDATE axa_queue SET updated_at = ",
    from_epoch_micros!(),
    " WHERE id = ? AND attempts = ? AND status = 'running'"
);
const LAST_BEAT: &str = concat!(
    "SELECT ",
    epoch_micros!("updated_at"),
    " FROM axa_queue WHERE id = ? AND attempts = ? AND status = 'running'"
);
const FINISH: &str = "UPDATE axa_queue SET status = ?, error = ?, updated_at = UTC_TIMESTAMP(6)
    WHERE id = ? AND attempts = ? AND status = 'running'";
const RETRY: &str = "UPDATE axa_queue
    SET status = 'queued', error = ?, started_at = NULL, updated_at = UTC_TIMESTAMP(6),
        run_at = UTC_TIMESTAMP(6) + INTERVAL ? MICROSECOND
    WHERE id = ? AND attempts = ? AND status = 'running'";
/// A run claimed as its process was told to stop, and never started. It had no try, so
/// refund one up to the largest attempt number. Keep `attempts` to fence a
/// retry of this update after another worker has claimed the job.
const RETURN: &str = "UPDATE axa_queue
    SET status = 'queued', started_at = NULL, updated_at = UTC_TIMESTAMP(6),
        max_attempts = ?
    WHERE id = ? AND attempts = ? AND status = 'running'";
/// Stale running jobs, locked for recovery under `READ COMMITTED`.
const STALE_JOBS: &str = "SELECT id, attempts, max_attempts, safe_to_repeat FROM axa_queue
    WHERE status = 'running' AND updated_at < UTC_TIMESTAMP(6) - INTERVAL ? MINUTE
    FOR UPDATE";
/// A job lost with its worker may have done part of its work, so it waits for a person,
/// unless it was queued as safe to repeat.
const REVIEW_STALE: &str = concat!(
    "UPDATE axa_queue
    SET status = 'needs_review', error = 'abandoned by its worker', updated_at = ",
    from_epoch_micros!(),
    " WHERE id = ? AND attempts = ? AND status = 'running'"
);
const REVIEW_STALE_CHECK: &str = concat!(
    "SELECT 1 FROM axa_queue
    WHERE id = ? AND attempts = ? AND status = 'needs_review'
      AND error = 'abandoned by its worker' AND ",
    epoch_micros!("updated_at"),
    " = ?"
);
const REQUEUE_STALE: &str = concat!(
    "UPDATE axa_queue
    SET status = 'queued', started_at = NULL, updated_at = ",
    from_epoch_micros!(),
    " WHERE id = ? AND attempts = ? AND status = 'running'"
);
const REQUEUE_STALE_CHECK: &str = concat!(
    "SELECT 1 FROM axa_queue
    WHERE id = ? AND attempts = ? AND status = 'queued'
      AND started_at IS NULL AND ",
    epoch_micros!("updated_at"),
    " = ?"
);
const FAIL_STALE: &str = concat!(
    "UPDATE axa_queue
    SET status = 'failed', error = 'abandoned by its worker', updated_at = ",
    from_epoch_micros!(),
    " WHERE id = ? AND attempts = ? AND status = 'running'"
);
const FAIL_STALE_CHECK: &str = concat!(
    "SELECT 1 FROM axa_queue
    WHERE id = ? AND attempts = ? AND status = 'failed'
      AND error = 'abandoned by its worker' AND ",
    epoch_micros!("updated_at"),
    " = ?"
);
const PURGE: &str = "DELETE FROM axa_queue
    WHERE status IN ('completed', 'failed', 'cancelled')
      AND updated_at < UTC_TIMESTAMP(6) - INTERVAL ? DAY";
const STATUS: &str = concat!(
    "SELECT id, name, status, attempts, max_attempts, priority, error,
    timeout_ms, tenant, unique_key, ",
    epoch_micros!("run_at"),
    " AS run_at, ",
    epoch_micros!("started_at"),
    " AS started_at, ",
    epoch_micros!("created_at"),
    " AS created_at, ",
    epoch_micros!("updated_at"),
    " AS updated_at FROM axa_queue WHERE id = ?"
);
/// A run that lost its claim stops, and its job waits for a person. Another run
/// may hold the row by now, and this stops that one too, at its next report.
/// A row already completed or already released/retried at or after this run's attempt
/// is left alone.
const MARK_LOST: &str =
    "UPDATE axa_queue SET status = 'needs_review', error = ?, updated_at = UTC_TIMESTAMP(6)
    WHERE id = ? AND status IN ('queued', 'running', 'failed')
      AND NOT EXISTS (
          SELECT 1 FROM axa_job_acts
          WHERE job_id = ? AND act IN ('released', 'retried') AND attempts >= ?
      )";
/// A skipped write needs another try only while the job is still eligible.
/// A retry or release by an operator always takes precedence.
const REVIEW_PENDING: &str = "SELECT 1 FROM axa_queue
    WHERE id = ? AND status IN ('queued', 'running', 'failed')
      AND NOT EXISTS (
          SELECT 1 FROM axa_job_acts
          WHERE job_id = ? AND act IN ('released', 'retried') AND attempts >= ?
      )";
/// The job's row, locked before a run given up on writes to it.
const JOB_LOCK: &str = "SELECT 1 FROM axa_queue WHERE id = ? FOR UPDATE";
/// The job a person acts on, locked until their transaction ends.
const ACT_LOCK: &str = "SELECT name, attempts, status, tenant, unique_key FROM axa_queue
    WHERE id = ? FOR UPDATE";
const CANCEL: &str =
    "UPDATE axa_queue SET status = 'cancelled', updated_at = UTC_TIMESTAMP(6) WHERE id = ?";
/// A retried job gets one more try. `attempts` keeps rising, as it identifies
/// each run, so a run given up on still cannot write over the new one.
const RETRY_FAILED: &str = "UPDATE axa_queue
    SET status = 'queued', run_at = UTC_TIMESTAMP(6), started_at = NULL,
        updated_at = UTC_TIMESTAMP(6), max_attempts = attempts + 1
    WHERE id = ?";
const ACT_KEEP: &str = "INSERT INTO axa_job_acts
    (job_id, job_name, act, attempts, `by`, reason, `at`)
    VALUES (?, ?, ?, ?, ?, ?, UTC_TIMESTAMP(6))";
/// Read the job and the new act together after triggers have run. A row
/// count or a returned row alone cannot prove the requested change stuck.
const ACT_CHECK: &str = "SELECT 1 FROM axa_queue q
    JOIN axa_job_acts a ON a.job_id = q.id AND a.job_name = q.name AND a.attempts = q.attempts
    WHERE q.id = ? AND a.id = ? AND a.act = ? AND a.`by` = ? AND a.reason = ?
      AND q.name = ? AND q.attempts = ?
      AND ((a.act = 'cancelled' AND q.status = 'cancelled')
        OR (a.act IN ('retried', 'released') AND q.status = 'queued'
            AND q.started_at IS NULL AND q.max_attempts = q.attempts + 1
            AND q.run_at = q.updated_at))";
const ACTS: &str = concat!(
    "SELECT id, job_id, job_name, act, attempts, `by`, reason, ",
    epoch_micros!("`at`"),
    " AS `at`
    FROM axa_job_acts WHERE job_id = ? ORDER BY id"
);
const COUNTS: &str = "SELECT
    CAST(COALESCE(SUM(status = 'queued' AND run_at <= UTC_TIMESTAMP(6)), 0) AS SIGNED) AS ready,
    CAST(COALESCE(SUM(status = 'queued' AND run_at > UTC_TIMESTAMP(6)), 0) AS SIGNED) AS waiting,
    CAST(COALESCE(SUM(status = 'running'), 0) AS SIGNED) AS running,
    CAST(COALESCE(SUM(status = 'completed'), 0) AS SIGNED) AS completed,
    CAST(COALESCE(SUM(status = 'failed'), 0) AS SIGNED) AS failed,
    CAST(COALESCE(SUM(status = 'cancelled'), 0) AS SIGNED) AS cancelled,
    CAST(COALESCE(SUM(status = 'needs_review'), 0) AS SIGNED) AS needs_review,
    TIMESTAMPDIFF(MICROSECOND,
        MIN(CASE WHEN status = 'queued' AND run_at <= UTC_TIMESTAMP(6) THEN run_at END),
        UTC_TIMESTAMP(6)) / 1e6 AS oldest
    FROM axa_queue";
/// Make the row if there is none. The upsert changes nothing on a row that exists.
const SCHEDULE_CREATE: &str = concat!(
    "INSERT INTO axa_schedule
    (name, due_at, interval_ms, cron, ended_at, seen_at, created_at, updated_at)
    VALUES (?, COALESCE(",
    from_epoch_micros!(),
    ", UTC_TIMESTAMP(6)), ?, ?, IF(?, UTC_TIMESTAMP(6), NULL), UTC_TIMESTAMP(6), UTC_TIMESTAMP(6),
        UTC_TIMESTAMP(6))
    ON DUPLICATE KEY UPDATE name = name"
);
/// Say this schedule is still in code: restore it if it was archived, and note the
/// interval or pattern. A changed pattern takes its next time from the new pattern.
/// MySQL sets columns left to right, so `due_at` and `ended_at` read the old `cron`
/// and `interval_ms` before updating them.
const SCHEDULE_SEEN: &str = concat!(
    "UPDATE axa_schedule
    SET seen_at = UTC_TIMESTAMP(6), archived_at = NULL,
        due_at = IF((? IS NOT NULL AND NOT (cron <=> ?)) OR (? IS NULL AND cron IS NOT NULL), COALESCE(",
    from_epoch_micros!(),
    ", UTC_TIMESTAMP(6)), due_at),
        ended_at = IF(NOT (cron <=> ?) OR NOT (interval_ms <=> ?), IF(?, UTC_TIMESTAMP(6), NULL), ended_at),
        interval_ms = ?,
        cron = ?
    WHERE name = ? AND (? OR seen_at < UTC_TIMESTAMP(6) - INTERVAL ? MINUTE
        OR (interval_ms <=> ? AND CAST(cron AS BINARY) <=> CAST(? AS BINARY)))"
);
/// Check a refresh while still holding the row. MySQL reports a match
/// even when a trigger left the old definition in place.
const SCHEDULE_SYNCED: &str = "SELECT 1 FROM axa_schedule
    WHERE name = ? AND interval_ms <=> ? AND CAST(cron AS BINARY) <=> CAST(? AS BINARY)
      AND archived_at IS NULL";
const SCHEDULE_LOCK: &str = concat!(
    "SELECT last_job, interval_ms, cron, due_at <= UTC_TIMESTAMP(6) AS due, ",
    epoch_micros!("UTC_TIMESTAMP(6)"),
    " AS now
    FROM axa_schedule
    WHERE name = ? AND archived_at IS NULL AND ended_at IS NULL FOR UPDATE SKIP LOCKED"
);
const SCHEDULE_EXISTS: &str =
    "SELECT EXISTS (SELECT 1 FROM axa_schedule WHERE name = ?) AS present";
/// Archive schedules no live process has in code. A row any process still ticks
/// is seen within a minute, so one unseen for `stale_minutes` is in none, and an
/// old replica in a rolling deploy keeps its schedules until it stops. `{kept}`
/// leaves out the names this process has.
const SCHEDULE_ARCHIVE_CANDIDATES: &str = "SELECT name FROM axa_schedule
    WHERE archived_at IS NULL AND seen_at < UTC_TIMESTAMP(6) - INTERVAL ? MINUTE{kept}
    FOR UPDATE";
const SCHEDULE_ARCHIVE: &str = concat!(
    "UPDATE axa_schedule SET archived_at = ",
    from_epoch_micros!(),
    ", updated_at = ",
    from_epoch_micros!(),
    " WHERE name = ? AND archived_at IS NULL"
);
const SCHEDULE_ARCHIVE_CHECK: &str = concat!(
    "SELECT 1 FROM axa_schedule WHERE name = ? AND ",
    epoch_micros!("archived_at"),
    " = ? AND ",
    epoch_micros!("updated_at"),
    " = ?"
);
const SCHEDULES: &str = concat!(
    "SELECT s.name, s.interval_ms, s.cron, ",
    epoch_micros!("s.due_at"),
    " AS due_at, s.last_job, ",
    epoch_micros!("s.seen_at"),
    " AS seen_at, ",
    epoch_micros!("s.archived_at"),
    " AS archived_at, ",
    epoch_micros!("s.ended_at"),
    " AS ended_at, ",
    epoch_micros!("s.created_at"),
    " AS created_at, q.status AS last_status, q.error AS last_error
    FROM axa_schedule s LEFT JOIN axa_queue q ON q.id = s.last_job ORDER BY s.name"
);
const SCHEDULE_BUSY: &str = "SELECT EXISTS (SELECT 1 FROM axa_queue
    WHERE id = ? AND status IN ('queued', 'running')) AS busy";
/// The next due time after now, a whole number of intervals from the last, on the
/// database's clock. One expression gives no drift, one catch-up, and no stacking.
const SCHEDULE_ADVANCE: &str = concat!(
    "UPDATE axa_schedule
    SET due_at = due_at + INTERVAL
            (? * (FLOOR(TIMESTAMPDIFF(MICROSECOND, due_at, ",
    from_epoch_micros!(),
    ") / ?) + 1))
            MICROSECOND,
        last_job = COALESCE(?, last_job), seen_at = UTC_TIMESTAMP(6), updated_at = UTC_TIMESTAMP(6)
    WHERE name = ?"
);
/// A cron schedule's next due time, the pattern's next after now.
const SCHEDULE_ADVANCE_TO: &str = concat!(
    "UPDATE axa_schedule
    SET due_at = ",
    from_epoch_micros!(),
    ", last_job = COALESCE(?, last_job), seen_at = UTC_TIMESTAMP(6), updated_at = UTC_TIMESTAMP(6)
    WHERE name = ?"
);
/// Marks a cron schedule ended after its final occurrence.
const SCHEDULE_END: &str = "UPDATE axa_schedule
    SET ended_at = UTC_TIMESTAMP(6), last_job = COALESCE(?, last_job), seen_at = UTC_TIMESTAMP(6), updated_at = UTC_TIMESTAMP(6)
    WHERE name = ?";
/// Check the due time against the clock used to decide this tick. Even a
/// successful UPDATE can leave the row unchanged if a trigger intervenes.
const SCHEDULE_ADVANCED: &str = concat!(
    "SELECT 1 FROM axa_schedule WHERE name = ? AND last_job = ?
     AND CASE WHEN ? THEN ended_at IS NOT NULL ELSE ended_at IS NULL AND due_at > ",
    from_epoch_micros!(),
    " END"
);
/// The isolation level for the queue's own transactions. Under the default,
/// `REPEATABLE READ`, a claim would hold gap locks that make other loops and
/// `INSERT`s wait.
const READ_COMMITTED: &str = "SET TRANSACTION ISOLATION LEVEL READ COMMITTED";

/// The statements that make the queue's tables, in order, each safe to repeat. A
/// service whose role may not change the schema runs these in a migration, and calls
/// [`Queue::connect_existing`]. They need MySQL 8.4 or later, and a role that may
/// create triggers. Run them as plain SQL, such as with [`sqlx::raw_sql`]: MySQL does
/// not prepare `CREATE TRIGGER`.
pub const SETUP_STATEMENTS: [&str; 11] = [
    SETUP,
    SETUP_TENANT,
    SETUP_SAFE_TO_REPEAT,
    SETUP_UNIQUE_KEY,
    SETUP_UNIQUE_INDEX,
    SETUP_SCHEDULE,
    SETUP_SCHEDULE_CRON,
    SETUP_ACTS,
    UPGRADE_COLLATION,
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

/// `?, ?, ?` for `count` values, as MySQL has no array to bind.
fn placeholders(count: usize) -> String {
    vec!["?"; count].join(", ")
}

/// A time read as microseconds since the Unix epoch, as `epoch_micros!` gives it.
fn at(micros: i64) -> Result<Timestamp> {
    Timestamp::from_microsecond(micros).map_err(|_| Error::Job("a time out of range".to_string()))
}

/// A time that may be missing, read as microseconds since the Unix epoch.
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

/// Add `job` on `executor`, usually the caller's transaction, and return its id.
/// The job then commits or rolls back with the transaction. A job with a
/// [`NewJob::unique`] key that is already queued or running adds nothing, and the id
/// is that job's. `connection` is a transaction, as `&mut transaction`, or a pool's
/// connection. MySQL has no `RETURNING`, so a unique job takes two statements, which
/// run in a transaction of their own, or a savepoint in the caller's.
///
/// # Errors
///
/// Fails on a database error, with [`Error::NotATenant`] for a tenant that is not a
/// tenant id, and with [`Error::NotACode`] for a key that is not a code, before
/// anything is written.
pub async fn enqueue_on(connection: &mut MySqlConnection, job: &NewJob) -> Result<Uuid> {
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
    let Some(key) = job.unique_key.as_deref() else {
        query.execute(&mut *connection).await?;
        return Ok(id);
    };
    let mut transaction = connection.begin().await?;
    query.bind(key).execute(&mut *transaction).await?;
    let found: Uuid = sqlx::query_scalar(UNIQUE_FIND)
        .bind(&job.name)
        .bind(job.tenant.as_deref())
        .bind(key)
        .fetch_one(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(found)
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
    connection: &mut MySqlConnection,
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

async fn enqueue_batch(connection: &mut MySqlConnection, jobs: &[NewJob]) -> Result<Vec<Uuid>> {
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
/// A cancellation that meets a worker claiming the same job can fail with a deadlock, SQLSTATE
/// `40001`, as MySQL may end either side: roll back and try again. It also fails with
/// [`Error::NotACode`] when `by` or `reason` is empty, longer than
/// [`MAX_REASON_CHARS`], or has a line break, before anything is written.
pub async fn cancel(
    transaction: &mut Transaction<'_, MySql>,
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
/// A retry that meets the run that lost the job, still writing to it, can fail with a deadlock,
/// SQLSTATE `40001`, as MySQL may end either side: roll back and try again. It also
/// fails with [`Error::NotACode`] when `by` or `reason` is empty, longer than
/// [`MAX_REASON_CHARS`], or has a line break, before anything is written.
pub async fn retry(
    transaction: &mut Transaction<'_, MySql>,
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

/// Lock the job, and when the act applies to its state, change it and keep the act,
/// all in the caller's transaction.
async fn act(
    transaction: &mut Transaction<'_, MySql>,
    wanted: Wanted,
    id: Uuid,
    by: &str,
    reason: &str,
) -> Result<bool> {
    check_code(by, "by")?;
    check_code(reason, "reason")?;
    let Some(row) = sqlx::query(ACT_LOCK)
        .bind(id)
        .fetch_optional(&mut **transaction)
        .await?
    else {
        return Ok(false);
    };
    let status: String = row.try_get("status")?;
    let (statement, act) = match (wanted, status.as_str()) {
        (Wanted::Cancel, "queued") => (CANCEL, "cancelled"),
        (Wanted::Retry, "failed") => (RETRY_FAILED, "retried"),
        (Wanted::Retry, "needs_review") => (RETRY_FAILED, "released"),
        _ => return Ok(false),
    };
    let name: String = row.try_get("name")?;
    let attempts: i32 = row.try_get("attempts")?;
    let key: Option<String> = row.try_get("unique_key")?;
    let tenant: Option<String> = row.try_get("tenant")?;
    let taken = || {
        sqlx::query(UNIQUE_FIND)
            .bind(&name)
            .bind(&tenant)
            .bind(&key)
    };
    let keyed_retry = matches!(wanted, Wanted::Retry) && key.is_some();
    if keyed_retry && taken().fetch_optional(&mut **transaction).await?.is_some() {
        return Ok(false);
    }

    // The job and its act must survive together even if the caller handles an
    // insert failure and commits unrelated changes. Dropping the point also
    // rolls back an interrupted act.
    let mut point = sqlx::Acquire::begin(&mut **transaction).await?;
    if let Err(error) = sqlx::query(statement).bind(id).execute(&mut *point).await {
        if keyed_retry
            && error
                .as_database_error()
                .is_some_and(sqlx::error::DatabaseError::is_unique_violation)
        {
            point.rollback().await?;
            // MySQL supplies no constraint name here. Only a competing job
            // occupying this key is a normal refusal.
            if taken().fetch_optional(&mut **transaction).await?.is_some() {
                return Ok(false);
            }
        } else {
            let _ = point.rollback().await;
        }
        return Err(error.into());
    }
    let kept = sqlx::query(ACT_KEEP)
        .bind(id)
        .bind(&name)
        .bind(act)
        .bind(attempts)
        .bind(by)
        .bind(reason)
        .execute(&mut *point)
        .await?;
    if sqlx::query(ACT_CHECK)
        .bind(id)
        .bind(kept.last_insert_id())
        .bind(act)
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
    Ok(true)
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
        connection: &mut MySqlConnection,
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

/// A MySQL-backed job queue.
pub struct Queue {
    pool: MySqlPool,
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
    pub fn from_pool(pool: MySqlPool, options: QueueOptions) -> Result<Self> {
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
    async fn open(uri: &str, options: QueueOptions) -> Result<Self> {
        options.check()?;
        let loops = u32::try_from(options.workers).map_err(|_| Error::OutOfRange("workers"))?;
        let pool = MySqlPoolOptions::new()
            .max_connections(loops.checked_add(2).ok_or(Error::Overflow("connections"))?)
            .connect(uri)
            .await?;
        Self::from_pool(pool, options)
    }

    /// Connect to tables that a migration made, and change no schema, for a database
    /// role that may not. A migration runs [`SETUP_STATEMENTS`].
    ///
    /// # Errors
    ///
    /// Fails when the database cannot be reached, a table is missing or out of date,
    /// including a text column not yet moved to `utf8mb4_0900_bin` by
    /// [`UPGRADE_COLLATION`], or a trigger of `axa_job_acts` is missing or not set to
    /// fire always, so a service finds out at boot rather than at its first job. There
    /// is no way to run without the triggers.
    pub async fn connect_existing(uri: &str, options: QueueOptions) -> Result<Self> {
        let queue = Self::open(uri, options).await?;
        queue.check().await?;
        Ok(queue)
    }

    /// Connect and create the tables if needed, which runs DDL at boot. Use
    /// [`Queue::connect_existing`] where a service's role may not.
    ///
    /// # Errors
    ///
    /// Fails when the database cannot be reached, the tables not created, or an index
    /// named `axa_queue_unique` is there already but is not the one [`Queue::check`]
    /// asks for, which setup does not replace.
    pub async fn connect(uri: &str, options: QueueOptions) -> Result<Self> {
        let queue = Self::open(uri, options).await?;
        // Two services booting together run setup one at a time, under a named lock on a
        // detached connection so cancellation closes it and releases the lock at once.
        let mut setup = queue.pool.acquire().await?.detach();
        let locked: Option<i64> = sqlx::query_scalar(SETUP_LOCK).fetch_one(&mut setup).await?;
        if locked != Some(1) {
            return Err(Error::Job(
                "another process held the setup lock for a minute".to_string(),
            ));
        }
        let made = run_setup(&mut setup).await;
        let unlocked = sqlx::query(SETUP_UNLOCK).execute(&mut setup).await;
        made?;
        unlocked?;
        // Setup goes by the index's name, so it leaves alone one of that name on other
        // columns, which would let one key be queued twice.
        match unique_index(&queue.pool).await? {
            UniqueIndex::Holds => Ok(queue),
            UniqueIndex::Missing | UniqueIndex::Wrong => Err(wrong_unique_index()),
        }
    }

    /// Check that the tables exist and are up to date, and that the triggers of
    /// `axa_job_acts` are there and set to fire always.
    ///
    /// # Errors
    ///
    /// Fails when the database cannot be reached, a table is missing or out of date,
    /// or a trigger is missing or turned off. Fails too when the index
    /// `axa_queue_unique` is not a unique index on the whole of `name` and
    /// `unique_slot` and nothing else, as any other lets one [`NewJob::unique`] key be
    /// queued twice, or refuses jobs that are apart. [`SETUP_STATEMENTS`] do not replace
    /// it. To put it right, stop the workers, look for keys already queued twice, and
    /// [`cancel`] the extra jobs before making the index again:
    ///
    /// ```sql
    /// SELECT name, unique_slot, COUNT(*) FROM axa_queue
    ///     WHERE unique_slot IS NOT NULL GROUP BY name, unique_slot HAVING COUNT(*) > 1;
    /// ALTER TABLE axa_queue DROP INDEX axa_queue_unique,
    ///     ADD UNIQUE INDEX axa_queue_unique (name, unique_slot);
    /// ```
    pub async fn check(&self) -> Result<()> {
        sqlx::query(
            "SELECT attempts, max_attempts, priority, timeout_ms, tenant, unique_key, safe_to_repeat, unique_slot
            FROM axa_queue LIMIT 0",
        )
        .execute(&self.pool)
        .await?;
        sqlx::query(
            "SELECT name, due_at, last_job, interval_ms, cron, seen_at, archived_at, ended_at FROM axa_schedule LIMIT 0",
        )
            .execute(&self.pool)
            .await?;
        sqlx::query(
            "SELECT id, job_id, job_name, act, attempts, `by`, reason, `at` FROM axa_job_acts LIMIT 0",
        )
        .execute(&self.pool)
        .await?;
        let present: Vec<(String, String)> = sqlx::query_as(PRESENT_TRIGGERS)
            .fetch_all(&self.pool)
            .await?;
        let mut missing: Vec<&str> = ACTS_TRIGGERS
            .iter()
            .filter(|(name, event)| {
                !present
                    .iter()
                    .any(|(have, on)| have == name && on.eq_ignore_ascii_case(event))
            })
            .map(|(name, _)| *name)
            .collect();
        match unique_index(&self.pool).await? {
            UniqueIndex::Holds => {}
            UniqueIndex::Missing => missing.push("axa_queue_unique"),
            UniqueIndex::Wrong => return Err(wrong_unique_index()),
        }
        // A column left on `utf8mb4_bin` pads with spaces, so two keys would be one.
        let padded: Vec<String> = sqlx::query_scalar(
            "SELECT CONCAT(table_name, '.', column_name) FROM information_schema.columns
            WHERE table_schema = DATABASE()
              AND table_name IN ('axa_queue', 'axa_schedule', 'axa_job_acts')
              AND collation_name IS NOT NULL AND collation_name <> 'utf8mb4_0900_bin'
            ORDER BY table_name, ordinal_position",
        )
        .fetch_all(&self.pool)
        .await?;
        let collation = (!padded.is_empty()).then(|| {
            format!(
                "utf8mb4_0900_bin on {} (UPGRADE_COLLATION)",
                padded.join(", ")
            )
        });
        missing.extend(collation.as_deref());
        if missing.is_empty() {
            Ok(())
        } else {
            Err(Error::Database(sqlx::Error::Configuration(
                format!(
                    "the job queue is missing {}: run SETUP_STATEMENTS",
                    missing.join(", ")
                )
                .into(),
            )))
        }
    }

    /// The pool, for a service's own queries, or a connection for [`enqueue_on`]
    /// outside a transaction.
    #[must_use]
    pub const fn pool(&self) -> &MySqlPool {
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
        self.enqueue_job(&NewJob::new(name, args)).await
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
        self.enqueue_job(&NewJob::new(name, args).max_attempts(max_attempts))
            .await
    }

    /// Add `job` and return its id.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn enqueue_job(&self, job: &NewJob) -> Result<Uuid> {
        enqueue_on(&mut *self.pool.acquire().await?, job).await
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
        let stamp: i64 = sqlx::query_scalar(concat!("SELECT ", epoch_micros!("UTC_TIMESTAMP(6)")))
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
        self.sweep(sqlx::query(PURGE).bind(self.options.retention_days))
            .await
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
        let interval = schedule.times.interval().map(millis);
        let pattern = schedule.times.pattern();
        let (first, ended) = match &schedule.times {
            Times::Every(_) => (schedule.first, false),
            Times::Cron(cron, _) => {
                let now: i64 =
                    sqlx::query_scalar(concat!("SELECT ", epoch_micros!("UTC_TIMESTAMP(6)")))
                        .fetch_one(&self.pool)
                        .await?;
                let next = next_after(cron, at(now)?)?;
                (next, next.is_none())
            }
        };
        let first_micros = first.map(Timestamp::as_microsecond);
        let mut transaction = self.begin().await?;
        sqlx::query(SCHEDULE_CREATE)
            .bind(&schedule.name)
            .bind(first_micros)
            .bind(interval)
            .bind(pattern)
            .bind(ended)
            .execute(&mut *transaction)
            .await?;
        let refreshed = sqlx::query(SCHEDULE_SEEN)
            .bind(pattern)
            .bind(pattern)
            .bind(pattern)
            .bind(first_micros)
            .bind(pattern)
            .bind(interval)
            .bind(ended)
            .bind(interval)
            .bind(pattern)
            .bind(&schedule.name)
            .bind(replace)
            .bind(self.options.stale_minutes)
            .bind(interval)
            .bind(pattern)
            .execute(&mut *transaction)
            .await?;
        if replace || refreshed.rows_affected() != 0 {
            sqlx::query(SCHEDULE_SYNCED)
                .bind(&schedule.name)
                .bind(interval)
                .bind(pattern)
                .fetch_one(&mut *transaction)
                .await?;
        }
        transaction.commit().await?;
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
                let exists: i64 = sqlx::query_scalar(SCHEDULE_EXISTS)
                    .bind(&schedule.name)
                    .fetch_one(&self.pool)
                    .await?;
                if exists != 0 {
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
                let step = micros(*interval);
                sqlx::query(SCHEDULE_ADVANCE)
                    .bind(step)
                    .bind(now)
                    .bind(step)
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
        let stamp: i64 = sqlx::query_scalar(concat!("SELECT ", epoch_micros!("UTC_TIMESTAMP(6)")))
            .fetch_one(&mut *transaction)
            .await?;
        let mut archived: u64 = 0;
        for name in candidates {
            let mut point = sqlx::Acquire::begin(&mut *transaction).await?;
            sqlx::query(SCHEDULE_ARCHIVE)
                .bind(stamp)
                .bind(stamp)
                .bind(&name)
                .execute(&mut *point)
                .await?;
            let saved = sqlx::query(SCHEDULE_ARCHIVE_CHECK)
                .bind(&name)
                .bind(stamp)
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
        // MySQL has no UPDATE ... RETURNING. Take the database time once
        // so we know which value to look for with either row-count setting.
        let expected: i64 =
            sqlx::query_scalar(concat!("SELECT ", epoch_micros!("UTC_TIMESTAMP(6)")))
                .fetch_one(&mut *connection)
                .await?;
        sqlx::query(HEARTBEAT)
            .bind(expected)
            .bind(claim.id)
            .bind(claim.attempts)
            .execute(&mut *connection)
            .await?;
        let last: Option<i64> = sqlx::query_scalar(LAST_BEAT)
            .bind(claim.id)
            .bind(claim.attempts)
            .fetch_optional(&mut *connection)
            .await?;
        Ok(match last {
            Some(stored) if stored == expected => Heartbeat::Renewed,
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

    /// One try at [`Queue::mark_lost`]. The row is locked first, by a statement of its own,
    /// at `READ COMMITTED`, so that `MARK_LOST` reads the acts as they are once a person's
    /// retry has committed. Alone, it would wait on the row and then look for the act in
    /// what it saw before.
    async fn write_lost(&self, claim: &Claimed, text: &str) -> Result<(), sqlx::Error> {
        let begun = self.begin().await;
        let mut transaction = begun.map_err(|error| match error {
            Error::Database(error) => error,
            other => sqlx::Error::Protocol(other.to_string()),
        })?;
        sqlx::query(JOB_LOCK)
            .bind(claim.id)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(MARK_LOST)
            .bind(text)
            .bind(claim.id)
            .bind(claim.id)
            .bind(claim.attempts)
            .execute(&mut *transaction)
            .await?;
        let pending = sqlx::query(REVIEW_PENDING)
            .bind(claim.id)
            .bind(claim.id)
            .bind(claim.attempts)
            .fetch_optional(&mut *transaction)
            .await?
            .is_some();
        // Kept even when the mark was skipped, with whatever the service's own
        // triggers wrote beside it.
        transaction.commit().await?;
        if pending {
            return Err(sqlx::Error::RowNotFound);
        }
        Ok(())
    }

    /// Run a statement that reads a range of rows, at `READ COMMITTED`, returning how many
    /// it changed. At MySQL's default it would lock the gaps between them, and a job
    /// queued meanwhile would wait.
    async fn sweep(&self, statement: Query<'_, MySql, MySqlArguments>) -> Result<u64> {
        let mut transaction = self.begin().await?;
        let changed = statement.execute(&mut *transaction).await?.rows_affected();
        transaction.commit().await?;
        Ok(changed)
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

    /// A transaction on the pool at `READ COMMITTED`, for the queue's own work.
    async fn begin(&self) -> Result<Transaction<'static, MySql>> {
        struct DetachOnDrop(Option<PoolConnection<MySql>>);
        impl Drop for DetachOnDrop {
            fn drop(&mut self) {
                if let Some(conn) = self.0.take() {
                    drop(conn.detach());
                }
            }
        }
        let mut guard = DetachOnDrop(Some(self.pool.acquire().await?));
        let Some(conn) = guard.0.as_deref_mut() else {
            return Err(Error::Job("missing pool connection".to_string()));
        };
        sqlx::query(READ_COMMITTED).execute(&mut *conn).await?;
        let Some(connection) = guard.0.take() else {
            return Err(Error::Job("missing pool connection".to_string()));
        };
        Ok(Transaction::begin(connection, None).await?)
    }

    async fn claim(&self, names: &[String]) -> Result<Option<Claimed>> {
        // Only placeholders are added to the statement, never a value.
        let pick = CLAIM_PICK.replace("{names}", &placeholders(names.len()));
        let mut transaction = self.begin().await?;
        let mut query = sqlx::query_as::<_, (Uuid, i32)>(AssertSqlSafe(pick));
        for name in names {
            query = query.bind(name);
        }
        let Some((id, previous_attempts)) = query.fetch_optional(&mut *transaction).await? else {
            transaction.commit().await?;
            return Ok(None);
        };
        let expected_attempts = previous_attempts
            .checked_add(1)
            .ok_or(Error::Overflow("attempts"))?;
        sqlx::query(CLAIM_MARK)
            .bind(id)
            .execute(&mut *transaction)
            .await?;
        let row = sqlx::query(CLAIMED)
            .bind(id)
            .bind(expected_attempts)
            .fetch_one(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(Some(Claimed {
            id: row.try_get("id")?,
            name: row.try_get("name")?,
            args: row.try_get("args")?,
            attempts: row.try_get("attempts")?,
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
        // Depending on CLIENT_FOUND_ROWS, the same skipped write can
        // report zero or one. Check whether this attempt is still running.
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

/// What the database holds under the name `axa_queue_unique`.
enum UniqueIndex {
    /// The unique index that keeps a key to one job.
    Holds,
    /// No index of that name.
    Missing,
    /// An index of that name that is not unique, or not on just `name` and the whole of
    /// `unique_slot`.
    Wrong,
}

/// Look at the index's parts and not only its name, as one with a part more, such as the
/// job's id, is unique and still lets one key be queued twice. Either order of the two
/// columns keeps a key to one job.
async fn unique_index(pool: &MySqlPool) -> Result<UniqueIndex> {
    let (parts, right): (i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), CAST(COALESCE(SUM(non_unique = 0 AND sub_part IS NULL
                AND column_name IN ('name', 'unique_slot')), 0) AS SIGNED)
            FROM information_schema.statistics
            WHERE table_schema = DATABASE() AND table_name = 'axa_queue'
              AND index_name = 'axa_queue_unique'",
    )
    .fetch_one(pool)
    .await?;
    Ok(match (parts, right) {
        (0, _) => UniqueIndex::Missing,
        (2, 2) => UniqueIndex::Holds,
        _ => UniqueIndex::Wrong,
    })
}

/// The refusal of an index that setup will not replace, as it may need jobs settled first.
fn wrong_unique_index() -> Error {
    Error::Database(sqlx::Error::Configuration(
        "the index axa_queue_unique is not a unique index on (name, unique_slot), so one \
         unique key could be queued twice: the documentation of Queue::check says how to \
         make it again"
            .into(),
    ))
}

/// Run each of [`SETUP_STATEMENTS`] as plain SQL on `connection`.
async fn run_setup(connection: &mut MySqlConnection) -> Result<()> {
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

    /// WRK-9 and MYQ-5: the mark waits for a person's retry, and then leaves it alone,
    /// on a caller's pool at either isolation level. Here the mark is made while the
    /// retry is not yet committed, which a heartbeat that waits for the same row does
    /// not bring about.
    #[tokio::test]
    #[ignore = "needs AXA_TEST_MYSQL_URL"]
    async fn a_mark_lost_made_during_a_retry_leaves_it_alone_at_either_isolation_level() {
        let uri = std::env::var("AXA_TEST_MYSQL_URL").expect("AXA_TEST_MYSQL_URL");
        let admin = sqlx::MySqlPool::connect(&uri).await.unwrap();
        for level in ["REPEATABLE READ", "READ COMMITTED"] {
            sqlx::query("DROP TABLE IF EXISTS axa_job_acts, axa_queue, axa_schedule")
                .execute(&admin)
                .await
                .unwrap();
            drop(Queue::connect(&uri, QueueOptions::default()).await.unwrap());
            let set = format!("SET SESSION TRANSACTION ISOLATION LEVEL {level}");
            let pool = MySqlPoolOptions::new()
                .after_connect(move |connection, _| {
                    let set = set.clone();
                    Box::pin(async move {
                        sqlx::raw_sql(AssertSqlSafe(set))
                            .execute(connection)
                            .await?;
                        Ok(())
                    })
                })
                .connect(&uri)
                .await
                .unwrap();
            let queue = Arc::new(Queue::from_pool(pool, QueueOptions::default()).unwrap());
            let id = queue.enqueue("J", serde_json::Value::Null).await.unwrap();
            sqlx::query("UPDATE axa_queue SET status = 'failed', attempts = 1 WHERE id = ?")
                .bind(id)
                .execute(&admin)
                .await
                .unwrap();
            let mut transaction = queue.pool().begin().await.unwrap();
            assert!(
                retry(&mut transaction, id, "ops:alice", "test_retry")
                    .await
                    .unwrap()
            );
            let claim = Claimed {
                id,
                name: "J".to_string(),
                args: serde_json::Value::Null,
                attempts: 1,
                limit: 1,
                timeout: None,
                tenant: None,
            };
            let marking = tokio::spawn({
                let queue = queue.clone();
                async move { queue.mark_lost(&claim, "gone").await }
            });
            tokio::time::sleep(Duration::from_millis(400)).await;
            assert!(!marking.is_finished(), "{level}: the mark did not wait");
            transaction.commit().await.unwrap();
            marking.await.unwrap();
            let state = queue.job(id).await.unwrap().unwrap().state;
            assert_eq!(state, JobState::Queued, "{level}");
        }
    }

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
        let pool = MySqlPoolOptions::new()
            .connect_lazy("mysql://u@localhost/none")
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

    #[tokio::test]
    async fn a_schedule_added_twice_is_refused_at_boot() {
        let pool = MySqlPoolOptions::new()
            .connect_lazy("mysql://u@localhost/none")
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
        let pool = sqlx::mysql::MySqlPoolOptions::new()
            .connect_lazy("mysql://axa:secret-password@127.0.0.1:1/axa")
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
    async fn a_limit_is_held_between_one_and_the_most_a_semaphore_allows() {
        let pool = sqlx::mysql::MySqlPoolOptions::new()
            .connect_lazy("mysql://axa@127.0.0.1:1/axa")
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
    /// the same against a real row lock and the real clock.
    #[tokio::test(start_paused = true)]
    async fn a_run_that_cannot_report_in_is_given_up_two_heartbeats_before_stale() {
        // Nothing listens here, so every heartbeat fails or times out.
        let pool = MySqlPoolOptions::new()
            .connect_lazy("mysql://u@127.0.0.1:1/none")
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
