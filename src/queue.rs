//! The Postgres job queue, from [`axa_postgres_job_queue`], with [`BackgroundWorker`] jobs.
//!
//! The engine is `axa-postgres-job-queue`: the `axa_queue` table, claims with `FOR UPDATE SKIP
//! LOCKED`, retries, stale recovery, retention, the pool of job loops, delayed jobs,
//! priorities, job status, and recurring schedules. Its crate documentation says how
//! each behaves. This module puts the [`BackgroundWorker`] trait over it, so a job
//! type is registered by its type and queued by [`BackgroundWorker::perform_later`],
//! and its errors are [`crate::Error`].
//!
//! # Running it
//!
//! Nothing runs jobs by itself. A service needs a process calling [`Queue::run`],
//! usually through `start --all` or `start --worker`, and [`warn_if_unserved`] says
//! so at boot when it has none. Several processes may run at once.

use std::{sync::Arc, time::Duration};

use serde::{Serialize, de::DeserializeOwned};
use sqlx::{PgConnection, PgExecutor, PgPool, Postgres, Transaction};
use tokio::sync::watch;
use uuid::Uuid;

pub use axa_postgres_job_queue::{
    Act, ActKind, Counts, JobInfo, JobState, MAX_REASON_CHARS, NewJob, QueueOptions, RetryAfter,
    SETUP_STATEMENTS, Schedule, ScheduleInfo, Timestamp,
};

use crate::{AppContext, Error, Result, worker::BackgroundWorker};

impl From<axa_postgres_job_queue::Error> for Error {
    fn from(error: axa_postgres_job_queue::Error) -> Self {
        match error {
            axa_postgres_job_queue::Error::Database(error) => Self::Sqlx(error),
            axa_postgres_job_queue::Error::Encode(error) => Self::JSON(error),
            axa_postgres_job_queue::Error::Job(text) => Self::Worker(text),
            error @ (axa_postgres_job_queue::Error::NotACode { .. }
            | axa_postgres_job_queue::Error::NotATenant) => Self::BadRequest(error.to_string()),
            other => Self::Worker(other.to_string()),
        }
    }
}

/// Warn when a service queues jobs and nothing here will run them, returning
/// whether it warned.
///
/// Queued jobs then wait forever, and nothing else says so: the request that
/// queued the job has already succeeded.
#[expect(
    clippy::must_use_candidate,
    reason = "callers may invoke solely for the boot warning log"
)]
pub fn warn_if_unserved(ctx: &AppContext, worker_running: bool) -> bool {
    warn_if_unserved_for(ctx, worker_running)
}

/// As [`warn_if_unserved`], for an explicit [`AppContext<D>`] database type `D`.
pub fn warn_if_unserved_for<D>(ctx: &AppContext<D>, worker_running: bool) -> bool {
    let unserved = ctx.queue_provider.is_some() && !worker_running;
    if unserved {
        tracing::warn!(
            "jobs are queued but this process runs no worker: use `start --all`, \
             or run `start --worker` separately"
        );
    }
    unserved
}

/// A job for worker `W` with `args`, with `W`'s name and limit on tries, to delay,
/// prioritise, or queue in a batch.
///
/// ```ignore
/// let later = queue::job::<ReportWorker, _>(&Args { id })?.run_in(Duration::from_mins(5));
/// queue::enqueue_job_on(&mut *transaction, &later).await?;
/// ```
///
/// # Errors
///
/// Fails when the arguments cannot be encoded.
pub fn job<W, A>(args: &A) -> Result<NewJob>
where
    W: BackgroundWorker<A>,
    A: Serialize + DeserializeOwned + Send + Sync + 'static,
{
    job_for::<W, A, crate::context::Db>(args)
}

/// As [`job`], for a worker parameterized over an explicit [`AppContext<D>`] database
/// type `D`.
///
/// # Errors
///
/// Fails when the arguments cannot be encoded.
pub fn job_for<W, A, D>(args: &A) -> Result<NewJob>
where
    W: BackgroundWorker<A, D>,
    A: Serialize + DeserializeOwned + Send + Sync + 'static,
{
    let mut job =
        NewJob::new(W::class_name(), serde_json::to_value(args)?).max_attempts(W::max_attempts());
    if W::safe_to_repeat() {
        job = job.safe_to_repeat();
    }
    Ok(match W::timeout() {
        Some(limit) => job.timeout(limit),
        None => job,
    })
}

