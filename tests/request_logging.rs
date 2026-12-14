#![allow(
    clippy::unwrap_used,
    reason = "RCA-SCOPE-4: tests may unwrap, expect and index"
)]
//! Logging from the standard middleware stack.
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
    let captured = Captured::default();
    let writer = captured.clone();
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .init();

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
    let refusing: Vec<&str> = logs
        .lines()
        .filter(|line| line.contains("inside the refusing route"))
        .collect();
    assert_eq!(refusing.len(), 3, "{logs}");
    assert!(refusing[0].contains("method=_OTHER"), "{}", refusing[0]);
    assert!(refusing[1].contains("method=_OTHER"), "{}", refusing[1]);
    assert!(refusing[2].contains("method=GET"), "{}", refusing[2]);
    let warnings: Vec<&str> = logs
        .lines()
        .filter(|line| line.contains("a plain-text 400 Bad Request answer on"))
        .collect();
    assert_eq!(warnings.len(), 2, "{logs}");
    assert!(
        warnings[0].contains("on _OTHER /refuses"),
        "{}",
        warnings[0]
    );
    assert!(warnings[1].contains("on GET /refuses"), "{}", warnings[1]);
    let tenant = logs
        .lines()
        .find(|line| line.contains("inside the tenant route"))
        .expect("the tenant route's line");
    assert!(tenant.contains("method=_OTHER"), "{tenant}");
    assert!(!logs.contains("PURGE") && !logs.contains("FROB"), "{logs}");
}
