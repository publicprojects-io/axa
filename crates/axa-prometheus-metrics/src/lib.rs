//! Prometheus text exposition.
//!
//! A service keeps its own [`Registry`] and domain counters, and uses this
//! crate to serve them at a scrape path.
//!
//! ```
//! use axa_prometheus_metrics::{IntCounter, Opts, Registry, render};
//!
//! let registry = Registry::new();
//! let jobs = IntCounter::with_opts(Opts::new("jobs_total", "Jobs run.")).unwrap();
//! registry.register(Box::new(jobs.clone())).unwrap();
//! jobs.inc();
//! assert!(render(&registry).contains("jobs_total 1"));
//! ```
//!
//! Mount [`DEFAULT_PATH`] at the root, outside `/api`, and keep it public so a
//! scraper needs no bearer token. Metric names and labels are then readable by
//! anyone who can reach the port, so they must never carry personal data.
//!
//! [`RequestMetrics`] measures every request by its route template, never its path:
//!
//! ```
//! use axa_prometheus_metrics::{Registry, RequestMetrics, record};
//! use axum::{Router, middleware::from_fn_with_state, routing::get};
//!
//! let registry = Registry::new();
//! let metrics = RequestMetrics::register(&registry).unwrap();
//! let router: Router = Router::new()
//!     .route("/places/{id}", get(|| async { "ok" }))
//!     .layer(from_fn_with_state(metrics, record));
//! # let _ = router;
//! ```
//!
//! Add the layer to the router before `axa::middleware::apply`, so that it sits inside
//! routing and sees the route template.
//!
//! The `tokio` feature adds [`runtime::TokioMetrics`]: the Tokio runtime's workers, queue,
//! and busy time, and the polls of each task a service names.

#[cfg(feature = "tokio")]
pub mod runtime;

use axum::{
    extract::{MatchedPath, Request, State},
    http::{Method, StatusCode, header::CONTENT_TYPE as CONTENT_TYPE_HEADER},
    middleware::Next,
    response::{IntoResponse, Response},
};
pub use prometheus::{
    Counter, CounterVec, Gauge, GaugeVec, Histogram, HistogramOpts, HistogramVec, IntCounter,
    IntCounterVec, IntGauge, IntGaugeVec, Opts, Registry,
};
use prometheus::{
    Encoder, TextEncoder,
    core::{Collector, Desc},
    proto::MetricFamily,
};
use std::{
    sync::{Arc, Mutex, PoisonError},
    time::Instant,
};

/// The route label for a request that matched no route, so that a scanner's paths
/// share one label rather than making one each.
pub const UNMATCHED: &str = "unmatched";

/// Request durations, by method, route template, and status code.
#[derive(Clone, Debug)]
pub struct RequestMetrics {
    duration: HistogramVec,
}

impl RequestMetrics {
    /// Make the histogram `http_server_request_duration_seconds` in `registry`, labelled
    /// `method`, `route`, and `status`. Its `_count` is the number of requests.
    ///
    /// # Errors
    ///
    /// Fails when `registry` already holds a metric of that name.
    pub fn register(registry: &Registry) -> prometheus::Result<Self> {
        let duration = HistogramVec::new(
            HistogramOpts::new(
                "http_server_request_duration_seconds",
                "How long requests took to answer, by method, route template, and status.",
            ),
            &["method", "route", "status"],
        )?;
        registry.register(Box::new(duration.clone()))?;
        Ok(Self { duration })
    }
}

/// A request being timed, which records it once: with its status when it is answered, or
/// else when this is dropped, as `cancelled` or `panic`.
struct Recording {
    metrics: RequestMetrics,
    method: &'static str,
    route: String,
    started: Instant,
    done: bool,
}

impl Recording {
    fn record(&mut self, status: &str) {
        self.done = true;
        self.metrics
            .duration
            .with_label_values(&[self.method, &self.route, status])
            .observe(self.started.elapsed().as_secs_f64());
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        if !self.done {
            self.record(if std::thread::panicking() {
                "panic"
            } else {
                "cancelled"
            });
        }
    }
}

/// A method's label: one of the standard methods, or `other`, so that a client cannot
/// make a label by sending a method of its own.
fn method_label(method: &Method) -> &'static str {
    match *method {
        Method::GET => "GET",
        Method::HEAD => "HEAD",
        Method::POST => "POST",
        Method::PUT => "PUT",
        Method::PATCH => "PATCH",
        Method::DELETE => "DELETE",
        Method::OPTIONS => "OPTIONS",
        _ => "other",
    }
}