/// Add a job for worker `W` on `executor`, usually the caller's transaction, and
/// return its id. The job then commits or rolls back with the transaction.
///
/// ```ignore
/// let mut transaction = pool.begin().await?;
/// sqlx::query("INSERT INTO reports (id) VALUES ($1)")
///     .bind(id)
///     .execute(&mut *transaction)
///     .await?;
/// enqueue_on::<ReportWorker, _, _>(&mut *transaction, &Args { id }).await?;
/// transaction.commit().await?;
/// ```
///
/// # Errors
///
/// Fails when the arguments cannot be encoded, or on a database error.
pub async fn enqueue_on<'e, W, A, E>(executor: E, args: &A) -> Result<String>
where
    W: BackgroundWorker<A>,
    A: Serialize + DeserializeOwned + Send + Sync + 'static,
    E: PgExecutor<'e>,
{
    enqueue_on_for::<W, A, crate::context::Db, E>(executor, args).await
}

/// As [`enqueue_on`], for a worker parameterized over an explicit [`AppContext<D>`]
/// database type `D`.
///
/// # Errors
///
/// Fails when the arguments cannot be encoded, or on a database error.
pub async fn enqueue_on_for<'e, W, A, D, E>(executor: E, args: &A) -> Result<String>
where
    W: BackgroundWorker<A, D>,
    A: Serialize + DeserializeOwned + Send + Sync + 'static,
    E: PgExecutor<'e>,
{
    enqueue_job_on(executor, &job_for::<W, A, D>(args)?).await
}

/// Add `job` on `executor`, usually the caller's transaction, and return its id.
/// Build `job` with [`job`] to delay it or give it a priority.
///
/// # Errors
///
/// Fails on a database error.
pub async fn enqueue_job_on<'e, E: PgExecutor<'e>>(executor: E, job: &NewJob) -> Result<String> {
    Ok(axa_postgres_job_queue::enqueue_on(executor, job)
        .await?
        .to_string())
}

/// Add every job in `jobs` on `connection`, returning their ids in order.
/// Pass a sqlx transaction for an atomic batch. The queue uses a savepoint so
/// an insert failure leaves the caller's other writes intact.
///
/// # Errors
///
/// Fails on invalid job data or a database error. A bare connection can retain
/// earlier inserts on a database error.
pub async fn enqueue_all_on(connection: &mut PgConnection, jobs: &[NewJob]) -> Result<Vec<String>> {
    let ids = axa_postgres_job_queue::enqueue_all_on(connection, jobs).await?;
    Ok(ids.iter().map(Uuid::to_string).collect())
}

/// An id that is not one matches no job, and `by` and `reason` are still checked.
fn job_id(id: &str) -> Uuid {
    Uuid::parse_str(id).unwrap_or_else(|_| Uuid::nil())
}

/// Cancel the job `id` if it is still queued, as an act of `by`, for `reason`, kept in
/// the caller's transaction with the service's own audit row. Answers whether it was
/// cancelled. A job in any other state, or no such job, writes no act. See
/// [`axa_postgres_job_queue::cancel`].
///
/// # Errors
///
/// Fails on a database error. An inconsistent job or audit write rolls
/// back the act and returns [`Error::Worker`]. Returns [`Error::BadRequest`]
/// when `by` or `reason` is empty, longer than [`MAX_REASON_CHARS`], or has
/// a line break.
pub async fn cancel(
    transaction: &mut Transaction<'_, Postgres>,
    id: &str,
    by: &str,
    reason: &str,
) -> Result<bool> {
    Ok(axa_postgres_job_queue::cancel(transaction, job_id(id), by, reason).await?)
}

