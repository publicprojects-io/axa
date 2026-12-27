//! The three health routes, one for each of the probes Kubernetes gives a container:
//!
//! | Route | Probe | A failure means | Asks |
//! |---|---|---|---|
//! | [`LIVE`], `/_health/live` | Liveness | Kill and restart the container | Nothing: it answers once the server is running |
//! | [`READY`], `/_health/ready` | Readiness | Send the pod no traffic | The database and queue Axa holds, and the named checks in [`AppContext::health_checks`]. It answers `503` from the moment shutdown begins |
//! | [`STARTUP`], `/_health/startup` | Startup | Not booted yet: hold off the other two | The database Axa holds. Once it passes, it passes for good |
//!
//! No route asks a third party. Restarting a container does not bring back a
//! payment provider, and a pod that is not ready gets no traffic at all, so every
//! visitor sees a `503` where the service could have shown a cached page or a
//! "payments are offline" banner. A named check is for something the service owns,
//! such as its Redis or its search index. A check is an ordinary async closure:
//!
//! ```
//! use axa::health::Checks;
//!
//! let checks = Checks::new().add("search", || async {
//!     // Call the dependency here. The error text is logged, never sent.
//!     Ok::<(), std::io::Error>(())
//! });
//! # let _ = checks;
//! ```
//!
//! The route is public, so one answer is reused for a few seconds and only one
//! round of checks runs at a time. However often the route is called, a
//! dependency is asked at most once per round. A check that outlasts its time
//! limit, or panics, counts as failed.
//!
//! A passing answer is bare JSON. A failing one is an RFC 9457 problem, which still
//! carries `ok` and `failed`.

use std::{fmt, future::Future, pin::Pin, sync::Arc, time::Duration};

use axa_problem::Problem;
use axum::{
    Json,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Serialize;
use tokio::{
    sync::Mutex,
    task::JoinSet,
    time::{Instant, timeout},
};

use crate::{AppContext, routes::Routes, server::Shutdown};

/// The liveness route: `200` once the server is running, and nothing asked.
pub const LIVE: &str = "/_health/live";

/// The readiness route: `200` when what the service owns answers.
pub const READY: &str = "/_health/ready";

/// The startup route: `200` once the service has booted and its database answers.
pub const STARTUP: &str = "/_health/startup";

/// How long one answer is reused, unless [`Checks::reuse_for`] says otherwise.
pub const DEFAULT_REUSE: Duration = Duration::from_secs(5);

/// How long a check may run, unless [`Checks::time_limit`] says otherwise.
pub const DEFAULT_TIME_LIMIT: Duration = Duration::from_secs(2);

type Outcome = Result<(), String>;
type Run = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Outcome> + Send>> + Send + Sync>;

/// One named check.
#[derive(Clone)]
struct Check {
    name: String,
    run: Run,
}

impl Check {
    fn new<F, Fut, E>(name: &str, check: F) -> Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), E>> + Send + 'static,
        E: fmt::Display,
    {
        Self {
            name: name.to_string(),
            run: Arc::new(move || {
                let check = check();
                Box::pin(async move { check.await.map_err(|error| error.to_string()) })
            }),
        }
    }
}

/// What `/_health/ready` or `/_health/startup` says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct Answer {
    ok: bool,
    /// The names of the checks that failed. Never their error text.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    failed: Vec<String>,
}

/// The last answer of one route, and when it was given.
type Last = Arc<Mutex<Option<(Instant, Answer)>>>;

/// The named checks behind `/_health/ready`, and the last answers of the readiness
/// and startup routes. A named check is for something the service owns, never a
/// third party: see [the module](self).
///
/// Clones share the last answers, so a clone in each request reuses them. A builder
/// method that changes what a probe asks gives that probe fresh answers, so two
/// configurations built from one base never share an answer that only one of them
/// asked for (HLT-12): finish a configuration before it serves.
#[derive(Clone)]
pub struct Checks {
    named: Vec<Check>,
    /// Fails while migrations are pending, from [`Checks::migrations`].
    migrations: Option<Check>,
    reuse_for: Duration,
    time_limit: Duration,
    last: Last,
    startup: Last,
}

impl Default for Checks {
    fn default() -> Self {
        Self {
            named: Vec::new(),
            migrations: None,
            reuse_for: DEFAULT_REUSE,
            time_limit: DEFAULT_TIME_LIMIT,
            last: Arc::default(),
            startup: Arc::default(),
        }
    }
}

impl fmt::Debug for Checks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.named.iter().map(|c| c.name.as_str()).collect();
        f.debug_struct("Checks")
            .field("checks", &names)
            .field("migrations", &self.migrations.is_some())
            .field("reuse_for", &self.reuse_for)
            .field("time_limit", &self.time_limit)
            .finish_non_exhaustive()
    }
}