/// Record how long each request took, for `axum::middleware::from_fn_with_state`. The
/// route is the template the request matched, or [`UNMATCHED`]. A request that had no
/// answer here is recorded too, with a status of `cancelled`, as when its client hung up or
/// an outer timeout cut it off, or `panic`: leave them out, and an outage looks healthy.
pub async fn record(
    State(metrics): State<RequestMetrics>,
    request: Request,
    next: Next,
) -> Response {
    let method = method_label(request.method());
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map_or_else(|| UNMATCHED.to_string(), |route| route.as_str().to_string());
    let mut recording = Recording {
        metrics,
        method,
        route,
        started: Instant::now(),
        done: false,
    };
    let response = next.run(request).await;
    recording.record(response.status().as_str());
    response
}

/// The Prometheus text exposition media type.
pub const CONTENT_TYPE: &str = "text/plain; version=0.0.4";

/// The scrape path the family's services use.
pub const DEFAULT_PATH: &str = "/metrics.prom";

/// Render every metric in `registry`.
///
/// Encoding failure gives a comment line rather than a panic, because a bad
/// metric must not take a scrape or a service down with it.
#[must_use]
pub fn render(registry: &Registry) -> String {
    let mut buffer = Vec::new();
    if let Err(error) = TextEncoder::new().encode(&registry.gather(), &mut buffer) {
        return format!("# metrics encoding failed: {error}\n");
    }
    String::from_utf8(buffer).unwrap_or_default()
}

/// A `200` carrying rendered metrics with the exposition media type.
#[must_use]
pub fn response(body: String) -> Response {
    (StatusCode::OK, [(CONTENT_TYPE_HEADER, CONTENT_TYPE)], body).into_response()
}

/// Render `registry` as a scrape response.
#[must_use]
pub fn scrape(registry: &Registry) -> Response {
    response(render(registry))
}

/// Snapshot of live HTTP connections and saturation waits, sampled on each Prometheus
/// scrape by [`ConnectionMetrics`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectionSnapshot {
    /// Connections currently open.
    pub open: usize,
    /// Cumulative number of times the accept loop waited at `max_connections`.
    pub limit_waits: u64,
}

/// Pull-based Prometheus collector for HTTP connection saturation, read live at each
/// scrape without background polling tasks.
///
/// | Metric | Type | What it is |
/// |---|---|---|
/// | `axa_http_connections_open` | gauge | Open HTTP connections |
/// | `axa_http_connection_limit_waits_total` | counter | Times the accept loop waited at `max_connections` |
#[derive(Clone)]
pub struct ConnectionMetrics {
    inner: Arc<ConnectionMetricsInner>,
}

struct ConnectionMetricsInner {
    snapshot: Box<dyn Fn() -> ConnectionSnapshot + Send + Sync>,
    reported_waits: Mutex<u64>,
    open: IntGauge,
    limit_waits: IntCounter,
}

impl std::fmt::Debug for ConnectionMetrics {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectionMetrics").finish_non_exhaustive()
    }
}

impl ConnectionMetrics {
    /// Register HTTP connection saturation metrics in `registry`, sampling `snapshot` on
    /// every scrape.
    ///
    /// # Errors
    ///
    /// Fails when `registry` already holds a metric of one of these names.
    pub fn register(
        registry: &Registry,
        snapshot: impl Fn() -> ConnectionSnapshot + Send + Sync + 'static,
    ) -> prometheus::Result<Self> {
        let open = IntGauge::with_opts(Opts::new(
            "axa_http_connections_open",
            "HTTP connections currently open in this process.",
        ))?;
        let limit_waits = IntCounter::with_opts(Opts::new(
            "axa_http_connection_limit_waits_total",
            "Cumulative times the accept loop waited at max_connections.",
        ))?;
        let collector = Self {
            inner: Arc::new(ConnectionMetricsInner {
                snapshot: Box::new(snapshot),
                reported_waits: Mutex::new(0),
                open,
                limit_waits,
            }),
        };
        registry.register(Box::new(collector.clone()))?;
        Ok(collector)
    }
}

impl Collector for ConnectionMetrics {
    fn desc(&self) -> Vec<&Desc> {
        let mut descs = self.inner.open.desc();
        descs.extend(self.inner.limit_waits.desc());
        descs
    }