/// Queue the job `id` again for one more try, if it failed or waits for review, as an
/// act of `by`, for `reason`, kept in the caller's transaction with the service's own
/// audit row. Answers whether it was queued again. A job in any other state, or no
/// such job, writes no act. See [`axa_postgres_job_queue::retry`].
///
/// # Errors
///
/// Fails on a database error. An inconsistent job or audit write rolls
/// back the act and returns [`Error::Worker`]. Returns [`Error::BadRequest`]
/// when `by` or `reason` is empty, longer than [`MAX_REASON_CHARS`], or has
/// a line break.
pub async fn retry(
    transaction: &mut Transaction<'_, Postgres>,
    id: &str,
    by: &str,
    reason: &str,
) -> Result<bool> {
    Ok(axa_postgres_job_queue::retry(transaction, job_id(id), by, reason).await?)
}

/// A Postgres-backed job queue whose jobs are [`BackgroundWorker`]s.
#[derive(Debug)]
pub struct Queue {
    /// Shared only once [`Queue::run`] starts, which takes the queue whole, so
    /// registering through `&mut self` always has it alone.
    engine: Arc<axa_postgres_job_queue::Queue>,
}

impl Queue {
    fn wrap(engine: axa_postgres_job_queue::Queue) -> Self {
        Self {
            engine: Arc::new(engine),
        }
    }

    /// Change the engine, which only an unshared one allows. It is shared only once
    /// [`Queue::run`] starts, and that takes the queue whole, so `&mut self` always has
    /// it alone. Were it not, the change is not made, and `None` says so.
    fn with_engine<R>(
        &mut self,
        change: impl FnOnce(&mut axa_postgres_job_queue::Queue) -> R,
    ) -> Option<R> {
        let engine = Arc::get_mut(&mut self.engine);
        if engine.is_none() {
            tracing::error!("a queue that is running cannot take another registration");
        }
        engine.map(change)
    }

    /// [`Queue::with_engine`] for a change that can fail, which a queue that is running
    /// refuses as it would a schedule of a name already taken.
    fn try_with_engine(
        &mut self,
        change: impl FnOnce(&mut axa_postgres_job_queue::Queue) -> axa_postgres_job_queue::Result<()>,
    ) -> Result<()> {
        self.with_engine(change).unwrap_or_else(|| {
            Err(axa_postgres_job_queue::Error::Schedule(
                "a queue that is running cannot take another registration".to_string(),
            ))
        })?;
        Ok(())
    }

    /// Connect to tables that a migration made, and change no schema, for a database
    /// role that may not. A migration runs [`SETUP_STATEMENTS`].
    ///
    /// # Errors
    ///
    /// Fails when the database cannot be reached, or a table is missing or out of
    /// date, so a service finds out at boot rather than at its first job.
    pub async fn connect_existing(uri: &str, options: QueueOptions) -> Result<Self> {
        Ok(Self::wrap(
            axa_postgres_job_queue::Queue::connect_existing(uri, options).await?,
        ))
    }

    /// Connect and create the tables if needed, which runs DDL at boot. Use
    /// [`Queue::connect_existing`] where a service's role may not.
    ///
    /// # Errors
    ///
    /// Fails when the database cannot be reached or the tables not created.
    pub async fn connect(uri: &str, options: QueueOptions) -> Result<Self> {
        Ok(Self::wrap(
            axa_postgres_job_queue::Queue::connect(uri, options).await?,
        ))
    }

    /// The engine, for what this module does not wrap.
    #[must_use]
    pub fn engine(&self) -> &axa_postgres_job_queue::Queue {
        &self.engine
    }

    /// The pool, for a service's own queries.
    #[must_use]
    pub fn pool(&self) -> &PgPool {
        self.engine.pool()
    }

    /// Register a worker to handle its jobs. A job queued for a tenant goes to the
    /// worker's [`BackgroundWorker::perform_for`], which refuses it unless the worker
    /// takes a tenant.
    pub fn register<A, W>(&mut self, worker: W)
    where
        A: Serialize + DeserializeOwned + Send + Sync + 'static,
        W: BackgroundWorker<A> + 'static,
    {
        self.register_for::<A, crate::context::Db, W>(worker);
    }

