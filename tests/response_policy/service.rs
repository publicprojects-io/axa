use axa::{conditional, error::ErrorDetail, format, prelude::Response};
use axum::{
    Router,
    extract::{Path, Request},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{Next, from_fn},
    response::IntoResponse,
    routing::{get, post},
};

/// Where this service's own pages are served from.
const OUR_ORIGIN: &str = "https://clinic.example";

/// For every route that needs a caller: nothing may keep the answer, a refusal
/// included. `no-store` also turns off compression and the generated `ETag`.
async fn private_answers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// For routes whose answer is the same for everyone. Only a `200` may be kept: a
/// shared cache holding a `404` would hide the page once it is published.
async fn public_answers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let caching = if response.status() == StatusCode::OK {
        "public, max-age=60"
    } else {
        "no-store"
    };
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static(caching));
    response
}

/// For routes a session cookie opens: a write must say it comes from our own pages.
/// Axa's own guard lets through a write with no browser headers, which an API client
/// needs and a browser holding our cookie never sends.
async fn only_from_our_pages(request: Request, next: Next) -> Response {
    if request.method().is_safe() || is_from_our_pages(request.headers()) {
        return next.run(request).await;
    }
    let detail = ErrorDetail::with_reason("not_from_our_pages");
    axa::Error::CustomError(StatusCode::FORBIDDEN, detail).into_response()
}

/// Whether there is one `origin`, ours, and no `sec-fetch-site` that disagrees.
fn is_from_our_pages(headers: &HeaderMap) -> bool {
    let one = |name: &str, wanted: &str| {
        let mut values = headers.get_all(name).iter();
        let first = values.next()?;
        Some(first == wanted && values.next().is_none())
    };
    one("origin", OUR_ORIGIN) == Some(true) && one("sec-fetch-site", "same-origin") != Some(false)
}

/// Stands in for your session layer.
async fn needs_session(request: Request, next: Next) -> Response {
    if request.headers().contains_key(header::COOKIE) {
        return next.run(request).await;
    }
    StatusCode::UNAUTHORIZED.into_response()
}

/// Stands in for your bearer-token guard.
async fn needs_token(request: Request, next: Next) -> Response {
    if request.headers().contains_key(header::AUTHORIZATION) {
        return next.run(request).await;
    }
    StatusCode::UNAUTHORIZED.into_response()
}

async fn record() -> axa::Result<Response> {
    format::json(["a private answer, long enough that compression would take it"])
}

async fn leaflet(Path(id): Path<u32>) -> axa::Result<Response> {
    if id != 1 {
        return Err(axa::Error::NotFound);
    }
    format::json(["a public answer, long enough that compression will take it"])
}

/// Each route is in one group, and the group decides. Nothing reads the path to
/// decide, so `/leaflets/drafts` is private though it looks like a public one.
/// `route_layer` keeps a group's layers off paths that match nothing.
pub fn routes() -> Router {
    let session = Router::new()
        .route("/record", get(record).post(record))
        .route("/leaflets/drafts", get(record))
        .route_layer(from_fn(only_from_our_pages))
        .route_layer(from_fn(needs_session));
    let api = Router::new()
        .route("/api/records", post(record))
        .route_layer(from_fn(needs_token));
    let private = session.merge(api).route_layer(from_fn(private_answers));

    let public = Router::new()
        .route("/leaflets/{id}", get(leaflet))
        .route_layer(from_fn(public_answers));

    // Outside both groups, so that it sees `no-store` and leaves those answers alone.
    private.merge(public).layer(from_fn(conditional::etag))
}
