//! Background jobs.
//!
//! # The database type
//!
//! [`BackgroundWorker<A, D>`](BackgroundWorker) defaults `D` to [`crate::context::Db`]
//! and accepts any explicit [`AppContext<D>`] pool type `D`. When using `axa::queue`
//! with an explicit `D`, register workers via `Queue::register_for`, limit and schedule
//! them via `Queue::limit_for`, `Queue::every_for`, and `Queue::cron_for`, and build jobs via
//! `queue::job_for` / `queue::enqueue_on_for`.

use std::time::Duration;

use async_trait::async_trait;
use serde::{Serialize, de::DeserializeOwned};
use uuid::Uuid;

use crate::{AppContext, Error, Result};

/// How [`BackgroundWorker::perform_later`] runs a job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerMode {
    /// Enqueue on the Postgres queue for a worker process.
    BackgroundQueue,
    /// Run inside the request. Used by tests.
    ForegroundBlocking,
    /// Spawn on the current runtime.
    BackgroundAsync,
}

/// A job type. `A` is its serializable argument and `D` is the [`AppContext<D>`] pool type.
#[async_trait]
pub trait BackgroundWorker<A, D = crate::context::Db>: Send + Sync
where
    A: Serialize + DeserializeOwned + Send + Sync + 'static,
{
    /// Build the worker.
    fn build(ctx: &AppContext<D>) -> Self;

    /// Name recorded on queued jobs.
    #[must_use]
    fn class_name() -> String
    where
        Self: Sized,
    {
        let name = std::any::type_name::<Self>();
        name.rsplit("::").next().unwrap_or(name).to_string()
    }

    /// Run or enqueue a job, per [`WorkerMode`], and return its id.
    ///
    /// # Errors
    ///
    /// Fails when queueing fails, no queue is configured, or a foreground
    /// job fails.
    async fn perform_later(ctx: &AppContext<D>, args: A) -> Result<String>
    where
        Self: Sized + 'static,
        D: Sync,
    {
        Self::perform_in(ctx, args, Duration::ZERO).await
    }

    /// Run or enqueue a job no sooner than `delay` from now, per [`WorkerMode`], and
    /// return its id. On the queue the delay is kept on the job's row.
    /// `BackgroundAsync` sleeps for it in this process, so a restart loses that job,
    /// and `ForegroundBlocking` runs the job straight away, as tests want.
    ///
    /// # Errors
    ///
    /// Fails when queueing fails, no queue is configured, or a foreground
    /// job fails.
    async fn perform_in(ctx: &AppContext<D>, args: A, delay: Duration) -> Result<String>
    where
        Self: Sized + 'static,
        D: Sync,
    {
        dispatch::<Self, A, D>(ctx, args, delay, None).await
    }

    /// Run or enqueue a job for `tenant`, per [`WorkerMode`], and return its id. The
    /// job runs in [`BackgroundWorker::perform_for`], which this worker must
    /// implement to take a tenant: a job runs outside any request, so its tenant is
    /// lost unless the job carries it. Take `tenant` from the auth crate's `Tenant`,
    /// as `tenant.as_str()`, never from what a caller sent.
    ///
    /// # Errors
    ///
    /// Fails for a tenant that is not a tenant id, when queueing fails, no queue is
    /// configured, or a foreground job fails.
    async fn perform_later_for(ctx: &AppContext<D>, tenant: &str, args: A) -> Result<String>
    where
        Self: Sized + 'static,
        D: Sync,
    {
        if !is_tenant_id(tenant) {
            return Err(Error::BadRequest(
                "a job's tenant must be a tenant id".to_string(),
            ));
        }
        dispatch::<Self, A, D>(ctx, args, Duration::ZERO, Some(tenant.to_string())).await
    }

    /// Tries a job of this worker gets with the queue, including the first.
    /// `None` uses `QueueOptions::max_attempts`. Set it only for work that is
    /// safe to repeat.
    #[must_use]
    fn max_attempts() -> Option<i32>
    where
        Self: Sized,
    {
        None
    }

    /// How long a run of this worker's job may take before it is stopped and
    /// counted as failed. In `BackgroundAsync` the limit starts after the delay.
    /// A zero limit allows only work ready on its first poll. Like any Tokio
    /// timeout it cannot interrupt blocking code. `None` sets no limit.
    #[must_use]
    fn timeout() -> Option<Duration>
    where
        Self: Sized,
    {
        None
    }

    /// Whether a job of this worker may be done again after a run of it was lost with
    /// its process, with part or all of the work done, or while the lost run still goes
    /// on. `false`, the default, makes a lost job wait for a person, in `needs_review`.
    /// When `true`, it is queued again if it has attempts left, which
    /// [`BackgroundWorker::max_attempts`] or `QueueOptions::max_attempts` gives, and
    /// fails otherwise.
    #[must_use]
    fn safe_to_repeat() -> bool
    where
        Self: Sized,
    {
        false
    }

    /// The job's work.
    async fn perform(&self, args: A) -> Result<()>;

    /// The job's work for `tenant`, the tenant it was queued for, or `None`. A worker
    /// whose jobs run for a tenant implements this, and opens its own tenant
    /// transaction with it. By default a job with no tenant goes to
    /// [`BackgroundWorker::perform`], and a job with one is refused, as `perform`
    /// would run it with no tenant.
    ///
    /// # Errors
    ///
    /// By default, for a job with a tenant, and otherwise as `perform`.
    async fn perform_for(&self, tenant: Option<String>, args: A) -> Result<()> {
        match tenant {
            None => self.perform(args).await,
            Some(_) => Err(Error::Worker(
                "the job has a tenant, and its worker takes none: implement perform_for"
                    .to_string(),
            )),
        }
    }
}