    /// As [`Queue::register`], for a worker parameterized over an explicit
    /// [`AppContext<D>`] database type `D`.
    pub fn register_for<A, D, W>(&mut self, worker: W)
    where
        A: Serialize + DeserializeOwned + Send + Sync + 'static,
        W: BackgroundWorker<A, D> + 'static,
    {
        let worker = Arc::new(worker);
        self.with_engine(|engine| {
            engine.handle_with_tenant(W::class_name(), move |tenant, args| {
                let worker = worker.clone();
                async move { dispatch_worker::<A, D, W>(&*worker, tenant, args).await }
            });
        });
    }

    /// Run at most `jobs` of worker `W`'s jobs at once in this process, and at least
    /// one. The limit is per process, not across replicas.
    pub fn limit<A, W>(&mut self, jobs: usize)
    where
        A: Serialize + DeserializeOwned + Send + Sync + 'static,
        W: BackgroundWorker<A>,
    {
        self.limit_for::<A, crate::context::Db, W>(jobs);
    }

    /// As [`Queue::limit`], for a worker parameterized over an explicit
    /// [`AppContext<D>`] database type `D`.
    pub fn limit_for<A, D, W>(&mut self, jobs: usize)
    where
        A: Serialize + DeserializeOwned + Send + Sync + 'static,
        W: BackgroundWorker<A, D>,
    {
        self.with_engine(|engine| {
            engine.limit(W::class_name(), jobs);
        });
    }

    /// Queue a job of worker `W` with `args` every `interval`, under the schedule
    /// name `name`. See [`Schedule`] for the first time and what happens to missed
    /// and overlapping times.
    ///
    /// # Errors
    ///
    /// Fails when the arguments cannot be encoded, and, with the cause in the message, when the name is empty, over 200
    /// characters, or used twice, or the interval is under a second: mistakes in code,
    /// found at boot.
    pub fn every<A, W>(&mut self, name: &str, interval: Duration, args: &A) -> Result<()>
    where
        A: Serialize + DeserializeOwned + Send + Sync + 'static,
        W: BackgroundWorker<A>,
    {
        self.every_for::<A, crate::context::Db, W>(name, interval, args)
    }

    /// As [`Queue::every`], for a worker parameterized over an explicit
    /// [`AppContext<D>`] database type `D`.
    ///
    /// # Errors
    ///
    /// As [`Queue::every`].
    pub fn every_for<A, D, W>(&mut self, name: &str, interval: Duration, args: &A) -> Result<()>
    where
        A: Serialize + DeserializeOwned + Send + Sync + 'static,
        W: BackgroundWorker<A, D>,
    {
        let job = job_for::<W, A, D>(args)?;
        let schedule = Schedule::every(name, interval, job)?;
        self.try_with_engine(|engine| engine.schedule(schedule))
    }

    /// Queue a job of worker `W` with `args` at each time the cron `pattern` names, in
    /// UTC, under the schedule name `name`, such as `"0 2 * * *"` for 02:00 each day.
    /// See [`Schedule::cron`].
    ///
    /// # Errors
    ///
    /// Fails when the arguments cannot be encoded.
    ///
    /// Fails, with the cause in the message, when the name is empty, over 200
    /// characters, or used twice, or the pattern does not parse or can never
    /// match: mistakes in code, found at boot. One whose last time is over has ended, and
    /// logs a warning.
    pub fn cron<A, W>(&mut self, name: &str, pattern: &str, args: &A) -> Result<()>
    where
        A: Serialize + DeserializeOwned + Send + Sync + 'static,
        W: BackgroundWorker<A>,
    {
        self.cron_for::<A, crate::context::Db, W>(name, pattern, args)
    }

    /// As [`Queue::cron`], for a worker parameterized over an explicit
    /// [`AppContext<D>`] database type `D`.
    ///
    /// # Errors
    ///
    /// As [`Queue::cron`].
    pub fn cron_for<A, D, W>(&mut self, name: &str, pattern: &str, args: &A) -> Result<()>
    where
        A: Serialize + DeserializeOwned + Send + Sync + 'static,
        W: BackgroundWorker<A, D>,
    {
        let job = job_for::<W, A, D>(args)?;
        let schedule = Schedule::cron(name, pattern, job)?;
        self.try_with_engine(|engine| engine.schedule(schedule))
    }

