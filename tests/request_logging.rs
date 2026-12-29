#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "RCA-SCOPE-4: tests may unwrap, expect and index"
)]
//! Logging from the standard middleware stack, listeners and background jobs.
//!
//! This has its own test binary, so its own process. `tracing` caches per
//! process whether each log site is enabled, so a parallel test reaching these
//! sites first, with no subscriber, would turn them off here.

use std::sync::{Arc, Mutex};

use axa::{config::Http, middleware};
use axum::{Router, body::Body, http::Request, routing::get};
use tower::ServiceExt;

/// A writer the test can read back.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn log_lines_carry_the_request_id_and_not_the_query() {
    for level in [tracing::Level::WARN, tracing::Level::ERROR] {
        errors_keep_request_fields(level).await;
    }
    let captured = Captured::default();
    let writer = captured.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let router = Router::new()
        .route(
            "/",
            get(|| async {
                tracing::info!("inside the handler");
                "ok"
            }),
        )
        .route(
            "/unsubscribe/{token}",
            get(|| async {
                tracing::info!("inside the token route");
                "ok"
            }),
        );
    let router = router.route(
        "/panics",
        get(|| async {
            panic!("the secret is hunter2");
            #[expect(
                unreachable_code,
                reason = "the handler never returns, as the test wants"
            )]
            "never"
        }),
    );
    // A route answering every method with plain text, which the stack replaces and warns
    // of (ERR-22), recording each method its handler saw.
    let seen = Arc::new(Mutex::new(Vec::new()));
    let router = router.route("/refuses", refusing_route(Arc::clone(&seen)));
    let config = config();
    let request = Request::builder()
        .uri("/?email=alice@example.org")
        .header("x-request-id", "trace-me")
        .body(Body::empty())
        .unwrap();
    let app = middleware::apply(router, &config).unwrap();
    app.clone().oneshot(request).await.unwrap();
    let token = Request::builder()
        .uri("/unsubscribe/secret-token")
        .body(Body::empty())
        .unwrap();
    app.clone().oneshot(token).await.unwrap();
    let unknown = Request::builder()
        .uri("/person/alice@example.net")
        .body(Body::empty())
        .unwrap();
    app.clone().oneshot(unknown).await.unwrap();
    let panics = Request::builder()
        .uri("/panics")
        .header("x-request-id", "panicking")
        .body(Body::empty())
        .unwrap();
    app.clone().oneshot(panics).await.unwrap();
    send_made_up_methods(&app, &config).await;

    let logs = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
    let line = logs
        .lines()
        .find(|line| line.contains("inside the handler"))
        .expect("the handler's line");
    assert!(line.contains("request_id=trace-me"), "{line}");
    assert!(line.contains("path=/"), "{line}");
    assert!(!logs.contains("alice"), "{logs}");
    let line = logs
        .lines()
        .find(|line| line.contains("inside the token route"))
        .expect("the token route's line");
    assert!(line.contains("path=/unsubscribe/{token}"), "{line}");
    assert!(!logs.contains("secret-token"), "{logs}");
    assert!(logs.contains("path=unmatched"), "{logs}");
    // A panic is an error with the request's id, and its text stays out.
    let line = logs
        .lines()
        .find(|line| line.contains("handler_panicked"))
        .expect("the panic's line");
    assert!(line.contains("ERROR"), "{line}");
    assert!(line.contains("request_id=panicking"), "{line}");
    assert!(!logs.contains("hunter2"), "{logs}");
    the_methods_are_bounded(&logs, &seen.lock().unwrap());
    // Each finished request is logged at info, so it appears in production.
    assert!(logs.contains("finished processing request"), "{logs}");
}

async fn errors_keep_request_fields(level: tracing::Level) {
    let captured = Captured::default();
    let writer = captured.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(level)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    let router = Router::new().route(
        "/items/{id}",
        get(|| async {
            tracing::error!("item failed");
        }),
    );
    let request = Request::builder()
        .uri("/items/private")
        .header("x-request-id", "failed-item")
        .body(Body::empty())
        .unwrap();
    middleware::apply(router, &config())
        .unwrap()
        .oneshot(request)
        .await
        .unwrap();
    let logs = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
    let line = logs
        .lines()
        .find(|line| line.contains("item failed"))
        .unwrap();
    for field in ["request_id=failed-item", "path=/items/{id}", "method=GET"] {
        assert!(line.contains(field), "{level}: {line}");
    }
    assert!(!logs.contains("private"));
    assert!(!logs.contains("finished processing request"));
}