impl Checks {
    /// No checks.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a named check. Each round calls `check` once, and `Ok` means the
    /// dependency answered. The name is sent to whoever calls `/_health/ready`,
    /// so make it a label, not an address. The error text is only logged. Check
    /// only what the service owns: a third party that is down must not take the
    /// service out of rotation.
    #[must_use]
    pub fn add<F, Fut, E>(mut self, name: &str, check: F) -> Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), E>> + Send + 'static,
        E: fmt::Display,
    {
        self.named.push(Check::new(name, check));
        // Only readiness asks the named checks.
        self.last = Last::default();
        self
    }

    /// Hold back readiness and startup while migrations are pending. `pending` names
    /// the migrations not yet applied, as each database crate's `pending` does, and an
    /// empty list means the schema is current:
    ///
    /// ```ignore
    /// let pool = ctx.db.clone();
    /// ctx.health_checks = ctx.health_checks.migrations(move || {
    ///     let pool = pool.clone();
    ///     async move { axa::postgres_sqlx::pending(&pool, &MIGRATOR).await }
    /// });
    /// ```
    ///
    /// Production does not migrate at boot, so a new pod can start while the
    /// migration that its code needs has not run. With this, both probes answer `503`
    /// naming `migrations` until it has, so the pod gets no traffic against the old
    /// schema. An error asking is a failure too. Only the count and the error text are
    /// logged. Start workers with `server::run_once_migrated`, of the `queue` feature,
    /// so that they wait as well.
    #[must_use]
    pub fn migrations<F, Fut, E>(mut self, pending: F) -> Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Vec<String>, E>> + Send + 'static,
        E: fmt::Display,
    {
        let pending = Arc::new(pending);
        self.migrations = Some(Check::new("migrations", move || {
            let asked = pending();
            async move {
                match asked.await {
                    Ok(pending) if pending.is_empty() => Ok(()),
                    Ok(pending) => Err(format!("{} pending", pending.len())),
                    Err(error) => Err(error.to_string()),
                }
            }
        }));
        // Both probes ask for migrations.
        self.last = Last::default();
        self.startup = Last::default();
        self
    }

    /// Resolve once no migration is pending, asking again every [`Checks::reuse_for`]
    /// while one is, and at once with no [`Checks::migrations`].
    pub async fn migrated(&self) {
        let Some(check) = &self.migrations else {
            return;
        };
        // Each kind of trouble is logged once: a check that only ever times out would
        // otherwise hold the workers back without a word.
        let (mut told_pending, mut told_panicked, mut told_slow) = (false, false, false);
        loop {
            // Call and await the caller's check in a task of its own, as `round()` does,
            // so a panic in either cannot kill `server::run_once_migrated`.
            let (run, limit) = (check.run.clone(), self.time_limit);
            match tokio::spawn(async move { timeout(limit, run()).await }).await {
                Ok(Ok(Ok(()))) => return,
                Ok(Ok(Err(error))) if !told_pending => {
                    tracing::info!(%error, "waiting_for_migrations");
                    told_pending = true;
                }
                Err(error) if !told_panicked => {
                    tracing::error!(%error, "migrations_check_panicked");
                    told_panicked = true;
                }
                Ok(Err(_)) if !told_slow => {
                    tracing::warn!(limit = ?limit, "migrations_check_timed_out");
                    told_slow = true;
                }
                _ => {}
            }
            tokio::time::sleep(self.reuse_for.max(Duration::from_millis(100))).await;
        }
    }

    /// How long to reuse one answer, whether it passed or failed.
    #[must_use]
    pub fn reuse_for(mut self, reuse_for: Duration) -> Self {
        self.reuse_for = reuse_for;
        self
    }

    /// How long each check may run before it counts as failed.
    #[must_use]
    pub fn time_limit(mut self, time_limit: Duration) -> Self {
        self.time_limit = time_limit;
        // A different limit can give either probe a different answer.
        self.last = Last::default();
        self.startup = Last::default();
        self
    }

    /// The reused answer, or a new round of checks when it has gone stale.
    ///
    /// The round runs in its own task, so a caller that hangs up cannot cancel
    /// it and leave nothing to reuse. The lock is what stops two rounds
    /// overlapping: callers that arrive during a round wait for its answer.
    async fn answer(&self, built_in: Vec<Check>) -> Answer {
        self.answer_in(&self.last, built_in, true, false).await
    }

    /// The startup answer: the built-in checks only, reused while it fails, and kept
    /// for good once it passes.
    async fn startup_answer(&self, built_in: Vec<Check>) -> Answer {
        self.answer_in(&self.startup, built_in, false, true).await
    }

    /// The answer kept in `slot`, or a new round of `built_in`, and of the named
    /// checks when `named`, once it has gone stale. With `keep_passing`, a passing
    /// answer never goes stale.
    async fn answer_in(
        &self,
        slot: &Last,
        built_in: Vec<Check>,
        named: bool,
        keep_passing: bool,
    ) -> Answer {
        // Fast path: return a fresh cached answer without spawning a task.
        if let Ok(last) = slot.try_lock()
            && let Some((at, answer)) = last.as_ref()
            && ((keep_passing && answer.ok) || at.elapsed() < self.reuse_for)
        {
            return answer.clone();
        }
        let checks = self.clone();
        let slot = slot.clone();
        tokio::spawn(async move {
            let mut last = slot.lock().await;
            if let Some((at, answer)) = last.as_ref()
                && ((keep_passing && answer.ok) || at.elapsed() < checks.reuse_for)
            {
                return answer.clone();
            }
            let answer = checks.round(built_in, named).await;
            *last = Some((Instant::now(), answer.clone()));
            answer
        })
        .await
        .unwrap_or_else(|error| round_failed(&error))
    }

    /// Run every check at once. Each runs in its own task, so a check that
    /// panics is a failed check. Anything that does not report success failed.
    async fn round(&self, built_in: Vec<Check>, named: bool) -> Answer {
        let named = if named { self.named.as_slice() } else { &[] };
        let checks: Vec<Check> = built_in.into_iter().chain(named.iter().cloned()).collect();
        let mut running = JoinSet::new();
        for (index, check) in checks.iter().enumerate() {
            let (run, limit, name) = (check.run.clone(), self.time_limit, check.name.clone());
            running.spawn(async move { (index, name, timeout(limit, run()).await) });
        }
        let mut passed = std::collections::HashSet::with_capacity(checks.len());
        while let Some(finished) = running.join_next().await {
            match finished {
                Ok((index, _, Ok(Ok(())))) => {
                    passed.insert(index);
                }
                Ok((_, name, Ok(Err(error)))) => {
                    tracing::error!(check = name, %error, "readiness_check_failed");
                }
                Ok((_, name, Err(_))) => {
                    tracing::error!(check = name, "readiness_check_timed_out");
                }
                Err(error) => tracing::error!(%error, "readiness_check_panicked"),
            }
        }
        let failed: Vec<String> = checks
            .into_iter()
            .enumerate()
            .filter(|(index, _)| !passed.contains(index))
            .map(|(_, check)| check.name)
            .collect();
        Answer {
            ok: failed.is_empty(),
            failed,
        }
    }
}