    /// Add a schedule built with [`Schedule::every`] or [`Schedule::cron`], as for a
    /// first time.
    ///
    /// # Errors
    ///
    /// Fails when a schedule of that name was added already.
    pub fn schedule(&mut self, schedule: Schedule) -> Result<()> {
        self.try_with_engine(|engine| engine.schedule(schedule))
    }

    /// Add a job and return its id.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn enqueue(&self, name: &str, args: serde_json::Value) -> Result<String> {
        Ok(self.engine.enqueue(name, args).await?.to_string())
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
    ) -> Result<String> {
        Ok(self
            .engine
            .enqueue_limited(name, args, max_attempts)
            .await?
            .to_string())
    }

    /// Add `job` and return its id.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn enqueue_job(&self, job: &NewJob) -> Result<String> {
        Ok(self.engine.enqueue_job(job).await?.to_string())
    }

    /// Add every job in `jobs` in one transaction, so all are queued or none.
    ///
    /// # Errors
    ///
    /// Fails on a database error, and then none was queued.
    pub async fn enqueue_all(&self, jobs: &[NewJob]) -> Result<Vec<String>> {
        let ids = self.engine.enqueue_all(jobs).await?;
        Ok(ids.iter().map(Uuid::to_string).collect())
    }

    /// What the queue knows of the job `id`, or `None` when there is no such job,
    /// including when `id` is not one.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn job(&self, id: &str) -> Result<Option<JobInfo>> {
        let Ok(id) = Uuid::parse_str(id) else {
            return Ok(None);
        };
        Ok(self.engine.job(id).await?)
    }

    /// Every act a person did to the job `id`, oldest first, kept after retention
    /// deletes the job's row. None when `id` is not one.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn acts(&self, id: &str) -> Result<Vec<Act>> {
        let Ok(id) = Uuid::parse_str(id) else {
            return Ok(Vec::new());
        };
        Ok(self.engine.acts(id).await?)
    }

    /// How many jobs are in each state, for metrics.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn counts(&self) -> Result<Counts> {
        Ok(self.engine.counts().await?)
    }

    /// A queue on a pool nothing listens to, for testing what depends on it.
    #[cfg(test)]
    pub(crate) fn unreachable() -> Self {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(50))
            .connect_lazy("postgres://axa:axa@127.0.0.1:1/axa")
            .unwrap();
        Self::wrap(axa_postgres_job_queue::Queue::from_pool(pool, QueueOptions::default()).unwrap())
    }

    /// Check the database connection.
    ///
    /// # Errors
    ///
    /// Fails when the database does not answer.
    pub async fn ping(&self) -> Result<()> {
        Ok(self.engine.ping().await?)
    }

    /// Recover jobs abandoned by a worker that died, returning how many were queued
    /// again. A job queued as [`NewJob::safe_to_repeat`] is queued again if it has
    /// attempts left, and fails otherwise. Any other is marked `needs_review`.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn requeue_stale(&self) -> Result<u64> {
        Ok(self.engine.requeue_stale().await?)
    }

    /// Delete finished and cancelled rows older than the retention period,
    /// returning how many went.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn purge_finished(&self) -> Result<u64> {
        Ok(self.engine.purge_finished().await?)
    }

    /// Queue a job for each schedule that is due, returning how many were queued.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn tick_schedules(&self) -> Result<usize> {
        Ok(self.engine.tick_schedules().await?)
    }

    /// Every schedule the table holds, archived or not, with its last job's state.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn schedules(&self) -> Result<Vec<ScheduleInfo>> {
        Ok(self.engine.schedules().await?)
    }

    /// Archive the schedules no live process has in code, returning how many.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn archive_schedules(&self) -> Result<u64> {
        Ok(self.engine.archive_schedules().await?)
    }

    /// Claim and run one job, returning whether there was one. A job's own
    /// failure is recorded on its row, not returned.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn run_one(&self) -> Result<bool> {
        Ok(self.engine.run_one().await?)
    }

    /// Run job loops, housekeeping, and schedules until `shutdown` changes to
    /// `true`, or until every sender is dropped (WRK-46). Jobs in progress finish first. `start` bounds that wait by the
    /// shutdown time limit, and stops the jobs still running at it.
    ///
    /// # Panics
    ///
    /// A queue loop panic propagates after cancelling its siblings.
    pub async fn run(self: Arc<Self>, shutdown: watch::Receiver<bool>) {
        self.engine.clone().run(shutdown).await;
    }
}