    fn collect(&self) -> Vec<MetricFamily> {
        let snap = (self.inner.snapshot)();
        self.inner
            .open
            .set(i64::try_from(snap.open).unwrap_or(i64::MAX));
        let mut reported = self
            .inner
            .reported_waits
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(delta) = snap.limit_waits.checked_sub(*reported)
            && delta > 0
        {
            self.inner.limit_waits.inc_by(delta);
            *reported = snap.limit_waits;
        }
        drop(reported);
        let mut families = self.inner.open.collect();
        families.extend(self.inner.limit_waits.collect());
        families
    }
}

/// Snapshot of a database connection pool, sampled on each Prometheus scrape by
/// [`PoolMetrics`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolSnapshot {
    /// Total connections currently held by the pool (active + idle).
    pub size: usize,
    /// Idle connections ready to be acquired without opening a new connection.
    pub idle: usize,
    /// Configured upper bound on pool size, if known.
    pub max: Option<usize>,
}

/// Pull-based Prometheus collector for database pool saturation, read live at each
/// scrape without wrapping the underlying pool handle.
///
/// | Metric | Type | What it is |
/// |---|---|---|
/// | `axa_db_pool_connections{pool,state="active"\|"idle"}` | gauge | Active and idle connections in the pool |
/// | `axa_db_pool_max_connections{pool}` | gauge | Configured maximum pool size, when known |
#[derive(Clone)]
pub struct PoolMetrics {
    inner: Arc<PoolMetricsInner>,
}

struct PoolMetricsInner {
    pool_name: String,
    snapshot: Box<dyn Fn() -> PoolSnapshot + Send + Sync>,
    connections: IntGaugeVec,
    max_connections: IntGauge,
}

impl std::fmt::Debug for PoolMetrics {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PoolMetrics")
            .field("pool_name", &self.inner.pool_name)
            .finish_non_exhaustive()
    }
}

impl PoolMetrics {
    /// Register database pool saturation gauges for `pool_name` in `registry`, sampling
    /// `snapshot` on every scrape. Several pools, such as a primary and a replica, share
    /// one registry, each under its own `pool` label.
    ///
    /// # Errors
    ///
    /// Fails when `registry` already holds the metrics of a pool of this name, or metrics
    /// of one of these names with other labels.
    pub fn register(
        registry: &Registry,
        pool_name: impl Into<String>,
        snapshot: impl Fn() -> PoolSnapshot + Send + Sync + 'static,
    ) -> prometheus::Result<Self> {
        let pool_name = pool_name.into();
        // `pool` is a constant label, which is what lets a registry tell one pool's
        // collector from another's.
        let connections = IntGaugeVec::new(
            Opts::new(
                "axa_db_pool_connections",
                "Database pool connections by pool name and state (active or idle).",
            )
            .const_label("pool", &pool_name),
            &["state"],
        )?;
        let max_connections = IntGauge::with_opts(
            Opts::new(
                "axa_db_pool_max_connections",
                "Configured maximum connections for the database pool.",
            )
            .const_label("pool", &pool_name),
        )?;
        let collector = Self {
            inner: Arc::new(PoolMetricsInner {
                pool_name,
                snapshot: Box::new(snapshot),
                connections,
                max_connections,
            }),
        };
        registry.register(Box::new(collector.clone()))?;
        Ok(collector)
    }
}

impl Collector for PoolMetrics {
    fn desc(&self) -> Vec<&Desc> {
        let mut descs = self.inner.connections.desc();
        descs.extend(self.inner.max_connections.desc());
        descs
    }

    fn collect(&self) -> Vec<MetricFamily> {
        let snap = (self.inner.snapshot)();
        let active = snap.size.checked_sub(snap.idle).unwrap_or(0);
        self.inner
            .connections
            .with_label_values(&["active"])
            .set(i64::try_from(active).unwrap_or(i64::MAX));
        self.inner
            .connections
            .with_label_values(&["idle"])
            .set(i64::try_from(snap.idle).unwrap_or(i64::MAX));
        let mut families = self.inner.connections.collect();
        if let Some(max) = snap.max {
            self.inner
                .max_connections
                .set(i64::try_from(max).unwrap_or(i64::MAX));
            families.extend(self.inner.max_connections.collect());
        }
        families
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, body::Body, http::Request, routing::get};
    use tower::ServiceExt;

    fn registry() -> (Registry, IntCounter) {
        let registry = Registry::new();
        let counter = IntCounter::with_opts(Opts::new("jobs_total", "Jobs run.")).unwrap();
        registry.register(Box::new(counter.clone())).unwrap();
        (registry, counter)
    }

