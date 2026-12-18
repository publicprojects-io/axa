#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    reason = "RCA-SCOPE-4: tests may unwrap, expect and index"
)]
//! Field errors for a body whose keys and size the caller chooses, held to a budget the
//! service states. The service itself is a listing in `docs/examples/index.md`, which
//! `metadata_sync` holds to it.

mod service;

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::Request,
    http::StatusCode,
    routing::post,
};
use serde_json::{Map, Value, json};
use tower::ServiceExt;

/// What the service's budget comes to, at most, as bytes on the wire.
const MOST_BYTES: usize = 4096;

/// The status and body for a form with these answers.
async fn submit(answers: Map<String, Value>) -> (StatusCode, String) {
    let request = Request::post("/")
        .header("content-type", "application/json")
        .body(Body::from(json!({ "answers": answers }).to_string()))
        .unwrap();
    let app = Router::new().route("/", post(service::submit));
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

/// `count` answers that are too long, named in order.
fn wrong(count: usize) -> Map<String, Value> {
    (0..count)
        .map(|n| (format!("q{n:05}"), json!("submitted".repeat(30))))
        .collect()
}

fn errors(body: &str) -> Vec<Value> {
    let problem: Value = serde_json::from_str(body).unwrap();
    assert_eq!(problem["code"], "unprocessable_entity");
    problem["errors"].as_array().unwrap().clone()
}

#[tokio::test]
async fn the_errors_listed_stop_at_the_budget() {
    let mut fine = Map::new();
    fine.insert("q1".to_string(), json!("yes"));
    assert_eq!(submit(fine).await, (StatusCode::NO_CONTENT, String::new()));

    for (sent, listed) in [(1, 1_usize), (20, 20), (21, 20), (5000, 20)] {
        let (status, body) = submit(wrong(sent)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let expected: Vec<Value> = (0..listed)
            .map(|n| {
                json!({
                    "pointer": format!("#/answers/q{n:05}"),
                    "detail": "must be 1 to 200 characters",
                })
            })
            .collect();
        assert_eq!(errors(&body), expected, "{sent} sent");
        assert!(body.len() <= MOST_BYTES, "{} bytes", body.len());
        assert!(!body.contains("submitted"), "{body}");
    }
}

#[tokio::test]
async fn a_name_not_fit_to_repeat_is_pointed_past_and_the_answer_stays_small() {
    let mut longest = Map::new();
    for n in 0..30_usize {
        longest.insert(format!("{n:02}{}", "k".repeat(62)), json!(""));
    }
    let (_, body) = submit(longest).await;
    assert_eq!(errors(&body).len(), 20);
    assert!(body.len() <= MOST_BYTES, "{} bytes", body.len());

    for name in [
        "k".repeat(65),
        "k".repeat(100_000),
        "<b>k".to_string(),
        String::new(),
    ] {
        let mut answers = Map::new();
        answers.insert(name, json!("yes"));
        let (status, body) = submit(answers).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            errors(&body),
            [json!({
                "pointer": "#/answers",
                "detail": "has a name that is not 1 to 64 letters, digits, _ or -",
            })]
        );
    }
}