/// The standard stack with compression and timeouts off.
fn config() -> Http {
    Http {
        body_limit: 1_000,
        compression: false,
        timeout_seconds: 0,
        timeout_overrides: Vec::new(),
        cross_site_paths: Vec::new(),
        cors_origins: Vec::new(),
        hsts: false,
        hsts_max_age: 0,
        csp: None,
        permissions_policy: None,
        log_tenant: false,
        trusted_proxies: Vec::new(),
    }
}

/// A route answering every method with plain text, which the stack replaces and warns
/// of (ERR-22), recording each method its handler saw in `seen`.
fn refusing_route(seen: Arc<Mutex<Vec<String>>>) -> axum::routing::MethodRouter {
    axum::routing::any(move |method: axum::http::Method| async move {
        tracing::info!("inside the refusing route");
        seen.lock().unwrap().push(method.to_string());
        (axum::http::StatusCode::BAD_REQUEST, "no")
    })
}

/// Send two made-up methods and `GET` to `/refuses`, and a made-up one through a stack
/// whose span has a `tenant` field.
async fn send_made_up_methods(app: &Router, config: &Http) {
    for method in ["PURGE", "FROB", "GET"] {
        let request = Request::builder()
            .method(method)
            .uri("/refuses")
            .body(Body::empty())
            .unwrap();
        app.clone().oneshot(request).await.unwrap();
    }
    // The span with a `tenant` field names the method the same way.
    let tenant_router = Router::new().route(
        "/tenant-refuses",
        axum::routing::any(|| async {
            tracing::info!("inside the tenant route");
            "ok"
        }),
    );
    let tenant_app = middleware::apply(
        tenant_router,
        &Http {
            log_tenant: true,
            ..config.clone()
        },
    )
    .unwrap();
    let request = Request::builder()
        .method("PURGE")
        .uri("/tenant-refuses")
        .body(Body::empty())
        .unwrap();
    tenant_app.oneshot(request).await.unwrap();
}

/// A method outside the nine standard ones is logged as `_OTHER`, in both spans and in
/// the warning, so two made-up methods make one warning, and neither is written. The
/// handler still saw each as sent (MID-10, ERR-22).
fn the_methods_are_bounded(logs: &str, seen: &[String]) {
    assert_eq!(seen, ["PURGE", "FROB", "GET"]);
    // The method each of the handler's lines was logged under.
    let logged: Vec<&str> = logs
        .lines()
        .filter(|line| line.contains("inside the refusing route"))
        .filter_map(|line| line.split("method=").nth(1)?.split_whitespace().next())
        .collect();
    assert_eq!(logged, ["_OTHER", "_OTHER", "GET"], "{logs}");
    // What each warning names, one for the two made-up methods and one for `GET`.
    let warned: Vec<&str> = logs
        .lines()
        .filter_map(|line| line.split("a plain-text 400 Bad Request answer on ").nth(1))
        .filter_map(|rest| rest.split(" was sent").next())
        .collect();
    assert_eq!(warned, ["_OTHER /refuses", "GET /refuses"], "{logs}");
    let tenant = logs
        .lines()
        .find(|line| line.contains("inside the tenant route"))
        .expect("the tenant route's line");
    assert!(tenant.contains("method=_OTHER"), "{tenant}");
    assert!(!logs.contains("PURGE") && !logs.contains("FROB"), "{logs}");
}

#[cfg(axa_db = "none")]
mod jobs {
    use super::{Arc, Captured};
    use async_trait::async_trait;
    use axa::{
        AppContext, Result,
        worker::{BackgroundWorker, WorkerMode},
    };
    use std::{
        sync::atomic::{AtomicUsize, Ordering},
        time::Duration,
    };

    struct TimedWorker<const SECONDS: u64>;
    static STARTED: AtomicUsize = AtomicUsize::new(0);
    static FINISHED: AtomicUsize = AtomicUsize::new(0);