    async fn call(router: &Router, method: &str, path: &str) {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .body(Body::empty())
            .unwrap();
        let _ = router.clone().oneshot(request).await.unwrap();
    }

    #[tokio::test]
    async fn requests_are_measured_by_route_template_not_path() {
        let registry = Registry::new();
        let metrics = RequestMetrics::register(&registry).unwrap();
        let router = Router::new()
            .route("/places/{id}", get(|| async { "ok" }))
            .layer(axum::middleware::from_fn_with_state(metrics, record));
        call(&router, "GET", "/places/1").await;
        call(&router, "GET", "/places/2").await;
        call(&router, "GET", "/wp-admin/one").await;
        call(&router, "GET", "/wp-admin/two").await;
        call(&router, "BREW", "/places/3").await;
        let text = render(&registry);
        let count = |labels: &str| {
            let line = format!("http_server_request_duration_seconds_count{{{labels}}}");
            text.lines()
                .find(|row| row.starts_with(&line))
                .unwrap_or_else(|| panic!("no {line} in\n{text}"))
                .rsplit(' ')
                .next()
                .unwrap()
                .to_string()
        };
        assert_eq!(
            count(r#"method="GET",route="/places/{id}",status="200""#),
            "2"
        );
        // A scanner's paths share one label.
        assert_eq!(count(r#"method="GET",route="unmatched",status="404""#), "2");
        // So does a method a client made up.
        assert_eq!(
            count(r#"method="other",route="/places/{id}",status="405""#),
            "1"
        );
        assert!(!text.contains("wp-admin"), "{text}");
        assert!(!text.contains("/places/1"), "{text}");
    }

    #[test]
    fn two_pools_share_the_metric_names_under_their_own_labels() {
        let registry = Registry::new();
        for (name, size) in [("primary", 4), ("replica", 2)] {
            PoolMetrics::register(&registry, name, move || PoolSnapshot {
                size,
                idle: 1,
                max: Some(10),
            })
            .unwrap();
        }
        let text = render(&registry);
        for line in [
            r#"axa_db_pool_connections{pool="primary",state="active"} 3"#,
            r#"axa_db_pool_connections{pool="replica",state="active"} 1"#,
            r#"axa_db_pool_connections{pool="replica",state="idle"} 1"#,
            r#"axa_db_pool_max_connections{pool="primary"} 10"#,
            r#"axa_db_pool_max_connections{pool="replica"} 10"#,
        ] {
            assert!(text.contains(line), "no {line} in\n{text}");
        }
        // One name twice is still refused.
        let again = PoolMetrics::register(&registry, "primary", || PoolSnapshot {
            size: 0,
            idle: 0,
            max: None,
        });
        assert!(again.is_err());
    }

    #[tokio::test]
    async fn a_request_with_no_answer_is_counted_too() {
        let registry = Registry::new();
        let metrics = RequestMetrics::register(&registry).unwrap();
        let router = Router::new()
            .route("/slow", get(std::future::pending::<&'static str>))
            .route(
                "/panics",
                get(|| async {
                    assert!(std::hint::black_box(false), "no");
                    "ok"
                }),
            )
            .layer(axum::middleware::from_fn_with_state(metrics, record));
        // As an outer timeout, or a client that hangs up, drops it.
        let slow = call(&router, "GET", "/slow");
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), slow)
                .await
                .is_err()
        );
        let panics = router.clone();
        let panicked = tokio::spawn(async move { call(&panics, "GET", "/panics").await }).await;
        assert!(panicked.is_err());
        let text = render(&registry);
        for (route, status) in [("/slow", "cancelled"), ("/panics", "panic")] {
            let line = format!(
                "http_server_request_duration_seconds_count{{method=\"GET\",route=\"{route}\",status=\"{status}\"}} 1"
            );
            assert!(text.contains(&line), "no {line} in\n{text}");
        }
    }

    #[tokio::test]
    async fn each_standard_method_is_its_own_label() {
        let registry = Registry::new();
        let metrics = RequestMetrics::register(&registry).unwrap();
        let router = Router::new()
            .route("/", axum::routing::any(|| async { "ok" }))
            .layer(axum::middleware::from_fn_with_state(metrics, record));
        let methods = ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"];
        for method in methods {
            call(&router, method, "/").await;
        }
        call(&router, "TRACE", "/").await;
        let text = render(&registry);
        for method in methods.into_iter().chain(["other"]) {
            let line = format!(
                "http_server_request_duration_seconds_count{{method=\"{method}\",route=\"/\",status=\"200\"}} 1"
            );
            assert!(text.contains(&line), "no {line} in\n{text}");
        }
    }

    #[test]
    fn registering_twice_in_one_registry_fails() {
        let registry = Registry::new();
        assert!(RequestMetrics::register(&registry).is_ok());
        assert!(RequestMetrics::register(&registry).is_err());
    }

    #[test]
    fn an_empty_registry_renders_nothing() {
        assert_eq!(render(&Registry::new()), "");
    }

    #[test]
    fn counters_render_in_the_exposition_format() {
        let (registry, counter) = registry();
        counter.inc_by(3);
        let text = render(&registry);
        assert!(text.contains("# HELP jobs_total Jobs run."), "{text}");
        assert!(text.contains("# TYPE jobs_total counter"), "{text}");
        assert!(text.contains("jobs_total 3"), "{text}");
    }

    #[test]
    fn labelled_counters_keep_their_labels() {
        let registry = Registry::new();
        let counter = IntCounterVec::new(Opts::new("hits_total", "Hits."), &["route"]).unwrap();
        registry.register(Box::new(counter.clone())).unwrap();
        counter.with_label_values(&["home"]).inc();
        assert!(render(&registry).contains("hits_total{route=\"home\"} 1"));
    }

    #[tokio::test]
    async fn the_response_uses_the_exposition_media_type() {
        let response = response("x 1\n".to_string());
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[CONTENT_TYPE_HEADER], CONTENT_TYPE);
    }

    #[tokio::test]
    async fn a_live_scrape_reflects_later_increments() {
        let (registry, counter) = registry();
        let app = Router::new().route(
            DEFAULT_PATH,
            get(move || {
                let registry = registry.clone();
                async move { scrape(&registry) }
            }),
        );
        counter.inc();
        let request = Request::builder()
            .uri(DEFAULT_PATH)
            .body(Body::empty())
            .unwrap();
        let response = app.oneshot(request).await.unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&bytes).contains("jobs_total 1"));
    }