fn round_failed(error: &tokio::task::JoinError) -> Answer {
    tracing::error!(%error, "readiness_round_failed");
    Answer {
        ok: false,
        failed: vec!["readiness".to_string()],
    }
}

#[derive(Serialize)]
struct Health {
    ok: bool,
}

async fn ok() -> Json<Health> {
    Json(Health { ok: true })
}

/// The checks Axa can write itself: the database it holds, the queue too unless
/// `database_only`, and the migrations when the service named them.
fn built_in<D: crate::context::PingDb>(ctx: &AppContext<D>, database_only: bool) -> Vec<Check> {
    let mut checks = Vec::new();
    if ctx.db.has_database() {
        let db = ctx.db.clone();
        checks.push(Check::new("database", move || {
            let db = db.clone();
            async move { db.ping().await }
        }));
    }
    #[cfg(feature = "queue")]
    if let Some(queue) = &ctx.queue_provider
        && !database_only
    {
        let queue = queue.clone();
        checks.push(Check::new("queue", move || {
            let queue = queue.clone();
            async move { queue.ping().await }
        }));
    }
    if let Some(migrations) = &ctx.health_checks.migrations {
        checks.push(migrations.clone());
    }
    let _ = database_only;
    checks
}

async fn readiness<D: crate::context::PingDb>(
    State(ctx): State<AppContext<D>>,
    shutdown: Shutdown,
) -> Response {
    // A service shutting down takes itself out of rotation, whatever its checks say.
    if !shutdown.has_begun() {
        let answer = ctx.health_checks.answer(built_in(&ctx, false)).await;
        if !shutdown.has_begun() {
            return respond(answer, "not_ready");
        }
    }
    respond(
        Answer {
            ok: false,
            failed: Vec::new(),
        },
        "shutting_down",
    )
}

async fn startup<D: crate::context::PingDb>(State(ctx): State<AppContext<D>>) -> Response {
    let answer = ctx.health_checks.startup_answer(built_in(&ctx, true)).await;
    respond(answer, "not_started")
}

/// Bare JSON when `answer` passed, and otherwise a `503` problem with `code`.
fn respond(answer: Answer, code: &'static str) -> Response {
    if answer.ok {
        return Json(answer).into_response();
    }
    Problem::new(StatusCode::SERVICE_UNAVAILABLE)
        .with_extension("code", code.into())
        .with_extension("failed", answer.failed.into())
        .with_extension("ok", false.into())
        .into_response()
}