/// Decode `args` and invoke `worker.perform_for`, boxing `RetryAfter` directly so the
/// underlying queue engine recognizes it for backoff scheduling.
async fn dispatch_worker<A, D, W>(
    worker: &W,
    tenant: Option<String>,
    args: serde_json::Value,
) -> std::result::Result<(), Box<dyn std::error::Error + Send + Sync>>
where
    A: Serialize + DeserializeOwned + Send + Sync + 'static,
    W: BackgroundWorker<A, D> + 'static,
{
    let args: A = serde_json::from_value(args).map_err(Error::from)?;
    worker.perform_for(tenant, args).await.map_err(|error| {
        let boxed: Box<dyn std::error::Error + Send + Sync> = match error {
            Error::RetryAfter(retry) => Box::new(retry),
            other => Box::new(other),
        };
        boxed
    })
}

/// Unit tests that need no live Postgres; the Postgres integration suite lives in `tests/queue.rs`.
#[cfg(all(
    test,
    not(any(
        axa_db = "postgres_seaorm",
        axa_db = "mysql_seaorm",
        axa_db = "sqlite_seaorm",
        axa_db = "postgres_toasty",
        axa_db = "mysql_toasty"
    ))
))]
mod tests {
    use super::*;
    use crate::{
        AppContext, Environment,
        config::{Config, Defaults},
    };
    use async_trait::async_trait;
    use serde::Deserialize;

    #[derive(Serialize, Deserialize)]
    struct Args {
        fail: bool,
    }

    struct PlainWorker;

    #[async_trait]
    impl BackgroundWorker<Args> for PlainWorker {
        fn build(_ctx: &AppContext) -> Self {
            Self
        }

        async fn perform(&self, _args: Args) -> Result<()> {
            Ok(())
        }
    }

    struct TimedWorker;

    #[async_trait]
    impl BackgroundWorker<()> for TimedWorker {
        fn build(_ctx: &AppContext) -> Self {
            Self
        }

        fn max_attempts() -> Option<i32> {
            Some(3)
        }

        fn timeout() -> Option<Duration> {
            Some(Duration::from_secs(5))
        }

        async fn perform(&self, (): ()) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn each_retry_waits_twice_as_long_up_to_a_limit() {
        let base = Duration::from_secs(30);
        let backoff = axa_postgres_job_queue::backoff;
        assert_eq!(backoff(base, 1), Some(base));
        assert_eq!(backoff(base, 2), Some(base * 2));
        assert_eq!(backoff(base, 3), Some(base * 4));
        assert_eq!(backoff(base, 1_000), Some(Duration::from_hours(1)));
        assert_eq!(backoff(base, 0), None);
    }

    #[test]
    fn a_service_without_a_queue_gets_no_worker_warning() {
        let defaults = Defaults {
            database: "",
            ..Defaults::default()
        };
        let config = Config::from_lookup(&Environment::Test, &defaults, |_| None).unwrap();
        let ctx = AppContext::with_test_db(Environment::Test, config);
        assert!(!warn_if_unserved(&ctx, false));
    }

    #[tokio::test]
    async fn a_service_with_a_queue_warns_only_when_no_worker_is_running() {
        struct CustomDb;
        let defaults = Defaults {
            database: "",
            ..Defaults::default()
        };
        let config = Config::from_lookup(&Environment::Test, &defaults, |_| None).unwrap();
        let mut ctx = AppContext::with_test_db(Environment::Test, config);
        ctx.queue_provider = Some(Arc::new(Queue::unreachable()));
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .with_writer(std::io::sink)
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            assert!(warn_if_unserved(&ctx, false));
            assert!(!warn_if_unserved(&ctx, true));
        });

