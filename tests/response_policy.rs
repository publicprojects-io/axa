#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    reason = "RCA-SCOPE-4: tests may unwrap, expect and index"
)]
//! Private and public routes in one service, each group with its own response policy,
//! behind the standard stack. The service itself is the listing in
//! `help/security-checklist/index.md`, which `metadata_sync` holds to it.

mod service;

use axa::{config::Http, middleware};
use axum::{
    Router,
    body::{Body, to_bytes},
    extract::Request,
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use tower::ServiceExt;

const READER: &str = "https://reader.example";
const COOKIE: (&str, &str) = ("cookie", "session=synthetic");
const TOKEN: (&str, &str) = ("authorization", "Bearer synthetic");
const GZIP: (&str, &str) = ("accept-encoding", "gzip");
const OURS: (&str, &str) = ("origin", "https://clinic.example");

fn app() -> Router {
    let http = Http {
        body_limit: 1024,
        compression: true,
        timeout_seconds: 0,
        timeout_overrides: Vec::new(),
        cross_site_paths: Vec::new(),
        cors_origins: vec![READER.to_string()],
        hsts: false,
        hsts_max_age: 0,
        csp: None,
        permissions_policy: None,
        log_tenant: false,
        trusted_proxies: Vec::new(),
    };
    middleware::apply(service::routes(), &http).unwrap()
}

async fn send(method: &str, path: &str, headers: &[(&str, &str)]) -> Response {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header("host", "clinic.example");
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    app()
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

fn value<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).map(|value| value.to_str().unwrap())
}

/// Nothing may keep it, and nothing was made from its body.
fn assert_private(response: &Response, what: &str) {
    let headers = response.headers();
    assert_eq!(value(headers, "cache-control"), Some("no-store"), "{what}");
    assert!(!headers.contains_key(header::ETAG), "{what}");
    assert!(!headers.contains_key(header::CONTENT_ENCODING), "{what}");
}

async fn code(response: Response) -> String {
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let problem: serde_json::Value = serde_json::from_slice(&body).unwrap();
    problem["code"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn a_private_answer_and_a_guards_refusal_are_never_kept_tagged_or_compressed() {
    let read = send("GET", "/record", &[COOKIE, GZIP]).await;
    assert_eq!(read.status(), StatusCode::OK);
    assert!(!read.headers().contains_key(header::SET_COOKIE));
    assert_private(&read, "a read");

    let refused = send("GET", "/record", &[GZIP]).await;
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    assert_private(&refused, "a guard's refusal");

    // It looks like a public path, and is in the private group.
    let drafts = send("GET", "/leaflets/drafts", &[COOKIE, GZIP]).await;
    assert_eq!(drafts.status(), StatusCode::OK);
    assert_private(&drafts, "a private path that looks public");
}

#[tokio::test]
async fn a_public_answer_is_kept_and_its_304_says_the_same() {
    let origin = ("origin", READER);
    let first = send("GET", "/leaflets/1", &[GZIP, origin]).await;
    assert_eq!(first.status(), StatusCode::OK);
    let headers = first.headers();
    assert_eq!(value(headers, "cache-control"), Some("public, max-age=60"));
    assert_eq!(value(headers, "content-encoding"), Some("gzip"));
    assert_eq!(value(headers, "access-control-allow-origin"), Some(READER));
    let tag = value(headers, "etag").expect("a public answer is tagged");

    let held = [GZIP, origin, ("if-none-match", tag)];
    let again = send("GET", "/leaflets/1", &held).await;
    assert_eq!(again.status(), StatusCode::NOT_MODIFIED);
    for name in ["cache-control", "etag", "access-control-allow-origin"] {
        assert_eq!(
            value(again.headers(), name),
            value(first.headers(), name),
            "{name}"
        );
    }
    // A shared cache must keep the encodings, and the origins, apart.
    for answer in [&first, &again] {
        let vary: Vec<String> = answer
            .headers()
            .get_all(header::VARY)
            .iter()
            .map(|value| value.to_str().unwrap().to_ascii_lowercase())
            .collect();
        let vary = vary.join(",");
        assert!(vary.contains("accept-encoding"), "{vary}");
        assert!(vary.contains("origin"), "{vary}");
    }
}

#[tokio::test]
async fn what_is_missing_or_refused_earns_no_public_caching() {
    let origin = ("origin", READER);
    let missing = send("GET", "/leaflets/2", &[origin]).await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    assert_eq!(value(missing.headers(), "cache-control"), Some("no-store"));
    assert_eq!(
        value(missing.headers(), "access-control-allow-origin"),
        Some(READER)
    );

    // No group holds this path, so no group's policy is on it.
    let similar = send("GET", "/leaflets-old/1", &[]).await;
    assert_eq!(similar.status(), StatusCode::NOT_FOUND);
    assert_eq!(value(similar.headers(), "cache-control"), None);

    // Refused by the stack, outside every group: a listed origin can read why.
    let undecodable = [TOKEN, origin, ("content-encoding", "nonsense")];
    let outer = send("POST", "/api/records", &undecodable).await;
    assert_eq!(outer.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(value(outer.headers(), "cache-control"), None);
    assert_eq!(
        value(outer.headers(), "access-control-allow-origin"),
        Some(READER)
    );

    let elsewhere = [TOKEN, ("origin", "https://elsewhere.example")];
    let outer = send("POST", "/api/records", &elsewhere).await;
    assert_eq!(outer.status(), StatusCode::FORBIDDEN);
    assert_eq!(value(outer.headers(), "cache-control"), None);
    assert_eq!(value(outer.headers(), "access-control-allow-origin"), None);
    assert_eq!(code(outer).await, "origin_mismatch");
}

#[tokio::test]
async fn a_session_write_must_come_from_our_pages_and_an_api_client_need_not_say() {
    let same = ("sec-fetch-site", "same-origin");
    for evidence in [vec![OURS], vec![OURS, same]] {
        let headers = [vec![COOKIE], evidence].concat();
        let written = send("POST", "/record", &headers).await;
        assert_eq!(written.status(), StatusCode::OK, "{headers:?}");
    }

    // Each of these passes the standard stack, and only the session's guard refuses it.
    for evidence in [
        vec![],
        vec![same],
        vec![same, ("origin", "https://elsewhere.example")],
        vec![OURS, ("sec-fetch-site", "same-site")],
        vec![same, OURS, OURS],
        vec![("origin", READER)],
    ] {
        let headers = [vec![COOKIE], evidence].concat();
        let refused = send("POST", "/record", &headers).await;
        assert_eq!(refused.status(), StatusCode::FORBIDDEN, "{headers:?}");
        assert_private(&refused, "a refused session write");
        assert_eq!(code(refused).await, "not_from_our_pages", "{headers:?}");
    }

    // A read needs no such evidence, and neither does an API client's write.
    let read = send("GET", "/record", &[COOKIE]).await;
    assert_eq!(read.status(), StatusCode::OK);
    let api = send("POST", "/api/records", &[TOKEN]).await;
    assert_eq!(api.status(), StatusCode::OK);
    assert_private(&api, "an API client's write");
}