/// The health routes: [`LIVE`], [`READY`], and [`STARTUP`].
#[must_use]
pub fn routes() -> Routes {
    routes_for()
}

/// The health routes for an explicit [`AppContext<D>`] database type `D`.
#[must_use]
pub fn routes_for<D: crate::context::PingDb>() -> Routes<D> {
    Routes::with_db()
        .add(LIVE, get(ok))
        .add(READY, get(readiness::<D>))
        .add(STARTUP, get(startup::<D>))
}

// With a database in the context, a context that was never opened fails readiness.
#[cfg(all(test, axa_db = "none"))]
#[expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "RCA-SCOPE-4: tests may unwrap and panic"
)]
mod tests {
    use super::*;
    use crate::{
        Environment,
        config::{Config, Defaults},
        routes::AppRoutes,
    };
    use axum::{body::Body, http::Request};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tower::ServiceExt;

    fn context() -> AppContext {
        let defaults = Defaults {
            database: "",
            ..Defaults::default()
        };
        let config = Config::from_lookup(&Environment::Test, &defaults, |_| None).unwrap();
        AppContext::with_test_db(Environment::Test, config)
    }

    async fn answer(router: axum::Router) -> (StatusCode, String) {
        let request = Request::builder().uri(READY).body(Body::empty()).unwrap();
        let response = router.oneshot(request).await.unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    /// The body of a failing answer, naming `failed`.
    fn refused(failed: &str) -> String {
        format!(
            r#"{{"type":"about:blank","title":"Service Unavailable","status":503,"code":"not_ready","failed":{failed},"ok":false}}"#
        )
    }

    fn with_checks(checks: Checks) -> axum::Router {
        let mut ctx = context();
        ctx.health_checks = checks;
        AppRoutes::with_default_routes().into_router(ctx)
    }

    async fn passes() -> Result<(), String> {
        Ok(())
    }

    async fn fails() -> Result<(), String> {
        Err("postgres://user:secret@10.0.0.1 refused".to_string())
    }

    /// A check that counts how often it is called.
    fn counted() -> (Arc<AtomicUsize>, Checks) {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let checks = Checks::new().add("counted", move || {
            counter.fetch_add(1, Ordering::SeqCst);
            passes()
        });
        (calls, checks)
    }

    #[tokio::test]
    async fn every_health_route_answers_ok() {
        let router = AppRoutes::with_default_routes().into_router(context());
        for path in [LIVE, READY, STARTUP] {
            let request = Request::builder().uri(path).body(Body::empty()).unwrap();
            let response = router.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{path}");
        }
    }

    /// The status `path` answers with `checks`.
    async fn status_of(checks: Checks, path: &str) -> StatusCode {
        let request = Request::builder().uri(path).body(Body::empty()).unwrap();
        with_checks(checks).oneshot(request).await.unwrap().status()
    }

    #[tokio::test]
    async fn a_failing_named_check_holds_back_only_readiness() {
        let failing = || Checks::new().add("cache", fails);
        assert_eq!(
            status_of(failing(), READY).await,
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(status_of(failing(), LIVE).await, StatusCode::OK);
        assert_eq!(status_of(failing(), STARTUP).await, StatusCode::OK);
    }

    #[tokio::test]
    async fn shutdown_during_a_passing_check_refuses_readiness() {
        let (announce, announced) = tokio::sync::watch::channel(false);
        let shutdown = Shutdown::from_receiver(announced);
        let checks = Checks::new().add("late", move || {
            announce.send_replace(true);
            passes()
        });
        let router = with_checks(checks).layer(axum::Extension(shutdown));
        let (status, body) = answer(router.clone()).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(body.contains("shutting_down"));
        let live = Request::builder().uri(LIVE).body(Body::empty()).unwrap();
        assert_eq!(router.oneshot(live).await.unwrap().status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn readiness_refuses_once_shutdown_begins_and_liveness_does_not() {
        let (announce, announced) = tokio::sync::watch::channel(true);
        let shutdown = crate::server::Shutdown::from_receiver(announced);
        let router = with_checks(Checks::new());
        let ask = |path: &'static str| {
            let mut request = Request::builder().uri(path).body(Body::empty()).unwrap();
            request.extensions_mut().insert(shutdown.clone());
            router.clone().oneshot(request)
        };
        let ready = ask(READY).await.unwrap();
        assert_eq!(ready.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = axum::body::to_bytes(ready.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(
            String::from_utf8_lossy(&body).contains(r#""code":"shutting_down""#),
            "{body:?}"
        );
        assert_eq!(ask(LIVE).await.unwrap().status(), StatusCode::OK);
        drop(announce);
    }

    #[tokio::test]
    async fn liveness_asks_nothing() {
        let (calls, checks) = counted();
        assert_eq!(status_of(checks, LIVE).await, StatusCode::OK);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn startup_once_passed_stays_passed() {
        let up = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let database = |up: Arc<std::sync::atomic::AtomicBool>| {
            vec![Check::new("database", move || {
                let up = up.load(Ordering::SeqCst);
                async move { if up { Ok(()) } else { Err("down") } }
            })]
        };
        let checks = Checks::new().reuse_for(Duration::ZERO);
        assert!(checks.startup_answer(database(up.clone())).await.ok);
        up.store(false, Ordering::SeqCst);
        assert!(checks.startup_answer(database(up.clone())).await.ok);
        // Readiness asks again each round, and sees it.
        assert!(!checks.answer(database(up)).await.ok);
    }

    async fn one_pending() -> Result<Vec<String>, String> {
        Ok(vec!["0002_add_due_date".to_string()])
    }

    async fn none_pending() -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }

    async fn pending_unknown() -> Result<Vec<String>, String> {
        Err("postgres://user:secret@10.0.0.1 refused".to_string())
    }

    #[tokio::test]
    async fn readiness_and_startup_wait_while_a_migration_is_pending() {
        let pending = || Checks::new().migrations(one_pending);
        let (status, body) = answer(with_checks(pending())).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body, refused(r#"["migrations"]"#));
        assert!(!body.contains("0002"), "{body}");
        let request = Request::builder().uri(STARTUP).body(Body::empty()).unwrap();
        let response = with_checks(pending()).oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = String::from_utf8_lossy(&body);
        assert!(body.contains(r#""code":"not_started""#), "{body}");
        assert!(body.contains(r#""failed":["migrations"]"#), "{body}");
        assert_eq!(status_of(pending(), LIVE).await, StatusCode::OK);
    }

    #[tokio::test(start_paused = true)]
    async fn a_configuration_built_from_another_answers_for_itself() {
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = done.clone();
        let base = Checks::new().reuse_for(Duration::from_secs(5));
        // Both are built before either serves, as a service builds its routers.
        let gated = base.clone().migrations(move || {
            let done = flag.load(Ordering::SeqCst);
            async move {
                Ok::<_, String>(if done {
                    Vec::new()
                } else {
                    vec!["0002".to_string()]
                })
            }
        });
        let (base, gated) = (with_checks(base), with_checks(gated));
        let status = |router: &axum::Router, path: &'static str| {
            let request = Request::builder().uri(path).body(Body::empty()).unwrap();
            let response = router.clone().oneshot(request);
            async move { response.await.unwrap().status() }
        };
        // Prime the base: its readiness is reused, and its startup kept for good.
        for path in [READY, STARTUP] {
            assert_eq!(status(&base, path).await, StatusCode::OK, "{path}");
        }
        for path in [READY, STARTUP] {
            assert_eq!(
                status(&gated, path).await,
                StatusCode::SERVICE_UNAVAILABLE,
                "{path}"
            );
        }
        done.store(true, Ordering::SeqCst);
        tokio::time::advance(Duration::from_secs(6)).await;
        for path in [READY, STARTUP] {
            assert_eq!(status(&gated, path).await, StatusCode::OK, "{path}");
        }
    }

    #[tokio::test]
    async fn changing_a_configuration_gives_fresh_answers_and_clones_still_share() {
        let base = Checks::new();
        let added = base.clone().add("search", passes);
        let migrated = base.clone().migrations(none_pending);
        let limited = base.clone().time_limit(Duration::from_secs(1));
        let reused = base.clone().reuse_for(Duration::from_secs(1));
        assert!(!Arc::ptr_eq(&base.last, &added.last));
        assert!(Arc::ptr_eq(&base.startup, &added.startup));
        for changed in [&migrated, &limited] {
            assert!(!Arc::ptr_eq(&base.last, &changed.last));
            assert!(!Arc::ptr_eq(&base.startup, &changed.startup));
        }
        // Reusing an answer longer asks nothing different.
        assert!(Arc::ptr_eq(&base.last, &reused.last));
        // A request-time clone of a finished configuration shares both.
        let clone = added.clone();
        assert!(Arc::ptr_eq(&added.last, &clone.last));
        assert!(Arc::ptr_eq(&added.startup, &clone.startup));
    }

    #[tokio::test]
    async fn with_no_migration_pending_both_probes_pass() {
        let current = || Checks::new().migrations(none_pending);
        assert_eq!(status_of(current(), READY).await, StatusCode::OK);
        assert_eq!(status_of(current(), STARTUP).await, StatusCode::OK);
    }

    #[tokio::test]
    async fn an_error_asking_for_migrations_is_a_failure_whose_text_is_not_sent() {
        let (status, body) = answer(with_checks(Checks::new().migrations(pending_unknown))).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(!body.contains("secret"), "{body}");
    }

    #[tokio::test]
    async fn migrated_resolves_once_nothing_is_pending() {
        // With no migrations named, at once.
        tokio::time::timeout(Duration::from_millis(100), Checks::new().migrated())
            .await
            .expect("no migrations named, so nothing to wait for");

        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = done.clone();
        let checks = Checks::new().reuse_for(Duration::ZERO).migrations(move || {
            let done = flag.load(Ordering::SeqCst);
            async move {
                Ok::<_, String>(if done {
                    Vec::new()
                } else {
                    vec!["0002".to_string()]
                })
            }
        });
        let waiting = tokio::spawn({
            let checks = checks.clone();
            async move { checks.migrated().await }
        });
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert!(
            !waiting.is_finished(),
            "it resolved while a migration was pending"
        );
        done.store(true, Ordering::SeqCst);
        tokio::time::timeout(Duration::from_secs(2), waiting)
            .await
            .expect("it resolved once the migration ran")
            .unwrap();
    }

    #[tokio::test]
    async fn readiness_with_every_check_passing_is_just_ok() {
        let router = with_checks(Checks::new().add("a", passes).add("b", passes));
        assert_eq!(
            answer(router).await,
            (StatusCode::OK, r#"{"ok":true}"#.to_string())
        );
    }

    #[tokio::test]
    async fn readiness_names_what_failed_in_the_order_added() {
        let checks = Checks::new()
            .add("search", fails)
            .add("mail", passes)
            .add("cache", fails);
        let (status, body) = answer(with_checks(checks)).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body, refused(r#"["search","cache"]"#));
    }

    #[tokio::test]
    async fn only_a_failing_answer_is_a_problem() {
        let call = |checks| async move {
            let request = Request::builder().uri(READY).body(Body::empty()).unwrap();
            let response = with_checks(checks).oneshot(request).await.unwrap();
            response.headers()[axum::http::header::CONTENT_TYPE].clone()
        };
        let passing = Checks::new().add("a", passes);
        assert_eq!(call(passing).await, "application/json");
        let failing = Checks::new().add("a", fails);
        assert_eq!(call(failing).await, axa_problem::PROBLEM_JSON);
    }

    #[tokio::test]
    async fn readiness_never_sends_a_checks_error_text() {
        let (_, body) = answer(with_checks(Checks::new().add("db", fails))).await;
        assert!(!body.contains("secret"), "{body}");
        assert!(!body.contains("10.0.0.1"), "{body}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_check_past_its_time_limit_fails() {
        let checks = Checks::new()
            .time_limit(Duration::from_secs(1))
            .add("slow", || {
                std::future::pending::<std::result::Result<(), String>>()
            });
        let (status, body) = answer(with_checks(checks)).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body, refused(r#"["slow"]"#));
    }

    #[tokio::test(start_paused = true)]
    async fn a_longer_time_limit_lets_a_check_past_the_default_pass() {
        // Three seconds is past DEFAULT_TIME_LIMIT, so only the limit set here passes it.
        let checks = Checks::new()
            .time_limit(Duration::from_secs(5))
            .add("steady", || async {
                tokio::time::sleep(Duration::from_secs(3)).await;
                Ok::<(), String>(())
            });
        let (status, _) = answer(with_checks(checks)).await;
        assert_eq!(status, StatusCode::OK);
    }

    async fn boom() -> Result<(), String> {
        panic!("boom")
    }

    #[tokio::test]
    async fn a_check_that_panics_fails() {
        let checks = Checks::new().add("fine", passes).add("broken", boom);
        let (status, body) = answer(with_checks(checks)).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body, refused(r#"["broken"]"#));
    }

    #[tokio::test(start_paused = true)]
    async fn one_answer_is_reused_until_it_goes_stale() {
        let (calls, checks) = counted();
        let router = with_checks(checks.reuse_for(Duration::from_secs(5)));
        for _ in 0_i32..50_i32 {
            assert_eq!(answer(router.clone()).await.0, StatusCode::OK);
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        tokio::time::advance(Duration::from_secs(6)).await;
        answer(router).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_answer_is_reused_too() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let router = with_checks(Checks::new().add("down", move || {
            counter.fetch_add(1, Ordering::SeqCst);
            fails()
        }));
        for _ in 0_i32..50_i32 {
            assert_eq!(
                answer(router.clone()).await.0,
                StatusCode::SERVICE_UNAVAILABLE
            );
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn callers_during_a_round_share_it() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let router = with_checks(Checks::new().add("slow", move || {
            counter.fetch_add(1, Ordering::SeqCst);
            async {
                tokio::time::sleep(Duration::from_secs(1)).await;
                Ok::<(), String>(())
            }
        }));
        let callers: Vec<_> = (0_i32..20_i32)
            .map(|_| tokio::spawn(answer(router.clone())))
            .collect();
        for caller in callers {
            assert_eq!(caller.await.unwrap().0, StatusCode::OK);
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_caller_that_hangs_up_does_not_waste_the_round() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let router = with_checks(Checks::new().add("slow", move || {
            counter.fetch_add(1, Ordering::SeqCst);
            async {
                tokio::time::sleep(Duration::from_secs(1)).await;
                Ok::<(), String>(())
            }
        }));
        let hung_up = timeout(Duration::from_millis(10), answer(router.clone())).await;
        assert!(hung_up.is_err());
        assert_eq!(answer(router).await.0, StatusCode::OK);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[cfg(feature = "queue")]
    #[tokio::test]
    async fn readiness_names_a_queue_that_does_not_answer() {
        let mut ctx = context();
        ctx.queue_provider = Some(Arc::new(crate::queue::Queue::unreachable()));
        let router = AppRoutes::with_default_routes().into_router(ctx);
        let (status, body) = answer(router).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body, refused(r#"["queue"]"#));
    }

    #[test]
    fn checks_print_their_names_only() {
        let text = format!("{:?}", Checks::new().add("search", passes));
        assert!(text.contains("search"), "{text}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_panicking_migrations_check_retries_until_ready() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let checks = Checks::new()
            .reuse_for(Duration::from_millis(10))
            .migrations(move || {
                let seen = seen.clone();
                async move {
                    let n = seen.fetch_add(1, Ordering::SeqCst);
                    assert!(n > 0, "first call panics");
                    Ok::<Vec<String>, crate::Error>(Vec::new())
                }
            });
        checks.migrated().await;
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_migrations_check_that_panics_before_its_future_is_retried() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let checks = Checks::new()
            .reuse_for(Duration::from_millis(10))
            .migrations(move || {
                let n = seen.fetch_add(1, Ordering::SeqCst);
                assert!(n > 0, "first call panics before there is a future");
                async { Ok::<Vec<String>, crate::Error>(Vec::new()) }
            });
        checks.migrated().await;
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn no_reuse_asks_again_even_within_the_same_instant() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let checks = Checks::new()
            .reuse_for(Duration::ZERO)
            .add("counted", move || {
                seen.fetch_add(1, Ordering::SeqCst);
                async { Ok::<(), String>(()) }
            });
        // The paused clock does not move, so an answer is exactly as old as it was made.
        assert!(checks.answer(Vec::new()).await.ok);
        assert!(checks.answer(Vec::new()).await.ok);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn concurrent_readiness_callers_reuse_the_completed_round() {
        let checks = Checks::new()
            .reuse_for(Duration::from_secs(30))
            .add("slow_ok", || async {
                tokio::time::sleep(Duration::from_millis(25)).await;
                Ok::<(), String>(())
            });
        let (a, b) = tokio::join!(checks.answer(Vec::new()), checks.answer(Vec::new()));
        assert!(a.ok && b.ok);
        let (sa, sb) = tokio::join!(
            checks.startup_answer(Vec::new()),
            checks.startup_answer(Vec::new())
        );
        assert!(sa.ok && sb.ok);

        let panicked = tokio::spawn(async {
            assert_eq!(1_u8, 2_u8, "forced join failure");
        })
        .await
        .unwrap_err();
        let failed = round_failed(&panicked);
        assert!(!failed.ok);
    }
}

// Every database but Toasty, which connects when its handle is made.
#[cfg(all(
    test,
    not(any(axa_db = "none", axa_db = "postgres_toasty", axa_db = "mysql_toasty"))
))]
mod database_tests {
    use super::*;
    use crate::{
        Environment,
        config::{Config, Defaults},
        routes::AppRoutes,
    };
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    #[tokio::test]
    async fn readiness_fails_when_the_database_does_not_answer() {
        let defaults = Defaults {
            database: "",
            ..Defaults::default()
        };
        let config = Config::from_lookup(&Environment::Test, &defaults, |_| None).unwrap();
        // A connection that was never opened cannot answer a ping.
        let ctx = AppContext::with_test_db(Environment::Test, config);
        let router = AppRoutes::with_default_routes().into_router(ctx);
        let request = Request::builder().uri(READY).body(Body::empty()).unwrap();
        let response = router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        // Nor has it started: startup asks for the primary database too.
        let request = Request::builder().uri(STARTUP).body(Body::empty()).unwrap();
        let response = router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(
            String::from_utf8_lossy(&body).contains(r#""code":"not_started""#),
            "{body:?}"
        );
        // Liveness still passes: the process is up.
        let request = Request::builder().uri(LIVE).body(Body::empty()).unwrap();
        let response = router.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
}

#[cfg(all(
    test,
    not(any(axa_db = "none", axa_db = "postgres_toasty", axa_db = "mysql_toasty"))
))]
mod named_database_tests {
    use super::*;
    use crate::{
        Environment,
        config::{Config, Defaults},
    };

    #[tokio::test]
    async fn readiness_names_the_database() {
        let defaults = Defaults {
            database: "",
            ..Defaults::default()
        };
        let config = Config::from_lookup(&Environment::Test, &defaults, |_| None).unwrap();
        let ctx = AppContext::with_test_db(Environment::Test, config);
        let answer = ctx.health_checks.answer(built_in(&ctx, false)).await;
        assert_eq!(answer.failed, ["database"]);
    }
}

#[cfg(all(test, feature = "postgres-sqlx"))]
mod sqlx_tests {
    use super::*;
    use axa_postgres_sqlx::sqlx::postgres::PgPoolOptions;

    /// `AppContext::db` is the pool, and readiness asks it without being told.
    /// Nothing listens on this port, so the pool cannot answer.
    #[cfg(axa_db = "postgres_sqlx")]
    #[tokio::test]
    async fn the_context_pool_is_checked_without_being_named() {
        let defaults = crate::config::Defaults {
            database: "",
            ..crate::config::Defaults::default()
        };
        let config =
            crate::config::Config::from_lookup(&crate::Environment::Test, &defaults, |_| None)
                .unwrap();
        let ctx = AppContext::with_test_db(crate::Environment::Test, config);
        let answer = ctx.health_checks.answer(built_in(&ctx, false)).await;
        assert_eq!(answer.failed, ["database"]);
    }

    /// A second pool, or one held beside `SeaORM`, is still a named check.
    #[tokio::test]
    async fn a_sqlx_pool_is_checked_by_name() {
        let pool = PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(50))
            .connect_lazy("postgres://axa:axa@127.0.0.1:1/axa")
            .unwrap();
        let checks = Checks::new().add("database", move || {
            let pool = pool.clone();
            async move { axa_postgres_sqlx::ping(&pool).await }
        });
        let answer = checks.answer(Vec::new()).await;
        assert_eq!(answer.failed, ["database"]);
    }
}

#[cfg(all(test, feature = "queue"))]
mod queue_health_tests {
    use super::*;
    use crate::{
        Environment,
        config::{Config, Defaults},
    };

    #[tokio::test]
    async fn built_in_checks_include_queue_for_readiness_and_skip_it_for_startup() {
        let queue = crate::queue::Queue::unreachable();
        queue.pool().close().await;
        let defaults = Defaults {
            database: "",
            ..Defaults::default()
        };
        let config = Config::from_lookup(&Environment::Test, &defaults, |_| None).unwrap();
        let mut ctx = AppContext::new(Environment::Test, (), config);
        ctx.queue_provider = Some(Arc::new(queue));

        let ready = ctx.health_checks.answer(built_in(&ctx, false)).await;
        assert_eq!(ready.failed, ["queue"]);

        let startup = ctx.health_checks.startup_answer(built_in(&ctx, true)).await;
        assert!(startup.ok, "{startup:?}");
    }
}

// The builder methods, under every feature set: the tests in `tests` need
// `axa_db = "none"`, and the mutation run in CI uses `--all-features`.
#[cfg(test)]
mod builder_tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn migrated_waits_while_a_migration_is_pending() {
        let pending =
            Checks::new().migrations(|| async { Ok::<_, String>(vec!["0002_add".to_string()]) });
        let waited = tokio::time::timeout(Duration::from_secs(60), pending.migrated()).await;
        assert!(
            waited.is_err(),
            "migrated() returned with a migration pending"
        );
        let done = Checks::new().migrations(|| async { Ok::<_, String>(Vec::new()) });
        tokio::time::timeout(Duration::from_secs(1), done.migrated())
            .await
            .expect("migrated() waits with none pending");
    }

    #[tokio::test(start_paused = true)]
    async fn a_check_slower_than_its_time_limit_fails() {
        let checks = Checks::new()
            .add("slow", || async {
                tokio::time::sleep(Duration::from_secs(1)).await;
                Ok::<_, String>(())
            })
            .time_limit(Duration::from_millis(50));
        assert_eq!(checks.answer(Vec::new()).await.failed, ["slow"]);
        // Under the default limit of two seconds the same check passes.
        let unlimited = Checks::new().add("slow", || async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            Ok::<_, String>(())
        });
        let answer = unlimited.answer(Vec::new()).await;
        assert!(answer.ok, "{answer:?}");
    }
}
