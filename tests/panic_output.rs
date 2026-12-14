#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "RCA-SCOPE-4: tests may unwrap, expect and index"
)]
//! Where a handler's panic is written, as a process sees it (MID-6).
//!
//! Axa catches the panic and logs `handler_panicked` without its text, but it installs
//! no panic hook: the process's hook, Rust's default unless the service sets its own,
//! has already written the text to stderr. So the case runs in a child, the parent
//! starting this same binary again with [`ROLE`] set and its stdout and stderr piped
//! apart, as a container runtime collects them.

use std::process::{Command, Stdio};

use axa::{config::Http, middleware};
use axum::{Router, body::Body, http::Request, routing::get};
use tower::ServiceExt;

/// Being set makes a process the child that panics.
const ROLE: &str = "AXA_PANIC_OUTPUT_TEST_ROLE";
/// A value a handler might hold, such as a patient's identifier, in a panic's text.
const MARKER: &str = "synthetic-marker-4b1d";
/// The request id the child sends, so its lines can be told apart.
const REQUEST_ID: &str = "panic-output";

/// The standard stack with compression and timeouts off, so its answer is read as is.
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

/// In the child: log to stdout, send one request to a handler that panics with
/// [`MARKER`], and print what came back on one line.
fn panic_in_a_handler() {
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_ansi(false)
        .with_writer(std::io::stdout)
        .init();
    let router = Router::new().route(
        "/panics",
        get(|| async {
            panic!("could not read {MARKER}");
            #[expect(
                unreachable_code,
                reason = "the handler never returns, as the test wants"
            )]
            "never"
        }),
    );
    let app = middleware::apply(router, &config()).unwrap();
    let request = Request::builder()
        .uri("/panics")
        .header("x-request-id", REQUEST_ID)
        .body(Body::empty())
        .unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let response = runtime.block_on(app.oneshot(request)).unwrap();
    let status = response.status().as_u16();
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("none")
            .to_string()
    };
    let (request_id, nosniff) = (header("x-request-id"), header("x-content-type-options"));
    let body = runtime
        .block_on(axum::body::to_bytes(response.into_body(), usize::MAX))
        .unwrap();
    let body = String::from_utf8_lossy(&body);
    println!("answer: status={status} request_id={request_id} nosniff={nosniff} body={body}");
}

#[test]
fn a_panic_is_kept_out_of_the_answer_and_the_log_but_not_out_of_stderr() {
    if std::env::var_os(ROLE).is_some() {
        panic_in_a_handler();
        return;
    }
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "a_panic_is_kept_out_of_the_answer_and_the_log_but_not_out_of_stderr",
            "--exact",
            "--nocapture",
        ])
        .env(ROLE, "child")
        .env_remove("RUST_LOG")
        .env_remove("RUST_BACKTRACE")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert!(output.status.success(), "the child failed: {output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    // The answer is any internal failure's, with the request id and the security headers.
    let answer = stdout
        .lines()
        .find(|line| line.starts_with("answer: "))
        .unwrap_or_else(|| panic!("the child answered nothing: {stdout}"));
    assert!(answer.contains("status=500"), "{answer}");
    assert!(
        answer.contains(&format!("request_id={REQUEST_ID}")),
        "{answer}"
    );
    assert!(answer.contains("nosniff=nosniff"), "{answer}");
    // The log has an error for it, with the request id.
    let logged = stdout
        .lines()
        .find(|line| line.contains("handler_panicked"))
        .unwrap_or_else(|| panic!("no handler_panicked line: {stdout}"));
    assert!(logged.contains("ERROR"), "{logged}");
    assert!(
        logged.contains(&format!("request_id={REQUEST_ID}")),
        "{logged}"
    );
    // Neither the answer nor the log quotes the panic.
    assert!(!stdout.contains(MARKER), "{stdout}");
    // The process's panic hook does: here Rust's default, as Axa installs none. A service
    // that must keep such text out of every log sets its own hook (MID-6).
    assert!(stderr.contains(MARKER), "{stderr}");
    assert!(stderr.contains("panicked at"), "{stderr}");
}