    #[test]
    fn connection_and_pool_metrics_sample_live_on_every_scrape() {
        use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

        let registry = Registry::new();
        let open = Arc::new(AtomicUsize::new(3));
        let waits = Arc::new(AtomicU64::new(1));
        let conn_metrics = ConnectionMetrics::register(&registry, {
            let open = Arc::clone(&open);
            let waits = Arc::clone(&waits);
            move || ConnectionSnapshot {
                open: open.load(Ordering::Relaxed),
                limit_waits: waits.load(Ordering::Relaxed),
            }
        })
        .unwrap();
        assert!(format!("{conn_metrics:?}").contains("ConnectionMetrics"));

        let size = Arc::new(AtomicUsize::new(8));
        let idle = Arc::new(AtomicUsize::new(5));
        let pool_metrics = PoolMetrics::register(&registry, "postgres_sqlx", {
            let size = Arc::clone(&size);
            let idle = Arc::clone(&idle);
            move || PoolSnapshot {
                size: size.load(Ordering::Relaxed),
                idle: idle.load(Ordering::Relaxed),
                max: Some(10),
            }
        })
        .unwrap();
        assert!(format!("{pool_metrics:?}").contains("postgres_sqlx"));

        let first = render(&registry);
        assert!(first.contains("axa_http_connections_open 3"), "{first}");
        assert!(
            first.contains("axa_http_connection_limit_waits_total 1"),
            "{first}"
        );
        assert!(
            first.contains(r#"axa_db_pool_connections{pool="postgres_sqlx",state="active"} 3"#),
            "{first}"
        );
        assert!(
            first.contains(r#"axa_db_pool_connections{pool="postgres_sqlx",state="idle"} 5"#),
            "{first}"
        );
        assert!(
            first.contains(r#"axa_db_pool_max_connections{pool="postgres_sqlx"} 10"#),
            "{first}"
        );

        open.store(7, Ordering::Relaxed);
        waits.store(4, Ordering::Relaxed);
        size.store(10, Ordering::Relaxed);
        idle.store(2, Ordering::Relaxed);
        let second = render(&registry);
        assert!(second.contains("axa_http_connections_open 7"), "{second}");
        assert!(
            second.contains("axa_http_connection_limit_waits_total 4"),
            "{second}"
        );
        assert!(
            second.contains(r#"axa_db_pool_connections{pool="postgres_sqlx",state="active"} 8"#),
            "{second}"
        );
        assert!(
            second.contains(r#"axa_db_pool_connections{pool="postgres_sqlx",state="idle"} 2"#),
            "{second}"
        );
    }
}