    #[async_trait]
    impl<const SECONDS: u64> BackgroundWorker<bool> for TimedWorker<SECONDS> {
        fn build(_: &AppContext) -> Self {
            Self
        }

        fn timeout() -> Option<Duration> {
            Some(Duration::from_secs(SECONDS))
        }

        async fn perform(&self, crash: bool) -> Result<()> {
            assert!(!crash, "private job payload");
            STARTED.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_secs(5)).await;
            FINISHED.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[tokio::test(start_paused = true)]
    async fn async_jobs_time_only_the_run_and_log_panics() {
        let mut ctx = AppContext::for_test(()).unwrap();
        Arc::make_mut(&mut ctx.config).workers = WorkerMode::BackgroundAsync;
        let log = Captured::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);

        let delay = Duration::from_secs(10);
        let late = TimedWorker::<2>::perform_in(&ctx, false, delay)
            .await
            .unwrap();
        let fast = TimedWorker::<6>::perform_in(&ctx, false, delay)
            .await
            .unwrap();
        let zero = TimedWorker::<0>::perform_later(&ctx, false).await.unwrap();
        let crashed = TimedWorker::<2>::perform_later(&ctx, true).await.unwrap();
        tokio::time::sleep(Duration::from_secs(8)).await;
        assert_eq!(STARTED.load(Ordering::SeqCst), 1);
        assert_eq!(FINISHED.load(Ordering::SeqCst), 0);
        tokio::time::sleep(delay).await;
        assert_eq!(STARTED.load(Ordering::SeqCst), 3);
        assert_eq!(FINISHED.load(Ordering::SeqCst), 1);
        let logs = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        for (id, message) in [
            (late, "timed out after 2s"),
            (zero, "timed out after 0s"),
            (crashed, "background job panicked"),
        ] {
            assert!(
                logs.lines()
                    .any(|line| line.contains(&id) && line.contains(message)),
                "{logs}"
            );
        }
        assert!(!logs.contains(&fast));
        assert!(!logs.contains("private job payload"));
    }
}

#[cfg(feature = "queue")]
#[tokio::test]
async fn wrong_port_refusals_have_headers_and_a_request_log() {
    use std::time::Duration;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
    };

    let log = Captured::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    let router = Router::new()
        .route("/_health/live", get(|| async { "live" }))
        .route("/items/{id}", get(|| async { "data" }))
        .fallback(|| async { "custom fallback" });
    let one = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let two = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let main = one.local_addr().unwrap();
    let internal = two.local_addr().unwrap();
    let mut config = axa::AppContext::for_test(()).unwrap().config.server.clone();
    config.port = main.port();
    config.internal_port = Some(internal.port());
    config.binding = main.ip().to_string();
    config.shutdown_drain_seconds = 0;
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    drop((one, two));
    let server = tokio::spawn(async move {
        axa::server::run_until(Some(router), None, &config, async {
            let _ = stopped.await;
        })
        .await
    });
    for (address, path, id) in [
        (main, "/_health/live?check=private", "main"),
        (internal, "/items/private", "internal"),
        (internal, "/private", "fallback"),
    ] {
        let response = tokio::time::timeout(Duration::from_secs(5), async {
            let mut stream = loop {
                if let Ok(stream) = TcpStream::connect(address).await {
                    break stream;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            };
            let request = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nx-request-id: {id}!\r\nConnection: close\r\n\r\n");
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut received = String::new();
            stream.read_to_string(&mut received).await.unwrap();
            received.to_ascii_lowercase()
        }).await.unwrap();
        assert!(response.starts_with("http/1.1 404"), "{response}");
        for header in [
            format!("x-request-id: {id}").as_str(),
            "x-content-type-options: nosniff",
            "x-frame-options: deny",
            "referrer-policy: no-referrer",
            "cross-origin-opener-policy: same-origin",
            "cross-origin-resource-policy: same-origin",
        ] {
            assert!(response.lines().any(|line| line == header), "{response}");
        }
        let logs = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        assert!(
            logs.lines()
                .any(|line| line.contains("finished processing request")
                    && line.contains(&format!("request_id={id}"))
                    && line.contains("404")),
            "{logs}"
        );
        assert!(!logs.contains("private"), "{logs}");
    }
    stop.send(()).unwrap();
    server.await.unwrap().unwrap();
}