        let custom_defaults = Defaults {
            database: "",
            ..Defaults::default()
        };
        let config = Config::from_lookup(&Environment::Test, &custom_defaults, |_| None).unwrap();
        let mut custom_ctx = AppContext::new(Environment::Test, CustomDb, config);
        assert!(!warn_if_unserved_for(&custom_ctx, false));
        custom_ctx.queue_provider = Some(Arc::new(Queue::unreachable()));
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .with_writer(std::io::sink)
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            assert!(warn_if_unserved_for(&custom_ctx, false));
            assert!(!warn_if_unserved_for(&custom_ctx, true));
        });
    }

    #[tokio::test]
    async fn dispatch_worker_handles_success_errors_retry_after_and_bad_json() {
        struct ErrorWorker;

        #[async_trait]
        impl BackgroundWorker<Args> for ErrorWorker {
            fn build(_ctx: &AppContext) -> Self {
                Self
            }

            async fn perform(&self, args: Args) -> Result<()> {
                if args.fail {
                    Err(Error::RetryAfter(
                        RetryAfter::new(Duration::from_secs(5), "rate limited").unwrap(),
                    ))
                } else {
                    Err(Error::Worker("ordinary failure".to_string()))
                }
            }
        }

        let defaults = Defaults {
            database: "",
            ..Defaults::default()
        };
        let config = Config::from_lookup(&Environment::Test, &defaults, |_| None).unwrap();
        let ctx = AppContext::with_test_db(Environment::Test, config);
        let plain = PlainWorker::build(&ctx);
        let timed = TimedWorker::build(&ctx);
        let err_worker = ErrorWorker::build(&ctx);

        dispatch_worker(&plain, None, serde_json::json!({ "fail": false }))
            .await
            .unwrap();
        dispatch_worker(&timed, None, serde_json::json!(null))
            .await
            .unwrap();

        let bad_json = dispatch_worker(&plain, None, serde_json::json!("wrong"))
            .await
            .unwrap_err();
        assert!(bad_json.downcast_ref::<Error>().is_some());

        let retry = dispatch_worker(&err_worker, None, serde_json::json!({ "fail": true }))
            .await
            .unwrap_err();
        assert!(retry.downcast_ref::<RetryAfter>().is_some());

        let ordinary = dispatch_worker(&err_worker, None, serde_json::json!({ "fail": false }))
            .await
            .unwrap_err();
        assert!(ordinary.downcast_ref::<Error>().is_some());
    }

    #[test]
    fn each_engine_error_becomes_the_axa_error_that_answers_for_it() {
        use axa_postgres_job_queue::Error as Engine;
        assert!(matches!(
            Error::from(Engine::Database(sqlx::Error::RowNotFound)),
            Error::Sqlx(sqlx::Error::RowNotFound)
        ));
        let encode = serde_json::from_str::<u8>("x").unwrap_err();
        assert!(matches!(
            Error::from(Engine::Encode(encode)),
            Error::JSON(_)
        ));
        assert!(matches!(
            Error::from(Engine::Job("it broke".into())),
            Error::Worker(text) if text == "it broke"
        ));
        for refused in [Engine::NotACode { what: "by" }, Engine::NotATenant] {
            let text = refused.to_string();
            assert!(
                matches!(Error::from(refused), Error::BadRequest(said) if said == text),
                "{text}"
            );
        }
        assert!(matches!(
            Error::from(Engine::Schedule("bad schedule".into())),
            Error::Worker(text) if text.contains("bad schedule")
        ));
    }

    #[test]
    fn job_and_job_id_preserve_worker_options_and_parse_ids() {
        let plain = job::<PlainWorker, _>(&Args { fail: false }).unwrap();
        assert_eq!(plain.name(), "PlainWorker");
        // WRK-45: a lost job waits for a person unless its worker says otherwise.
        assert!(format!("{plain:?}").contains("safe_to_repeat: false"));

        let timed = job::<TimedWorker, _>(&()).unwrap();
        assert_eq!(timed.name(), "TimedWorker");
        assert!(format!("{timed:?}").contains("TimedWorker"));

        let id = Uuid::new_v4();
        assert_eq!(job_id(&id.to_string()), id);
        assert_eq!(job_id("not-a-uuid"), Uuid::nil());
    }

    #[tokio::test]
    async fn registration_schedules_and_shared_engine_guards_work_without_postgres() {
        let mut queue = Queue::unreachable();
        queue.register(PlainWorker);
        queue.limit::<Args, PlainWorker>(2);
        assert!(
            queue
                .every::<Args, PlainWorker>("too-fast", Duration::ZERO, &Args { fail: false })
                .is_err()
        );
        assert!(
            queue
                .cron::<Args, PlainWorker>("bad-cron", "not a cron", &Args { fail: false })
                .is_err()
        );
        queue
            .every::<Args, PlainWorker>(
                "plain-hourly",
                Duration::from_hours(1),
                &Args { fail: false },
            )
            .unwrap();
        queue
            .cron::<Args, PlainWorker>("plain-nightly", "0 2 * * *", &Args { fail: false })
            .unwrap();
        queue
            .schedule(
                Schedule::every(
                    "plain-daily",
                    Duration::from_hours(24),
                    NewJob::new("PlainWorker", serde_json::json!({ "fail": false })),
                )
                .unwrap(),
            )
            .unwrap();
        assert!(queue.engine().handled().contains("PlainWorker"));
        assert_ne!(format!("{queue:?}"), "");

        // Holding a second Arc reference to the engine prevents further mutation.
        let _shared = Arc::clone(&queue.engine);
        queue.limit::<Args, PlainWorker>(4);
        let duplicate = queue.every::<Args, PlainWorker>(
            "late",
            Duration::from_hours(1),
            &Args { fail: false },
        );
        assert!(duplicate.is_err());
    }

    #[tokio::test]
    async fn closed_queue_wrappers_forward_to_engine_and_surface_errors() {
        assert!(
            Queue::connect("not-a-uri", QueueOptions::default())
                .await
                .is_err()
        );
        assert!(
            Queue::connect_existing("not-a-uri", QueueOptions::default())
                .await
                .is_err()
        );

        let mut queue = Queue::unreachable();
        assert_eq!(queue.tick_schedules().await.unwrap(), 0);
        queue.register(PlainWorker);
        queue
            .every::<Args, PlainWorker>(
                "closed-hourly",
                Duration::from_hours(1),
                &Args { fail: false },
            )
            .unwrap();
        queue.pool().close().await;

        assert!(queue.job("not-a-uuid").await.unwrap().is_none());
        assert!(queue.acts("not-a-uuid").await.unwrap().is_empty());

        let valid_id = Uuid::new_v4().to_string();
        assert!(queue.job(&valid_id).await.is_err());
        assert!(queue.acts(&valid_id).await.is_err());

        let item = NewJob::new("PlainWorker", serde_json::json!({ "fail": false }));
        assert!(
            enqueue_on::<PlainWorker, _, _>(queue.pool(), &Args { fail: false })
                .await
                .is_err()
        );
        assert!(enqueue_job_on(queue.pool(), &item).await.is_err());
        assert!(
            queue
                .enqueue("PlainWorker", serde_json::json!({}))
                .await
                .is_err()
        );
        assert!(
            queue
                .enqueue_limited("PlainWorker", serde_json::json!({}), Some(2_i32))
                .await
                .is_err()
        );
        assert!(queue.enqueue_job(&item).await.is_err());
        assert!(queue.enqueue_all(&[item]).await.is_err());
        assert!(queue.counts().await.is_err());
        assert!(queue.ping().await.is_err());
        assert!(queue.requeue_stale().await.is_err());
        assert!(queue.purge_finished().await.is_err());
        assert!(queue.tick_schedules().await.is_err());
        assert!(queue.schedules().await.is_err());
        assert!(queue.archive_schedules().await.is_err());
        assert!(queue.run_one().await.is_err());

        // `run` exits immediately when `shutdown` is already `true`.
        let (_tx, rx) = watch::channel(true);
        Arc::new(queue).run(rx).await;
    }
}