/// Run or enqueue a job of `W` per the context's [`WorkerMode`], no sooner than `delay`
/// from now, for `tenant` when there is one, and return its id. A job with no tenant runs
/// in [`BackgroundWorker::perform`] and one with a tenant in
/// [`BackgroundWorker::perform_for`].
async fn dispatch<W, A, D>(
    ctx: &AppContext<D>,
    args: A,
    delay: Duration,
    tenant: Option<String>,
) -> Result<String>
where
    W: BackgroundWorker<A, D> + 'static,
    A: Serialize + DeserializeOwned + Send + Sync + 'static,
    D: Sync,
{
    match ctx.config.workers {
        WorkerMode::BackgroundQueue => {
            #[cfg(feature = "queue")]
            {
                let job = crate::queue::job_for::<W, A, D>(&args)?.run_in(delay);
                let job = match tenant {
                    Some(tenant) => job.tenant(tenant),
                    None => job,
                };
                enqueue(ctx, &job).await
            }
            #[cfg(not(feature = "queue"))]
            {
                let _ = (args, delay, tenant);
                no_queue()
            }
        }
        WorkerMode::ForegroundBlocking => {
            run::<W, A, D>(&W::build(ctx), tenant, args).await?;
            Ok(Uuid::new_v4().to_string())
        }
        WorkerMode::BackgroundAsync => {
            let worker = W::build(ctx);
            let id = Uuid::new_v4();
            let job = tokio::spawn(async move {
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                let work = run::<W, A, D>(&worker, tenant, args);
                match W::timeout() {
                    None => work.await,
                    Some(limit) => tokio::time::timeout(limit, work).await.unwrap_or_else(|_| {
                        Err(Error::Worker(format!(
                            "timed out after {}s",
                            limit.as_secs_f64()
                        )))
                    }),
                }
            });
            tokio::spawn(async move {
                match job.await {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => tracing::error!(%id, %error, "background job failed"),
                    // JoinError's display can include the panic payload.
                    Err(error) if error.is_panic() => {
                        tracing::error!(%id, "background job panicked");
                    }
                    Err(_) => tracing::error!(%id, "background job cancelled"),
                }
            });
            Ok(id.to_string())
        }
    }
}

/// Run one job in this process: in `perform` when it has no tenant, and in
/// `perform_for` when it has one.
async fn run<W, A, D>(worker: &W, tenant: Option<String>, args: A) -> Result<()>
where
    W: BackgroundWorker<A, D>,
    A: Serialize + DeserializeOwned + Send + Sync + 'static,
{
    match tenant {
        Some(tenant) => worker.perform_for(Some(tenant), args).await,
        None => worker.perform(args).await,
    }
}

/// Whether `id` is a tenant id, as the auth crates' `Tenant` and the job queue hold
/// it: 1 to 63 lower-case letters, digits, and hyphens, not starting or ending with a
/// hyphen.
fn is_tenant_id(id: &str) -> bool {
    (1..=63).contains(&id.len())
        && !id.starts_with('-')
        && !id.ends_with('-')
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// Add a job to the context's queue.
#[cfg(feature = "queue")]
async fn enqueue<D>(ctx: &AppContext<D>, job: &crate::queue::NewJob) -> Result<String> {
    let queue = ctx
        .queue_provider
        .as_ref()
        .ok_or_else(|| Error::Worker("no job queue configured".to_string()))?;
    queue.enqueue_job(job).await
}

/// Without the `queue` feature there is nowhere to put a job.
#[cfg(not(feature = "queue"))]
fn no_queue() -> Result<String> {
    Err(Error::Worker("no job queue configured".to_string()))
}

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
#[expect(clippy::unwrap_used, reason = "RCA-SCOPE-4: tests may unwrap")]
mod tests {
    use super::*;
    use crate::{
        Environment,
        config::{Config, Defaults},
    };
    use serde::Deserialize;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static DONE: AtomicUsize = AtomicUsize::new(0);

    #[derive(Serialize, Deserialize)]
    struct Args {
        amount: usize,
        fail: bool,
    }

    struct AddWorker;

    #[async_trait]
    impl BackgroundWorker<Args> for AddWorker {
        fn build(_ctx: &AppContext) -> Self {
            Self
        }

        async fn perform(&self, args: Args) -> Result<()> {
            if args.fail {
                return Err(Error::Worker("told to fail".to_string()));
            }
            DONE.fetch_add(args.amount, Ordering::SeqCst);
            Ok(())
        }
    }

    fn context(mode: &str) -> AppContext {
        let defaults = Defaults {
            database: "",
            ..Defaults::default()
        };
        let config = Config::from_lookup(&Environment::Test, &defaults, |name| {
            (name == "WORKER_MODE").then(|| mode.to_string())
        })
        .unwrap();
        AppContext::with_test_db(Environment::Test, config)
    }

    #[test]
    fn class_name_is_the_bare_type_name() {
        assert_eq!(AddWorker::class_name(), "AddWorker");
    }

    #[test]
    fn a_worker_sets_no_attempts_or_time_limit_unless_it_says() {
        assert_eq!(<AddWorker as BackgroundWorker<Args>>::max_attempts(), None);
        assert_eq!(<AddWorker as BackgroundWorker<Args>>::timeout(), None);
    }

    #[test]
    fn a_tenant_id_may_hold_digits_and_hyphens() {
        for id in ["acme", "acme-2", "a1", "7"] {
            assert!(is_tenant_id(id), "{id}");
        }
    }

    #[tokio::test]
    async fn foreground_jobs_run_before_returning_and_report_failure() {
        let ctx = context("ForegroundBlocking");
        let before = DONE.load(Ordering::SeqCst);
        AddWorker::perform_later(
            &ctx,
            Args {
                amount: 3,
                fail: false,
            },
        )
        .await
        .unwrap();
        assert!(DONE.load(Ordering::SeqCst) >= before + 3);
        assert!(
            AddWorker::perform_later(
                &ctx,
                Args {
                    amount: 0,
                    fail: true
                }
            )
            .await
            .is_err()
        );
    }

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
            TENANTS.lock().unwrap().push(tenant);
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_job_for_a_tenant_reaches_perform_for_and_a_worker_that_takes_none_refuses_it() {
        let ctx = context("ForegroundBlocking");
        TenantWorker::perform_later_for(&ctx, "acme", ())
            .await
            .unwrap();
        assert_eq!(*TENANTS.lock().unwrap(), vec![Some("acme".to_string())]);
        let args = Args {
            amount: 1,
            fail: false,
        };
        let error = AddWorker::perform_later_for(&ctx, "acme", args)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("perform_for"), "{error}");
        for bad in ["", "Acme", "acme-", &"a".repeat(64)] {
            let error = TenantWorker::perform_later_for(&ctx, bad, ())
                .await
                .unwrap_err();
            assert!(matches!(error, Error::BadRequest(_)), "{bad:?}");
        }
        assert_eq!(TENANTS.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn queued_jobs_fail_without_a_queue() {
        let ctx = context("BackgroundQueue");
        let error = AddWorker::perform_later(
            &ctx,
            Args {
                amount: 1,
                fail: false,
            },
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("no job queue"));
        let error = TenantWorker::perform_later_for(&ctx, "acme", ())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("no job queue"), "{error}");
    }

    static LATER: AtomicUsize = AtomicUsize::new(0);
    static LATER_TENANTS: std::sync::Mutex<Vec<Option<String>>> = std::sync::Mutex::new(Vec::new());

    struct LaterWorker;

    #[async_trait]
    impl BackgroundWorker<Args> for LaterWorker {
        fn build(_ctx: &AppContext) -> Self {
            Self
        }

        async fn perform(&self, args: Args) -> Result<()> {
            if args.fail {
                return Err(Error::Worker("told to fail".to_string()));
            }
            LATER.fetch_add(args.amount, Ordering::SeqCst);
            Ok(())
        }

        async fn perform_for(&self, tenant: Option<String>, args: Args) -> Result<()> {
            LATER_TENANTS.lock().unwrap().push(tenant);
            self.perform(args).await
        }
    }

    /// Wait up to two seconds for `done` to hold.
    async fn eventually(done: impl Fn() -> bool) -> bool {
        for _ in 0_i32..200_i32 {
            if done() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        false
    }

    #[tokio::test]
    async fn async_jobs_return_at_once_and_run_after_their_delay() {
        let ctx = context("BackgroundAsync");
        let delayed = LaterWorker::perform_in(
            &ctx,
            Args {
                amount: 5,
                fail: false,
            },
            Duration::from_millis(200),
        )
        .await
        .unwrap();
        assert!(Uuid::parse_str(&delayed).is_ok(), "{delayed}");
        // Long enough for an undelayed job to have run, and well short of the delay.
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(LATER.load(Ordering::SeqCst), 0, "not before its delay");
        assert!(eventually(|| LATER.load(Ordering::SeqCst) == 5).await);

        // A failure is logged, not returned: the caller has already moved on.
        LaterWorker::perform_later(
            &ctx,
            Args {
                amount: 0,
                fail: true,
            },
        )
        .await
        .unwrap();

        LaterWorker::perform_later_for(
            &ctx,
            "acme",
            Args {
                amount: 7,
                fail: false,
            },
        )
        .await
        .unwrap();
        assert!(eventually(|| LATER.load(Ordering::SeqCst) == 12).await);
        assert_eq!(
            *LATER_TENANTS.lock().unwrap(),
            vec![Some("acme".to_string())]
        );
        LaterWorker::perform_later_for(
            &ctx,
            "acme",
            Args {
                amount: 0,
                fail: true,
            },
        )
        .await
        .unwrap();
        assert!(eventually(|| LATER_TENANTS.lock().unwrap().len() == 2).await);
    }

    #[tokio::test]
    async fn tenant_worker_without_tenant_calls_perform() {
        let ctx = context("ForegroundBlocking");
        let error = TenantWorker::perform_later(&ctx, ()).await.unwrap_err();
        assert!(error.to_string().contains("needs a tenant"), "{error}");
    }

    #[cfg(feature = "queue")]
    #[tokio::test]
    async fn queued_jobs_with_a_queue_forward_to_the_queue_provider() {
        let queue = crate::queue::Queue::unreachable();
        queue.pool().close().await;
        let mut ctx = context("BackgroundQueue");
        ctx.queue_provider = Some(std::sync::Arc::new(queue));
        let error = AddWorker::perform_later(
            &ctx,
            Args {
                amount: 1,
                fail: false,
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(error, Error::Sqlx(_)), "{error:?}");
        let delayed = AddWorker::perform_in(
            &ctx,
            Args {
                amount: 1,
                fail: false,
            },
            Duration::from_secs(5),
        )
        .await
        .unwrap_err();
        assert!(matches!(delayed, Error::Sqlx(_)), "{delayed:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn eventually_returns_false_when_condition_never_holds() {
        assert!(!eventually(|| false).await);
    }
}

#[cfg(all(test, feature = "postgres-sqlx", feature = "mysql-sqlx"))]
#[expect(clippy::unwrap_used, reason = "RCA-SCOPE-4: tests may unwrap")]
mod explicit_mysql_pool_tests {
    use super::*;
    use crate::{
        Environment,
        boot::{BootResult, TestApp},
        config::{Config, Defaults},
        routes::{AppRoutes, Routes},
        task::{Task, TaskInfo, Tasks, Vars},
    };
    use axum::{extract::State, routing::get};

    type MyPool = axa_mysql_sqlx::Pool;

    struct MysqlJob(usize);

    #[async_trait]
    impl BackgroundWorker<usize, MyPool> for MysqlJob {
        fn build(ctx: &AppContext<MyPool>) -> Self {
            Self(usize::try_from(ctx.db.size()).unwrap_or(0))
        }

        async fn perform(&self, arg: usize) -> Result<()> {
            let _ = (self.0, arg);
            Ok(())
        }
    }

    struct MysqlTask;

    #[async_trait]
    impl Task<MyPool> for MysqlTask {
        fn task(&self) -> TaskInfo {
            TaskInfo {
                name: "mysql-check".to_string(),
                detail: "Uses explicit MySQL pool while Postgres is also enabled".to_string(),
            }
        }

        async fn run(&self, ctx: &AppContext<MyPool>, _vars: &Vars) -> Result<()> {
            let _ = &ctx.db;
            Ok(())
        }
    }

    struct MysqlService;

    impl TestApp<MyPool> for MysqlService {
        fn boot_test() -> impl Future<Output = Result<BootResult<MyPool>>> {
            let result = (|| -> Result<BootResult<MyPool>> {
                let pool = sqlx::mysql::MySqlPoolOptions::new()
                    .connect_lazy("mysql://axa:axa@127.0.0.1:1/axa")
                    .unwrap();
                let defaults = Defaults {
                    database: "",
                    ..Defaults::default()
                };
                let config = Config::from_lookup(&Environment::Test, &defaults, |name| {
                    (name == "WORKER_MODE").then(|| "ForegroundBlocking".to_string())
                })?;
                let ctx = AppContext::new(Environment::Test, pool, config);
                let router = AppRoutes::<MyPool>::with_default_routes_for()
                    .add_route(Routes::<MyPool>::with_db().add(
                        "/pool",
                        get(|State(state): State<AppContext<MyPool>>| async move {
                            let _ = &state.db;
                            "mysql"
                        }),
                    ))
                    .into_app(ctx.clone())?;
                Ok(BootResult {
                    app_context: ctx,
                    router: Some(router),
                })
            })();
            std::future::ready(result)
        }
    }

    #[tokio::test]
    async fn non_default_mysql_pool_works_with_boot_routes_tasks_and_workers() {
        let booted = MysqlService::boot_test().await.unwrap();
        MysqlJob::perform_later(&booted.app_context, 7)
            .await
            .unwrap();
        let mut tasks = Tasks::<MyPool>::with_db();
        tasks.register(MysqlTask);
        tasks
            .run("mysql-check", &booted.app_context, &Vars::default())
            .await
            .unwrap();
        #[cfg(feature = "queue")]
        {
            let mut queue = crate::queue::Queue::unreachable();
            queue.register_for::<usize, MyPool, _>(MysqlJob::build(&booted.app_context));
            let built = crate::queue::job_for::<MysqlJob, usize, MyPool>(&3).unwrap();
            let _ = built;
            queue.limit_for::<usize, MyPool, MysqlJob>(1);
            let hourly = std::time::Duration::from_hours(1);
            queue
                .every_for::<usize, MyPool, MysqlJob>("hourly", hourly, &3)
                .unwrap();
            queue
                .cron_for::<usize, MyPool, MysqlJob>("nightly", "0 2 * * *", &3)
                .unwrap();
            let shown = format!("{:?}", queue.engine());
            assert!(shown.contains("limits: 1"), "{shown}");
            assert!(shown.contains("schedules: 2"), "{shown}");
        }
    }
}
