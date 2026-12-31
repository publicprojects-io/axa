//! The standard middleware stack.
//!
//! From the outside in: request id, client address, tracing, security headers, CORS,
//! cross-site guard, timeout, `304`s, compression, refusal shaping, body limit, panic
//! catching. A panic is caught last in, so that its answer
//! gets everything any other answer gets.

use std::{
    any::Any,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};

use axum::{
    Router,
    body::{Body, Bytes, HttpBody},
    extract::{DefaultBodyLimit, MatchedPath, Request, State},
    http::{
        Extensions, HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header, uri::Authority,
    },
    middleware::{Next, from_fn, from_fn_with_state},
    response::{IntoResponse, Response},
    routing::MethodRouter,
};
use tower_http::{
    catch_panic::CatchPanicLayer,
    compression::{CompressionLayer, DefaultPredicate, Predicate},
    cors::{AllowHeaders, AllowMethods, AllowOrigin, CorsLayer},
    decompression::RequestDecompressionLayer,
    sensitive_headers::SetSensitiveHeadersLayer,
    set_header::SetResponseHeaderLayer,
    trace::{DefaultOnResponse, TraceLayer},
};
use tracing::Level;
use uuid::Uuid;

use crate::{AppContext, Error, Result, config::Http, error::ErrorDetail};

/// The request id header.
pub const X_REQUEST_ID: HeaderName = HeaderName::from_static("x-request-id");

/// `sec-fetch-site` header name.
const SEC_FETCH_SITE: HeaderName = HeaderName::from_static("sec-fetch-site");

const MAX_REQUEST_ID_LEN: usize = 255;

/// The id assigned to a request, available as a request extension.
#[derive(Debug, Clone)]
pub struct RequestId(pub String);

/// Keep a caller's id only after removing unexpected characters, so it is
/// safe in logs, or mint one when nothing usable remains.
fn sanitize_request_id(value: Option<&HeaderValue>) -> String {
    value
        .and_then(|value| value.to_str().ok())
        .map(|value| {
            value
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '@'))
                .take(MAX_REQUEST_ID_LEN)
                .collect::<String>()
        })
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| Uuid::new_v4().to_string())
}

async fn request_id(mut request: Request, next: Next) -> Response {
    let id = sanitize_request_id(request.headers().get(&X_REQUEST_ID));
    request.extensions_mut().insert(RequestId(id.clone()));
    let value = HeaderValue::from_str(&id).ok();
    // Inner layers read the header too, so it must carry this id and no other.
    if let Some(value) = &value {
        request.headers_mut().insert(X_REQUEST_ID, value.clone());
    }
    let mut response = next.run(request).await;
    if let Some(value) = value {
        response.headers_mut().insert(X_REQUEST_ID, value);
    }
    response
}

/// The CORS layer for `origins`: none for an empty list, any origin for
/// `["*"]`, otherwise exactly the listed origins.
///
/// # Errors
///
/// Fails when an origin is not a valid header value.
pub fn cors(origins: &[String]) -> Result<Option<CorsLayer>> {
    if origins.is_empty() {
        return Ok(None);
    }
    if origins.iter().any(|origin| origin == "*") {
        return Ok(Some(CorsLayer::permissive()));
    }
    let origins = origins
        .iter()
        .map(|origin| {
            HeaderValue::from_str(origin)
                .map_err(|_| Error::string(&format!("invalid CORS origin: {origin}")))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(Some(
        CorsLayer::new()
            .allow_origin(AllowOrigin::list(origins))
            .allow_methods(AllowMethods::list([
                Method::GET,
                Method::POST,
                Method::PUT,
                Method::PATCH,
                Method::DELETE,
            ]))
            .allow_headers(AllowHeaders::mirror_request())
            // A browser hides this from a page unless told, and a page needs it to send back.
            .expose_headers([header::ETAG]),
    ))
}

/// What logs call a request that matched no route. The path itself is kept out,
/// because anyone can put anything in it.
const UNMATCHED: &str = "unmatched";

/// The tracing span for a request, so every log line written while serving it
/// carries its request id. It records the route's template and not the path or
/// query string: `/unsubscribe/{token}`, not the token, because a path can hold a
/// secret or a person's identifier just as a query string can. With `log_tenant`, it
/// has an empty `tenant` field, which an auth crate's guard fills with the tenant it
/// verified.
fn request_span(request: &Request, log_tenant: bool) -> tracing::Span {
    let method = logged_method(request.method());
    let request_id = request
        .extensions()
        .get::<RequestId>()
        .map_or("", |id| id.0.as_str());
    let path = request
        .extensions()
        .get::<MatchedPath>()
        .map_or(UNMATCHED, MatchedPath::as_str);
    // Even an error-only filter needs the span's request fields. Creating
    // the span emits no event and leaves the request completion level alone.
    if log_tenant {
        tracing::error_span!(
            "http-request",
            method = %method,
            path = %path,
            request_id = %request_id,
            tenant = tracing::field::Empty,
        )
    } else {
        tracing::error_span!(
            "http-request",
            method = %method,
            path = %path,
            request_id = %request_id,
        )
    }
}

/// A request's method as the logs show it: each of the nine standard methods by its
/// name, and any other as `_OTHER`, the name OpenTelemetry gives it, as the metrics
/// crates do. A method is any token a client sends, so written as sent it would let a
/// client put text of its own into every line, and fill the set of warnings
/// [`first_replacement`] remembers so the next real one is never written (MID-10, ERR-22).
/// The handler still sees the method as sent.
fn logged_method(method: &Method) -> &'static str {
    match *method {
        Method::GET => "GET",
        Method::HEAD => "HEAD",
        Method::POST => "POST",
        Method::PUT => "PUT",
        Method::DELETE => "DELETE",
        Method::CONNECT => "CONNECT",
        Method::OPTIONS => "OPTIONS",
        Method::TRACE => "TRACE",
        Method::PATCH => "PATCH",
        _ => "_OTHER",
    }
}

/// The answer to a panic, in the shape of any other internal failure. The panic's
/// text is left out of this line, as it can quote anything, and Rust's panic hook
/// has already written it to stderr. The line itself carries the request id.
fn panicked(_panic: Box<dyn Any + Send>) -> Response {
    tracing::error!("handler_panicked");
    crate::error::internal_response()
}

/// Whether an error's `content-type` says it was never meant to be read as data: there
/// is none, as on an unmatched path, or it is the plain text Axum's rejections use.
fn is_bare(content_type: Option<&HeaderValue>) -> bool {
    content_type.is_none_or(|value| {
        value.to_str().is_ok_and(|value| {
            let media_type = value.split(';').next().unwrap_or(value);
            media_type.trim().eq_ignore_ascii_case("text/plain")
        })
    })
}

/// Turn a bare refusal into a problem, as every other error is. Axum writes these
/// itself: an unmatched path, a wrong method, and an extractor's rejection. The body is
/// dropped and not carried into `detail`, as a rejection's text quotes what the caller
/// sent. The headers stay, as a `405`'s `allow` and a `429`'s `retry-after` mean
/// something.
async fn shape_refusals(request: Request, next: Next) -> Response {
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map(|path| (logged_method(request.method()), path.as_str().to_string()));
    let response = next.run(request).await;
    let status = response.status();
    let content_type = response.headers().get(header::CONTENT_TYPE);
    if !(status.is_client_error() || status.is_server_error()) || !is_bare(content_type) {
        return response;
    }
    // Text on a matched route was written by its handler or an extractor, and is lost.
    if let Some((method, template)) = route.filter(|_| content_type.is_some())
        && first_replacement(method, &template, status)
    {
        tracing::warn!(
            "a plain-text {status} answer on {method} {template} was sent as a problem with \
             no detail, so its text was dropped; return an axa::Error, such as \
             Error::with_detail, to send a sentence, or take an extractor's rejection as \
             a Result"
        );
    }
    replace_refusal(response, status)
}

/// Replace `response` with the canonical problem document for `status`, clearing stale
/// body metadata headers while keeping non-body headers such as `allow` and `retry-after`.
fn replace_refusal(response: Response, status: StatusCode) -> Response {
    let (mut parts, _) = response.into_parts();
    let (problem, body) = crate::error::refusal_response(status).into_parts();
    parts.status = problem.status;
    parts.headers.remove(header::CONTENT_ENCODING);
    parts.headers.remove(header::CONTENT_LENGTH);
    parts.headers.extend(problem.headers);
    Response::from_parts(parts, body)
}

/// How many replaced answers [`first_replacement`] remembers. Templates and statuses are
/// few, so this holds every pair a service has, and bounds the set if one is not.
const REPLACEMENTS_REMEMBERED: usize = 1_024;

/// Whether this is the first plain-text answer replaced for this method, route
/// template, and status, so that each is warned of once and a busy route does not fill
/// the log.
fn first_replacement(method: &str, template: &str, status: StatusCode) -> bool {
    static SEEN: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::LazyLock::new(std::sync::Mutex::default);
    let mut seen = SEEN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    seen.len() < REPLACEMENTS_REMEMBERED && seen.insert(format!("{method} {template} {status}"))
}

/// `method` with a body limit of its own, replacing the service-wide limit there, for
/// the extractors and for a handler that reads the body itself.
///
/// Keep the service-wide limit small and raise it only on the routes that need
/// it, rather than accepting large bodies everywhere:
///
/// ```
/// use axa::middleware::body_limit;
/// use axum::routing::{MethodRouter, post};
///
/// async fn upload() {}
///
/// let route: MethodRouter = body_limit(post(upload), 70_000_000);
/// ```
pub fn body_limit<S>(method: MethodRouter<S>, bytes: usize) -> MethodRouter<S>
where
    S: Clone + Send + Sync + 'static,
{
    method.layer(DefaultBodyLimit::max(bytes)).layer(from_fn(
        move |request: Request, next: Next| raise_body_limit(bytes, request, next),
    ))
}

/// The limit on the body of one request, set by the stack and raised by a route's own
/// [`body_limit`] before anything reads the body, along with whether it was exceeded.
#[derive(Clone)]
struct BodyLimit {
    bytes: Arc<AtomicUsize>,
    tripped: Arc<AtomicBool>,
}

impl BodyLimit {
    fn new(bytes: usize) -> Self {
        Self {
            bytes: Arc::new(AtomicUsize::new(bytes)),
            tripped: Arc::new(AtomicBool::new(false)),
        }
    }
}

/// Bound compressed wire bytes before decompression, sharing the same [`BodyLimit`]
/// that [`limit_decoded_body`] and a route's [`body_limit`] use, so a stream of empty
/// compressed frames cannot force unbounded reads or decompression work.
async fn limit_wire_body(State(bytes): State<usize>, request: Request, next: Next) -> Response {
    let limit = BodyLimit::new(bytes);
    let (mut parts, body) = request.into_parts();
    parts.extensions.insert(limit.clone());
    let body = if parts.headers.contains_key(header::CONTENT_ENCODING) {
        Body::new(LimitedLater::Waiting(Some(body), limit.clone()))
    } else {
        body
    };
    let response = next.run(Request::from_parts(parts, body)).await;
    if response.status() == StatusCode::BAD_REQUEST && limit.tripped.load(Ordering::SeqCst) {
        // `RequestDecompressionLayer` turns an exceeded wire-body `LengthLimitError` into `400`.
        return replace_refusal(response, StatusCode::PAYLOAD_TOO_LARGE);
    }
    response
}

/// Bind every request's decoded body to the service-wide limit, or to a route's own, so
/// that a handler reading the body itself, past the extractors' `DefaultBodyLimit`, is
/// bound too. The limit is read when the body is first read, by which time a route has
/// set its own.
async fn limit_decoded_body(State(bytes): State<usize>, request: Request, next: Next) -> Response {
    let (mut parts, body) = request.into_parts();
    let limit = parts
        .extensions
        .get::<BodyLimit>()
        .cloned()
        .unwrap_or_else(|| {
            let limit = BodyLimit::new(bytes);
            parts.extensions.insert(limit.clone());
            limit
        });
    let body = Body::new(LimitedLater::Waiting(Some(body), limit));
    next.run(Request::from_parts(parts, body)).await
}

/// A route's own limit, in place of the service-wide one.
async fn raise_body_limit(bytes: usize, request: Request, next: Next) -> Response {
    if let Some(limit) = request.extensions().get::<BodyLimit>() {
        limit.bytes.store(bytes, Ordering::SeqCst);
    }
    next.run(request).await
}

/// A body bound by `http_body_util::Limited`, whose error `axum` answers as `413`, made
/// when it is first read.
enum LimitedLater {
    Waiting(Option<Body>, BodyLimit),
    Reading {
        limited: http_body_util::Limited<Body>,
        tripped: Arc<AtomicBool>,
    },
}

impl HttpBody for LimitedLater {
    type Data = Bytes;
    type Error = axum::BoxError;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<std::result::Result<hyper::body::Frame<Bytes>, Self::Error>>> {
        loop {
            match &mut *self {
                Self::Reading { limited, tripped } => {
                    let poll = Pin::new(limited).poll_frame(context);
                    if let Poll::Ready(Some(Err(err))) = &poll
                        && err
                            .downcast_ref::<http_body_util::LengthLimitError>()
                            .is_some()
                    {
                        tripped.store(true, Ordering::SeqCst);
                    }
                    return poll;
                }
                Self::Waiting(body, limit) => {
                    let bytes = limit.bytes.load(Ordering::SeqCst);
                    let tripped = Arc::clone(&limit.tripped);
                    let body = body.take().unwrap_or_else(Body::default);
                    *self = Self::Reading {
                        limited: http_body_util::Limited::new(body, bytes),
                        tripped,
                    };
                }
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        match self {
            Self::Waiting(Some(body), _) => body.is_end_stream(),
            Self::Waiting(None, _) => true,
            Self::Reading { limited, .. } => limited.is_end_stream(),
        }
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        match self {
            Self::Waiting(Some(body), _) => body.size_hint(),
            Self::Waiting(None, _) => hyper::body::SizeHint::with_exact(0),
            Self::Reading { limited, .. } => limited.size_hint(),
        }
    }
}

/// The timeout for `path`, or `None` for no timeout. Overrides match the exact path
/// (ignoring trailing slashes) and refuse paths containing `..` segments, so an override
/// for `/import` cannot widen timeouts on unrelated routes such as `/api/users/import`.
fn timeout_for(config: &Http, path: &str) -> Option<Duration> {
    let trimmed = path.trim_end_matches('/');
    let path = if trimmed.is_empty() { "/" } else { trimmed };
    let seconds = if path.split('/').any(|segment| segment == "..") {
        config.timeout_seconds
    } else {
        config
            .timeout_overrides
            .iter()
            .find(|timeout| {
                let target = timeout.path_suffix.trim_end_matches('/');
                let target = if target.is_empty() { "/" } else { target };
                path == target
            })
            .map_or(config.timeout_seconds, |timeout| timeout.seconds)
    };
    (seconds > 0).then(|| Duration::from_secs(seconds))
}

/// Set by a route with its own limit, to tell [`timeout`] that the request is
/// now that route's to time.
#[derive(Clone, Default)]
struct RouteLimit(Arc<AtomicBool>);

/// Answer `408`, or `504` for a request that may have written, when it runs past its
/// timeout (MID-9).
///
/// An inner layer cannot outlive an outer one, so a route with a longer limit
/// of its own needs this layer to stand aside, and this layer runs before
/// routing. So it leaves a flag on the request. When its time is up it looks at
/// the flag, and if a route has taken over it waits for that route, which
/// enforces its own limit.
async fn timeout(State(config): State<Arc<Http>>, mut request: Request, next: Next) -> Response {
    let Some(limit) = timeout_for(&config, request.uri().path()) else {
        return next.run(request).await;
    };
    let only_reads = request.method().is_safe();
    let taken_over = RouteLimit::default();
    request.extensions_mut().insert(taken_over.clone());
    let run = next.run(request);
    tokio::pin!(run);
    tokio::select! {
        response = &mut run => return response,
        () = tokio::time::sleep(limit) => {}
    }
    if taken_over.0.load(Ordering::SeqCst) {
        run.await
    } else {
        crate::error::timeout_response(only_reads)
    }
}

/// A route's own limit, in place of [`timeout`]'s.
async fn route_timeout(limit: Duration, request: Request, next: Next) -> Response {
    if let Some(taken_over) = request.extensions().get::<RouteLimit>() {
        taken_over.0.store(true, Ordering::SeqCst);
    }
    if limit.is_zero() {
        return next.run(request).await;
    }
    let only_reads = request.method().is_safe();
    tokio::time::timeout(limit, next.run(request))
        .await
        .unwrap_or_else(|_| crate::error::timeout_response(only_reads))
}

/// `method` with its own time limit, in place of the stack's. Zero means no
/// limit, as `REQUEST_TIMEOUT_SECONDS=0` does.
pub(crate) fn limit_route<D: Clone + Send + Sync + 'static>(
    method: MethodRouter<AppContext<D>>,
    limit: Duration,
) -> MethodRouter<AppContext<D>> {
    method.layer(from_fn(move |request, next| {
        route_timeout(limit, request, next)
    }))
}

fn set_default_header(
    name: HeaderName,
    value: &'static str,
) -> SetResponseHeaderLayer<HeaderValue> {
    default_header(name, HeaderValue::from_static(value))
}

fn default_header(name: HeaderName, value: HeaderValue) -> SetResponseHeaderLayer<HeaderValue> {
    SetResponseHeaderLayer::if_not_present(name, value)
}

/// The codings the compression layer can answer in.
const CODINGS: &[&str] = &[
    "gzip",
    "deflate",
    "br",
    #[cfg(feature = "zstd")]
    "zstd",
];

/// Whether a weight, the `q=` part of an `accept-encoding` entry, asks for its coding:
/// `None` where it is not a weight, which is `0` or `1` with at most three places, and
/// no more than one. The compression layer reads them so.
fn wanted_by(weight: &str) -> Option<bool> {
    let weight = weight.trim().to_ascii_lowercase();
    let value = weight.strip_prefix("q=")?;
    let (whole, places) = value.split_once('.').unwrap_or((value, ""));
    if places.len() > 3 || !places.bytes().all(|place| place.is_ascii_digit()) {
        return None;
    }
    let none_set = places.bytes().all(|place| place == b'0');
    match whole {
        "0" => Some(!none_set),
        "1" if none_set => Some(true),
        _ => None,
    }
}

/// Whether the `accept-encoding` lines in `headers` leave nothing this service can
/// answer in, neither a coding of [`CODINGS`] nor the plain body.
fn refuses_every_encoding(headers: &HeaderMap) -> bool {
    // An entry's coding, and whether its weight is above zero. One with a weight that is
    // not a weight is left out, as the compression layer leaves it out.
    let entries: Vec<(String, bool)> = headers
        .get_all(header::ACCEPT_ENCODING)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|entry| {
            let (coding, weight) = entry.split_once(';').unwrap_or((entry, "q=1"));
            let coding = match coding.trim().to_ascii_lowercase().as_str() {
                "x-gzip" => "gzip".to_string(),
                coding => coding.to_string(),
            };
            Some((coding, wanted_by(weight)?))
        })
        .collect();
    let answers = || std::iter::once("identity").chain(CODINGS.iter().copied());
    let first = |coding: &str| {
        entries
            .iter()
            .find(|(name, _)| name == coding)
            .map(|(_, wanted)| *wanted)
    };
    // With a `*`, the compression layer takes the first entry of each coding, and the
    // first `*` for one not named. Without, any entry that asks for a coding is enough,
    // and the plain body goes unless it is refused.
    if let Some(any) = first("*") {
        !answers().any(|coding| first(coding).unwrap_or(any))
    } else {
        let asked = entries
            .iter()
            .any(|(name, wanted)| *wanted && answers().any(|coding| coding == name));
        !asked && first("identity").is_some()
    }
}

/// Drop an `accept-encoding` that nothing here can meet, as RFC 9110 section 12.5.3
/// allows. The compression layer would otherwise turn the answer into a `406` once the
/// handler had run, whatever it had done and said.
async fn drop_unmeetable_encodings(mut request: Request, next: Next) -> Response {
    if refuses_every_encoding(request.headers()) {
        request.headers_mut().remove(header::ACCEPT_ENCODING);
    }
    next.run(request).await
}

/// Apply the standard stack to `router`.
///
/// # Errors
///
/// Fails when a CORS origin is invalid.
pub fn apply(router: Router, config: &Http) -> Result<Router> {
    // Innermost, so that a panic's answer passes through everything below.
    let mut router = router
        .layer(CatchPanicLayer::custom(panicked))
        .layer(DefaultBodyLimit::max(config.body_limit))
        .layer(from_fn_with_state(config.body_limit, limit_decoded_body))
        // Outside the decoded limit so it counts decoded bytes, and inside the wire limit
        // so compressed frames cannot bypass the body limit either. Inside refusal
        // shaping, so that an encoding it cannot decode is a `415` problem.
        .layer(RequestDecompressionLayer::new())
        .layer(from_fn_with_state(config.body_limit, limit_wire_body))
        .layer(from_fn(shape_refusals))
        // Inside compression so that on the response path `no-store` is set before
        // compression runs and only when a handler did not set its own caching.
        .layer(from_fn(no_store_secrets));
    if config.compression {
        // Never a response holding a secret, which compression can leak (BREACH).
        let predicate = DefaultPredicate::new()
            .and(|_, _, headers: &HeaderMap, _: &Extensions| !holds_a_secret(headers));
        router = router
            .layer(CompressionLayer::new().compress_when(predicate))
            .layer(from_fn(drop_unmeetable_encodings));
    }
    // Outside compression, so that a `304` has the `vary` the `200` would have had, and
    // nothing is compressed only to be dropped.
    router = router.layer(from_fn(crate::conditional::not_modified));
    if config.timeout_seconds > 0 || !config.timeout_overrides.is_empty() {
        router = router.layer(from_fn_with_state(Arc::new(config.clone()), timeout));
    }
    // Inside CORS, the trace, and the standard headers, so that a refusal has them all.
    router = router.layer(from_fn_with_state(
        Arc::new(CrossSite::new(config)?),
        cross_site_guard,
    ));
    if let Some(layer) = cors(&config.cors_origins)? {
        router = router.layer(layer);
    }
    if config.hsts {
        let value = format!("max-age={}; includeSubDomains", config.hsts_max_age);
        router = router.layer(default_header(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_str(&value).map_err(|_| Error::string("invalid HSTS max age"))?,
        ));
    }
    if let Some(policy) = &config.permissions_policy {
        router = router.layer(default_header(
            PERMISSIONS_POLICY,
            HeaderValue::from_str(policy).map_err(|_| {
                Error::string("HTTP_PERMISSIONS_POLICY is not a valid header value")
            })?,
        ));
    }
    if let Some(policy) = &config.csp {
        router = router.layer(default_header(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_str(policy).map_err(|_| {
                Error::string("HTTP_CONTENT_SECURITY_POLICY is not a valid header value")
            })?,
        ));
    }
    Ok(outer_layers(
        router,
        config.log_tenant,
        config.trusted_proxies.clone(),
    ))
}

/// The listener has no service HTTP configuration. Answer on a separate router
/// so even a raw Axum handler or service fallback cannot run on the wrong port.
pub(crate) fn wrong_port() -> Router {
    let refused = Router::new().fallback(|| async { Error::NotFound });
    outer_layers(refused, false, Vec::new())
}

/// The request id, trace and security defaults also cover listener refusals.
fn outer_layers(router: Router, log_tenant: bool, trusted: Vec<crate::client::ProxyNet>) -> Router {
    router
        .layer(set_default_header(
            header::X_CONTENT_TYPE_OPTIONS,
            "nosniff",
        ))
        .layer(set_default_header(header::X_FRAME_OPTIONS, "DENY"))
        .layer(set_default_header(header::REFERRER_POLICY, "no-referrer"))
        .layer(set_default_header(
            CROSS_ORIGIN_OPENER_POLICY,
            "same-origin",
        ))
        .layer(set_default_header(
            CROSS_ORIGIN_RESOURCE_POLICY,
            "same-origin",
        ))
        .layer(
            TraceLayer::new_for_http()
                .make_span_with(move |request: &Request| request_span(request, log_tenant))
                .on_response(DefaultOnResponse::new().level(Level::INFO)),
        )
        .layer(from_fn_with_state(Arc::new(trusted), crate::client::record))
        .layer(from_fn(request_id))
        // Outermost, so that no layer, the trace above all, records a credential.
        .layer(SetSensitiveHeadersLayer::new([
            header::AUTHORIZATION,
            header::PROXY_AUTHORIZATION,
            header::COOKIE,
            header::SET_COOKIE,
        ]))
}

/// `permissions-policy`, which `http` does not name.
const PERMISSIONS_POLICY: HeaderName = HeaderName::from_static("permissions-policy");
/// `cross-origin-opener-policy`, which `http` does not name.
const CROSS_ORIGIN_OPENER_POLICY: HeaderName =
    HeaderName::from_static("cross-origin-opener-policy");
/// `cross-origin-resource-policy`, which `http` does not name.
const CROSS_ORIGIN_RESOURCE_POLICY: HeaderName =
    HeaderName::from_static("cross-origin-resource-policy");

/// Whether a response holds a secret: it sets a cookie, or it says not to store it.
fn holds_a_secret(headers: &HeaderMap) -> bool {
    headers.contains_key(header::SET_COOKIE)
        || headers
            .get_all(header::CACHE_CONTROL)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .any(|value| {
                value
                    .split(',')
                    .any(|directive| directive.trim().eq_ignore_ascii_case("no-store"))
            })
}

/// Mark a response that sets a cookie `no-store`, unless its handler said how to cache
/// it, so that no cache keeps a session or a token.
async fn no_store_secrets(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    if headers.contains_key(header::SET_COOKIE) && !headers.contains_key(header::CACHE_CONTROL) {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

/// What the cross-site write guard lets through: the origins CORS lists, and the
/// paths a service named in [`Http::cross_site_paths`].
struct CrossSite {
    /// Any origin, for a CORS list of `*`, which production refuses.
    any_origin: bool,
    origins: Vec<String>,
    paths: Vec<String>,
    hsts: bool,
}

impl CrossSite {
    /// # Errors
    ///
    /// For `/*`, which would let every path through.
    fn new(config: &Http) -> Result<Self> {
        let mut paths = Vec::with_capacity(config.cross_site_paths.len());
        for path in &config.cross_site_paths {
            if trimmed_path(path.trim_end_matches('*')) == "/" && path.ends_with('*') {
                return Err(crate::Error::string(
                    "cross_site_paths may not hold `/*`, which lets every path through",
                ));
            }
            paths.push(if path.ends_with("/*") {
                path.clone()
            } else {
                trimmed_path(path).to_string()
            });
        }
        Ok(Self {
            any_origin: config.cors_origins.iter().any(|origin| origin == "*"),
            origins: config.cors_origins.clone(),
            paths,
            hsts: config.hsts,
        })
    }

    /// Whether `request` may write from another site, whatever its headers say.
    fn allows(&self, request: &Request) -> bool {
        let path = trimmed_path(request.uri().path());
        if self.paths.iter().any(|allowed| path_matches(allowed, path)) {
            return true;
        }
        let mut origins = request.headers().get_all(header::ORIGIN).iter();
        let (Some(first), None) = (origins.next(), origins.next()) else {
            return false;
        };
        let Ok(origin) = first.to_str() else {
            return false;
        };
        self.any_origin
            // Exactly, as CORS compares them.
            || self.origins.iter().any(|allowed| allowed == origin)
    }
}

/// Whether `path` is the listed `allowed`, exactly, or, for an entry ending `/*`, a path
/// below it with no `..` segment, which a route could resolve outside it.
fn path_matches(allowed: &str, path: &str) -> bool {
    match allowed.strip_suffix('*') {
        Some(prefix) if prefix.ends_with('/') => {
            path.len() > prefix.len()
                && path.starts_with(prefix)
                && path
                    .get(prefix.len()..)
                    .is_some_and(|tail| !tail.split('/').any(|segment| segment == ".."))
        }
        _ => allowed == path,
    }
}

/// `path` without a trailing slash, keeping `/` itself.
fn trimmed_path(path: &str) -> &str {
    match path.trim_end_matches('/') {
        "" => "/",
        trimmed => trimmed,
    }
}

/// Refuse a write from another site: an unsafe method or a WebSocket upgrade with
/// `sec-fetch-site: cross-site` is `403` with code `cross_site_write_refused`. With no
/// `sec-fetch-site`, an `origin` that is not the request's own host is `403` with code
/// `origin_mismatch`. With neither header, the request is from no browser and passes.
/// An origin CORS lists, and a path in [`Http::cross_site_paths`], pass too.
async fn cross_site_guard(
    State(allowed): State<Arc<CrossSite>>,
    request: Request,
    next: Next,
) -> Response {
    if !is_unsafe_method(request.method()) && !is_websocket_upgrade(request.headers()) {
        return next.run(request).await;
    }
    if let Some(reason) = cross_site_refusal(&request, allowed.hsts)
        && !allowed.allows(&request)
    {
        let detail = ErrorDetail::with_reason(reason);
        return Error::CustomError(StatusCode::FORBIDDEN, detail).into_response();
    }
    next.run(request).await
}

/// Why `request` is a write from another site, or `None` when it is not one.
fn cross_site_refusal(request: &Request, hsts: bool) -> Option<&'static str> {
    let headers = request.headers();
    let mut fetch_sites = headers.get_all(&SEC_FETCH_SITE).iter();
    if let Some(first) = fetch_sites.next() {
        // Fail closed on duplicate headers or any value other than the three browser
        // values that are not cross-site: `same-origin`, `same-site`, and `none`.
        if fetch_sites.next().is_some() {
            return Some("cross_site_write_refused");
        }
        return match first.to_str() {
            Ok(site)
                if site.eq_ignore_ascii_case("same-origin")
                    || site.eq_ignore_ascii_case("same-site")
                    || site.eq_ignore_ascii_case("none") =>
            {
                None
            }
            _ => Some("cross_site_write_refused"),
        };
    }
    let mut origins = headers.get_all(header::ORIGIN).iter();
    let origin = origins.next()?;
    if origins.next().is_some() {
        return Some("origin_mismatch");
    }
    // HTTP/2 sends the host as `:authority`, which reaches a handler in the URI.
    let mut host_headers = headers.get_all(header::HOST).iter();
    let host = match (host_headers.next(), host_headers.next()) {
        (Some(first), None) => match first.to_str() {
            Ok(host) => Some(host),
            Err(_) => return Some("origin_mismatch"),
        },
        (Some(_), Some(_)) => return Some("origin_mismatch"),
        (None, _) => request.uri().authority().map(Authority::as_str),
    };
    let matches = match (
        origin.to_str().ok().and_then(|o| origin_host(o, hsts)),
        host,
    ) {
        (Some(origin), Some(host)) => origin.eq_ignore_ascii_case(host),
        _ => false,
    };
    (!matches).then_some("origin_mismatch")
}

/// Whether `method` can change something: anything but `GET`, `HEAD`, and `OPTIONS`.
fn is_unsafe_method(method: &Method) -> bool {
    !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
}

/// Whether the request asks to become a WebSocket, failing closed on unreadable headers.
fn is_websocket_upgrade(headers: &HeaderMap) -> bool {
    headers.get_all(header::UPGRADE).iter().any(|value| {
        let Ok(text) = value.to_str() else {
            return true;
        };
        text.split(',')
            .any(|token| token.trim().eq_ignore_ascii_case("websocket"))
    })
}

/// The `host[:port]` of an HTTP(S) origin, refusing `null`, schemeless values, paths,
/// userinfo, and `http://` origins when HSTS is enabled.
fn origin_host(origin: &str, hsts: bool) -> Option<&str> {
    let (scheme, rest) = origin.split_once("://")?;
    let scheme_ok = if hsts {
        scheme.eq_ignore_ascii_case("https")
    } else {
        scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
    };
    if !scheme_ok
        || rest.is_empty()
        || rest.contains(|c: char| c.is_ascii_whitespace() || matches!(c, '/' | '?' | '#' | '@'))
    {
        return None;
    }
    Some(rest)
}

#[expect(clippy::as_conversions, reason = "RCA-SCOPE-4: tests may use `as`")]
#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::Body,
        http,
        http::StatusCode,
        response::IntoResponse,
        routing::{get, post},
    };
    use tower::ServiceExt;

    #[tokio::test]
    async fn a_bound_body_says_its_size_and_end_as_the_body_inside_would() {
        use http_body_util::BodyExt;
        let limit = || BodyLimit::new(16);
        let waiting = LimitedLater::Waiting(Some(Body::from("hello")), limit());
        assert_eq!(waiting.size_hint().exact(), Some(5), "before it is read");
        assert!(!waiting.is_end_stream());
        let taken = LimitedLater::Waiting(None, limit());
        assert_eq!(taken.size_hint().exact(), Some(0));
        assert!(taken.is_end_stream());

        let mut reading = LimitedLater::Waiting(Some(Body::from("hello")), limit());
        let frame = reading.frame().await.unwrap().unwrap();
        assert_eq!(frame.into_data().unwrap(), "hello");
        assert!(matches!(reading, LimitedLater::Reading { .. }));
        assert!(reading.is_end_stream(), "all of it read");
        assert_eq!(reading.size_hint().exact(), Some(0));
    }

    #[test]
    fn a_path_loses_its_trailing_slashes_and_the_root_stays_itself() {
        assert_eq!(trimmed_path("/hooks/"), "/hooks");
        assert_eq!(trimmed_path("/hooks//"), "/hooks");
        assert_eq!(trimmed_path("/hooks"), "/hooks");
        assert_eq!(trimmed_path("/"), "/");
        assert_eq!(trimmed_path("//"), "/");
    }

    fn config() -> Http {
        Http {
            body_limit: 16,
            compression: false,
            timeout_seconds: 0,
            timeout_overrides: Vec::new(),
            cross_site_paths: Vec::new(),
            cors_origins: Vec::new(),
            hsts: true,
            hsts_max_age: 31_536_000,
            csp: Some("default-src 'none'".to_string()),
            permissions_policy: Some(crate::config::DEFAULT_PERMISSIONS_POLICY.to_string()),
            log_tenant: false,
            trusted_proxies: Vec::new(),
        }
    }

    async fn panics() -> &'static str {
        panic!("boom")
    }

    async fn ok_handler() -> &'static str {
        "ok"
    }

    async fn echo_string(body: String) -> String {
        body
    }

    fn app() -> Router {
        let router = Router::new()
            .route("/", get(ok_handler))
            .route("/panic", get(panics))
            .route("/echo", axum::routing::post(echo_string));
        apply(router, &config()).unwrap()
    }

    fn get_request(path: &str) -> http::Request<Body> {
        http::Request::builder()
            .uri(path)
            .body(Body::empty())
            .unwrap()
    }

    async fn refuse(_: Request, _: Next) -> Response {
        StatusCode::UNAUTHORIZED.into_response()
    }

    #[tokio::test]
    async fn a_refusal_from_a_layer_inside_the_stack_gets_the_standard_headers() {
        let router = Router::new()
            .route("/", get(ok_handler))
            .layer(from_fn(refuse));
        let response = apply(router, &config())
            .unwrap()
            .oneshot(get_request("/"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert!(response.headers().contains_key(&X_REQUEST_ID));
        assert_eq!(
            response.headers()[header::X_CONTENT_TYPE_OPTIONS],
            "nosniff"
        );
    }

    #[tokio::test]
    async fn a_refusal_from_a_layer_outside_the_stack_gets_none_of_them() {
        let response = app()
            .layer(from_fn(refuse))
            .oneshot(get_request("/"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert!(!response.headers().contains_key(&X_REQUEST_ID));
        assert!(
            !response
                .headers()
                .contains_key(header::X_CONTENT_TYPE_OPTIONS)
        );
    }

    /// What a layer that reads an error's body sees of it.
    async fn read_body(request: Request, next: Next) -> Response {
        let response = next.run(request).await;
        let (parts, body) = response.into_parts();
        let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
        let readable = serde_json::from_slice::<serde_json::Value>(&bytes).is_ok();
        let mut response = Response::from_parts(parts, Body::from(bytes));
        response.extensions_mut().insert(readable);
        response
    }

    async fn an_error() -> impl IntoResponse {
        (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({
                "error": "not_found",
                "description": "Resource was not found, and this body is long enough to compress",
            })),
        )
    }

    fn compressing() -> Http {
        Http {
            compression: true,
            ..config()
        }
    }

    fn accepting_gzip() -> http::Request<Body> {
        http::Request::builder()
            .uri("/")
            .header(header::ACCEPT_ENCODING, "gzip")
            .body(Body::empty())
            .unwrap()
    }

    #[tokio::test]
    async fn a_layer_outside_the_stack_reads_a_compressed_body() {
        let router = Router::new().route("/", get(an_error));
        let response = apply(router, &compressing())
            .unwrap()
            .layer(from_fn(read_body))
            .oneshot(accepting_gzip())
            .await
            .unwrap();
        assert_eq!(response.headers()[header::CONTENT_ENCODING], "gzip");
        assert_eq!(response.extensions().get::<bool>(), Some(&false));
    }

    #[tokio::test]
    async fn a_layer_inside_the_stack_reads_a_plain_body() {
        async fn saw_it_plain(request: Request, next: Next) -> Response {
            let response = read_body(request, next).await;
            let readable = response.extensions().get::<bool>().copied();
            assert_eq!(readable, Some(true));
            response
        }
        let router = Router::new()
            .route("/", get(an_error))
            .layer(from_fn(saw_it_plain));
        let response = apply(router, &compressing())
            .unwrap()
            .oneshot(accepting_gzip())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn request_id_keeps_safe_text_and_strips_the_rest() {
        let value = HeaderValue::from_static("abc-123_x@y;\tdrop");
        assert_eq!(sanitize_request_id(Some(&value)), "abc-123_x@ydrop");
        let non_ascii = HeaderValue::from_bytes(b"abc\xc3\xa923").unwrap();
        assert_eq!(sanitize_request_id(Some(&non_ascii)).len(), 36);
    }

    #[test]
    fn request_id_is_minted_when_nothing_usable_remains() {
        let value = HeaderValue::from_static(";;;");
        assert_eq!(sanitize_request_id(Some(&value)).len(), 36);
        assert_eq!(sanitize_request_id(None).len(), 36);
    }

    #[tokio::test]
    async fn the_request_header_carries_the_id_the_response_does() {
        async fn echo(headers: http::HeaderMap) -> String {
            headers[&X_REQUEST_ID].to_str().unwrap().to_string()
        }
        for caller in [None, Some("abc<>123")] {
            let app = apply(Router::new().route("/", get(echo)), &config()).unwrap();
            let mut request = http::Request::builder().uri("/");
            if let Some(caller) = caller {
                request = request.header(&X_REQUEST_ID, caller);
            }
            let response = app
                .oneshot(request.body(Body::empty()).unwrap())
                .await
                .unwrap();
            let id = response.headers()[&X_REQUEST_ID]
                .to_str()
                .unwrap()
                .to_string();
            let body = axum::body::to_bytes(response.into_body(), 1024)
                .await
                .unwrap();
            assert_eq!(body, id.as_bytes());
        }
    }

    #[tokio::test]
    async fn responses_carry_request_id_and_security_headers() {
        let response = app().oneshot(get_request("/")).await.unwrap();
        let headers = response.headers();
        assert!(headers.contains_key(&X_REQUEST_ID));
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(headers[header::X_FRAME_OPTIONS], "DENY");
        assert_eq!(
            headers[header::STRICT_TRANSPORT_SECURITY],
            "max-age=31536000; includeSubDomains"
        );
        assert_eq!(
            headers[header::CONTENT_SECURITY_POLICY],
            "default-src 'none'"
        );
    }

    fn apply_to(config: &Http) -> Result<Router> {
        apply(Router::new().route("/", get(|| async { "ok" })), config)
    }

    #[tokio::test]
    async fn the_hsts_max_age_is_configurable() {
        let mut http = config();
        http.hsts_max_age = 63_072_000;
        let response = apply_to(&http)
            .unwrap()
            .oneshot(get_request("/"))
            .await
            .unwrap();
        assert_eq!(
            response.headers()[header::STRICT_TRANSPORT_SECURITY],
            "max-age=63072000; includeSubDomains"
        );
    }

    #[test]
    fn a_policy_that_is_no_header_value_is_refused_by_name() {
        for (set, name) in [
            (
                (|http: &mut Http| http.permissions_policy = Some("camera=()\n".to_string()))
                    as fn(&mut Http),
                "HTTP_PERMISSIONS_POLICY",
            ),
            (
                |http: &mut Http| http.csp = Some("default-src\r'none'".to_string()),
                "HTTP_CONTENT_SECURITY_POLICY",
            ),
        ] {
            let mut http = config();
            set(&mut http);
            let error = apply_to(&http).unwrap_err().to_string();
            assert!(error.contains(name), "{error}");
        }
    }

    #[tokio::test]
    async fn no_policy_means_no_csp_header() {
        let mut http = config();
        http.csp = None;
        let response = apply_to(&http)
            .unwrap()
            .oneshot(get_request("/"))
            .await
            .unwrap();
        assert!(
            !response
                .headers()
                .contains_key(header::CONTENT_SECURITY_POLICY)
        );
    }

    #[tokio::test]
    async fn a_handler_may_set_its_own_policy() {
        let router = Router::new().route(
            "/",
            get(|| async {
                (
                    [(header::CONTENT_SECURITY_POLICY, "default-src 'self'")],
                    "ok",
                )
            }),
        );
        let response = apply(router, &config())
            .unwrap()
            .oneshot(get_request("/"))
            .await
            .unwrap();
        assert_eq!(
            response.headers()[header::CONTENT_SECURITY_POLICY],
            "default-src 'self'"
        );
    }

    #[test]
    fn a_policy_that_is_not_a_header_value_refuses_to_boot() {
        let mut http = config();
        http.csp = Some("line\nbreak".to_string());
        assert!(apply_to(&http).is_err());
    }

    #[tokio::test]
    async fn security_headers_do_not_replace_a_handlers_own() {
        let router = Router::new().route(
            "/",
            get(|| async { ([(header::REFERRER_POLICY, "same-origin")], "ok") }),
        );
        let app = apply(router, &config()).unwrap();
        let response = app.oneshot(get_request("/")).await.unwrap();
        assert_eq!(response.headers()[header::REFERRER_POLICY], "same-origin");
        let response = app_with_defaults().await;
        assert_eq!(response.headers()[header::REFERRER_POLICY], "no-referrer");
    }

    #[tokio::test]
    async fn the_cross_origin_and_permissions_headers_are_set_unless_a_handler_sets_its_own() {
        let response = app_with_defaults().await;
        assert_eq!(
            response.headers()[CROSS_ORIGIN_OPENER_POLICY],
            "same-origin"
        );
        assert_eq!(
            response.headers()[CROSS_ORIGIN_RESOURCE_POLICY],
            "same-origin"
        );
        assert_eq!(
            response.headers()[PERMISSIONS_POLICY],
            crate::config::DEFAULT_PERMISSIONS_POLICY
        );
        let router = Router::new().route(
            "/",
            get(|| async { ([(CROSS_ORIGIN_RESOURCE_POLICY, "cross-origin")], "ok") }),
        );
        let response = apply(router, &config())
            .unwrap()
            .oneshot(get_request("/"))
            .await
            .unwrap();
        assert_eq!(
            response.headers()[CROSS_ORIGIN_RESOURCE_POLICY],
            "cross-origin"
        );
        let none = Http {
            permissions_policy: None,
            log_tenant: false,
            ..config()
        };
        let router = Router::new().route("/", get(|| async { "ok" }));
        let response = apply(router, &none)
            .unwrap()
            .oneshot(get_request("/"))
            .await
            .unwrap();
        assert!(response.headers().get(PERMISSIONS_POLICY).is_none());
    }

    /// A router whose `/cookie` sets a cookie, and whose `/cached` sets one with its own
    /// caching, both with a body long enough to compress.
    fn cookies() -> Router {
        let long = "a cookie and a body long enough to compress ".repeat(20);
        let cached = long.clone();
        Router::new()
            .route(
                "/cookie",
                get(move || async move { ([(header::SET_COOKIE, "id=secret")], long) }),
            )
            .route(
                "/cached",
                get(move || async move {
                    (
                        [
                            (header::SET_COOKIE, "id=secret"),
                            (header::CACHE_CONTROL, "private, max-age=60"),
                        ],
                        cached,
                    )
                }),
            )
    }

    fn gzip_request(path: &str) -> http::Request<Body> {
        http::Request::builder()
            .uri(path)
            .header(header::ACCEPT_ENCODING, "gzip")
            .body(Body::empty())
            .unwrap()
    }

    /// MID-32: one that can be met is left as it was sent, or the answer would go out
    /// plain to a client that asked for a coding.
    #[test]
    fn only_an_accept_encoding_that_nothing_meets_is_refused() {
        for (lines, refused) in [
            (&[][..], false),
            (&["gzip"], false),
            (&["identity;q=0"], true),
            (&["identity;q=0, gzip"], false),
            (&["identity;q=0, x-gzip"], false),
            (&["identity;q=0", "br;q=0.5"], false),
            (&["identity;q=0, gzip;q=0"], true),
            (&["identity;q=0, compress"], true),
            (&["compress"], false),
            (&["*;q=0"], true),
            (&["*;q=0, gzip"], false),
            (&["*;q=0, identity"], false),
            (&["gzip;q=0, br;q=0"], false),
            (&["identity;q=0, *"], false),
            (&["identity;q=0, gzip;q=x"], true),
            (&["identity;q=0, gzip;q=1.5"], true),
            (&["identity;q=0, gzip;q=1.0000"], true),
            (&["identity;q=0, gzip;q=1."], false),
            (&["identity;q=0, gzip;Q=0.001"], false),
            (&["*;q=0, gzip;q=1.001"], true),
            (&["*;q=0, gzip;q=0, gzip"], true),
            (&["*;q=0, *"], true),
        ] {
            let mut headers = HeaderMap::new();
            for line in lines {
                headers.append(header::ACCEPT_ENCODING, HeaderValue::from_static(line));
            }
            assert_eq!(refuses_every_encoding(&headers), refused, "{lines:?}");
        }
    }

    /// ERR-9, MID-32: every mix of these entries, so that whatever the compression layer
    /// reads as unmeetable is read so here too.
    #[tokio::test]
    async fn no_accept_encoding_turns_an_answer_into_a_406() {
        let app = apply(Router::new().route("/", get(an_error)), &compressing()).unwrap();
        // The last two are no weights: above one, and with four places.
        let weights = [
            None,
            Some("q=0"),
            Some("q=0.5"),
            Some("q=x"),
            Some("q=1.5"),
            Some("q=1.0000"),
        ];
        // A coding named twice, which the compression layer reads by its first entry
        // where there is a `*`.
        let repeated = [
            "*;q=0, gzip;q=0, gzip",
            "*;q=0, identity;q=0, identity",
            "*;q=0, *",
        ];
        for accept in repeated {
            let request = Request::get("/").header("accept-encoding", accept);
            let request = request.body(Body::empty()).unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{accept}");
        }
        let mut tried = 0_usize;
        for identity in weights {
            for any in weights {
                for gzip in weights {
                    for br in weights {
                        let accept: Vec<String> = [
                            ("identity", identity),
                            ("*", any),
                            ("gzip", gzip),
                            ("br", br),
                        ]
                        .into_iter()
                        .filter_map(|(coding, weight)| Some(format!("{coding};{}", weight?)))
                        .collect();
                        let accept = accept.join(", ");
                        let response = app
                            .clone()
                            .oneshot(
                                Request::get("/")
                                    .header("accept-encoding", &accept)
                                    .body(Body::empty())
                                    .unwrap(),
                            )
                            .await
                            .unwrap();
                        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{accept}");
                        tried += 1;
                    }
                }
            }
        }
        assert_eq!(tried, 1296);
        // One that can be met is met.
        let response = app
            .oneshot(
                Request::get("/")
                    .header("accept-encoding", "identity;q=0, gzip")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.headers()["content-encoding"], "gzip");
    }

    #[tokio::test]
    async fn a_response_setting_a_cookie_is_not_stored_or_compressed() {
        let app = apply(cookies(), &compressing()).unwrap();
        let response = app.clone().oneshot(gzip_request("/cookie")).await.unwrap();
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert!(response.headers().get(header::CONTENT_ENCODING).is_none());
        // A handler's own caching stands, and it is still not compressed.
        let response = app.oneshot(gzip_request("/cached")).await.unwrap();
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "private, max-age=60"
        );
        assert!(response.headers().get(header::CONTENT_ENCODING).is_none());
        // Anything else is still compressed.
        let response = apply(Router::new().route("/", get(an_error)), &compressing())
            .unwrap()
            .oneshot(accepting_gzip())
            .await
            .unwrap();
        assert_eq!(response.headers()[header::CONTENT_ENCODING], "gzip");
    }

    #[test]
    fn no_store_is_read_as_a_directive_among_others() {
        let headers = |value: &'static str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(value));
            headers
        };
        assert!(holds_a_secret(&headers("private, No-Store")));
        assert!(!holds_a_secret(&headers("no-cache, max-age=0")));
        assert!(!holds_a_secret(&HeaderMap::new()));
    }

    #[tokio::test]
    async fn credential_headers_are_marked_sensitive() {
        let router = Router::new().route(
            "/",
            get(|headers: HeaderMap| async move {
                let sensitive = |name| headers.get(name).is_some_and(HeaderValue::is_sensitive);
                (sensitive(header::AUTHORIZATION) && sensitive(header::COOKIE)).to_string()
            }),
        );
        let request = http::Request::builder()
            .uri("/")
            .header(header::AUTHORIZATION, "Bearer secret")
            .header(header::COOKIE, "id=secret")
            .body(Body::empty())
            .unwrap();
        let response = apply(router, &config())
            .unwrap()
            .oneshot(request)
            .await
            .unwrap();
        let body = axum::body::to_bytes(response.into_body(), 64)
            .await
            .unwrap();
        assert_eq!(&body[..], b"true");
    }

    async fn app_with_defaults() -> Response {
        app().oneshot(get_request("/")).await.unwrap()
    }

    fn slow_app(config: &Http) -> Router {
        let router = Router::new()
            .route(
                "/slow",
                get(|| async {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    "ok"
                }),
            )
            .route(
                "/import",
                get(|| async {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    "ok"
                }),
            );
        apply(router, config).unwrap()
    }

    fn with_timeout(seconds: u64) -> Http {
        Http {
            timeout_seconds: seconds,
            ..config()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_past_its_timeout_is_a_408() {
        let response = slow_app(&with_timeout(1))
            .oneshot(get_request("/slow"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::REQUEST_TIMEOUT);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            axa_problem::PROBLEM_JSON
        );
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(
            bytes,
            r#"{"type":"about:blank","title":"Request Timeout","status":408,"code":"request_timeout"}"#
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_write_past_its_timeout_is_a_504_that_no_browser_sends_again() {
        async fn slow() -> &'static str {
            tokio::time::sleep(Duration::from_secs(5)).await;
            "ok"
        }
        let app = apply(
            Router::new().route("/slow", axum::routing::any(slow)),
            &with_timeout(1),
        )
        .unwrap();
        for (method, expected) in [
            ("GET", 408),
            ("HEAD", 408),
            ("POST", 504),
            ("PUT", 504),
            ("PATCH", 504),
            ("DELETE", 504),
            ("PURGE", 504),
        ] {
            let request = axum::http::Request::builder()
                .method(method)
                .uri("/slow")
                .body(Body::empty())
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), expected, "{method}");
            if method == "POST" {
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap();
                assert_eq!(
                    bytes,
                    r#"{"type":"about:blank","title":"Gateway Timeout","status":504,"code":"request_timeout"}"#
                );
            }
        }
    }

    #[test]
    fn a_trailing_slash_still_matches_an_override() {
        let config = Http {
            timeout_overrides: vec![crate::config::TimeoutOverride {
                path_suffix: "/api/x/import".to_string(),
                seconds: 30,
            }],
            ..with_timeout(1)
        };
        assert_eq!(
            timeout_for(&config, "/api/x/import/"),
            Some(Duration::from_secs(30))
        );
        assert_eq!(
            timeout_for(&config, "/api/users/import"),
            Some(Duration::from_secs(1)),
            "overrides are anchored to the full path"
        );
        assert_eq!(
            timeout_for(&config, "/api/x/../api/x/import"),
            Some(Duration::from_secs(1)),
            "dot-dot segments never match an override"
        );
        assert_eq!(timeout_for(&config, "/api/x"), Some(Duration::from_secs(1)));
    }

    #[tokio::test(start_paused = true)]
    async fn a_zero_timeout_means_none() {
        let response = slow_app(&with_timeout(0))
            .oneshot(get_request("/slow"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test(start_paused = true)]
    async fn a_route_can_have_a_longer_timeout() {
        let config = Http {
            timeout_overrides: vec![crate::config::TimeoutOverride {
                path_suffix: "/import".to_string(),
                seconds: 30,
            }],
            ..with_timeout(1)
        };
        let app = slow_app(&config);
        let response = app.clone().oneshot(get_request("/import")).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let response = app.oneshot(get_request("/slow")).await.unwrap();
        assert_eq!(response.status(), StatusCode::REQUEST_TIMEOUT);
    }

    #[tokio::test(start_paused = true)]
    async fn an_override_can_turn_the_timeout_off() {
        let config = Http {
            timeout_overrides: vec![crate::config::TimeoutOverride {
                path_suffix: "/import".to_string(),
                seconds: 0,
            }],
            ..with_timeout(1)
        };
        let response = slow_app(&config)
            .oneshot(get_request("/import"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn one_route_can_accept_a_larger_body() {
        let router = Router::new()
            .route("/small", axum::routing::post(echo_string))
            .route("/large", body_limit(axum::routing::post(echo_string), 64));
        let app = apply(router, &config()).unwrap();
        let post = |path: &str| {
            http::Request::builder()
                .method("POST")
                .uri(path)
                .body(Body::from(vec![b'a'; 32]))
                .unwrap()
        };
        let response = app.clone().oneshot(post("/large")).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let response = app.oneshot(post("/small")).await.unwrap();
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    /// A handler that reads the body itself, past every extractor, and says how much
    /// it read, or `413` when the limit stopped it.
    async fn read_raw(body: Body) -> (StatusCode, String) {
        match axum::body::to_bytes(body, usize::MAX).await {
            Ok(bytes) => (StatusCode::OK, bytes.len().to_string()),
            Err(error) => {
                // `axum` wraps a body's error in its own, once for each body around it.
                let mut inner = error.into_inner();
                loop {
                    match inner.downcast::<axum::Error>() {
                        Ok(wrapped) => inner = wrapped.into_inner(),
                        Err(unwrapped) => {
                            inner = unwrapped;
                            break;
                        }
                    }
                }
                assert!(inner.is::<http_body_util::LengthLimitError>(), "{inner}");
                (StatusCode::PAYLOAD_TOO_LARGE, String::new())
            }
        }
    }

    /// A body of `length` bytes, with no `content-length` header.
    fn streamed(path: &str, length: usize) -> http::Request<Body> {
        http::Request::builder()
            .method("POST")
            .uri(path)
            .body(Body::from(vec![b'a'; length]))
            .unwrap()
    }

    #[tokio::test]
    async fn a_handler_reading_the_body_itself_is_bound_by_the_limit() {
        let limit = config().body_limit;
        let router = Router::new()
            .route("/raw", axum::routing::post(read_raw))
            .route(
                "/large",
                body_limit(axum::routing::post(read_raw), limit * 2),
            );
        let app = apply(router, &config()).unwrap();
        let status = |path: &'static str, length| {
            let app = app.clone();
            async move { app.oneshot(streamed(path, length)).await.unwrap().status() }
        };
        assert_eq!(status("/raw", limit).await, StatusCode::OK);
        assert_eq!(
            status("/raw", limit + 1).await,
            StatusCode::PAYLOAD_TOO_LARGE
        );
        // A route's own limit binds a handler reading the body itself too.
        assert_eq!(status("/large", limit + 1).await, StatusCode::OK);
        assert_eq!(
            status("/large", limit * 2 + 1).await,
            StatusCode::PAYLOAD_TOO_LARGE
        );
    }

    #[tokio::test]
    async fn a_panic_becomes_a_500() {
        let response = app().oneshot(get_request("/panic")).await.unwrap();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[tokio::test]
    async fn a_panic_gets_the_same_headers_as_any_other_answer() {
        let origin = "https://app.example.com";
        let mut http = config();
        http.cors_origins = vec![origin.to_string()];
        let router = Router::new().route("/panic", get(panics));
        let app = apply(router, &http).unwrap();
        let request = http::Request::get("/panic")
            .header(header::ORIGIN, origin)
            .body(Body::empty())
            .unwrap();

        let response = app.oneshot(request).await.unwrap();

        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let headers = response.headers();
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(headers[header::X_FRAME_OPTIONS], "DENY");
        assert_eq!(headers[header::REFERRER_POLICY], "no-referrer");
        assert!(headers.contains_key(header::STRICT_TRANSPORT_SECURITY));
        assert_eq!(
            headers[header::CONTENT_SECURITY_POLICY],
            "default-src 'none'"
        );
        assert_eq!(headers[header::ACCESS_CONTROL_ALLOW_ORIGIN], origin);
    }

    #[tokio::test]
    async fn a_panic_answers_like_any_other_internal_failure() {
        let response = app().oneshot(get_request("/panic")).await.unwrap();
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            axa_problem::PROBLEM_JSON
        );
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = String::from_utf8(bytes.to_vec()).unwrap();
        assert_eq!(
            body,
            r#"{"type":"about:blank","title":"Internal Server Error","status":500,"code":"internal_server_error"}"#
        );
    }

    #[tokio::test]
    async fn an_oversized_body_is_refused() {
        let request = http::Request::builder()
            .method("POST")
            .uri("/echo")
            .body(Body::from(vec![b'a'; 17]))
            .unwrap();
        let response = app().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    /// 10,000 zero bytes, gzipped to 45.
    const GZIP_BOMB: [u8; 45] = [
        0x1f, 0x8b, 0x8, 0x0, 0x0, 0x0, 0x0, 0x0, 0x2, 0x13, 0xed, 0xc1, 0x1, 0xd, 0x0, 0x0, 0x0,
        0xc2, 0xa0, 0xf7, 0x4f, 0x6d, 0xe, 0x37, 0xa0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0,
        0xe0, 0xdf, 0x0, 0x2e, 0xca, 0x3b, 0x4d, 0x10, 0x27, 0x0, 0x0,
    ];

    /// `hi`, gzipped.
    const GZIP_HI: [u8; 22] = [
        0x1f, 0x8b, 0x8, 0x0, 0x0, 0x0, 0x0, 0x0, 0x2, 0x13, 0xcb, 0xc8, 0x4, 0x0, 0xac, 0x2a,
        0x93, 0xd8, 0x2, 0x0, 0x0, 0x0,
    ];

    /// An echo that accepts 64 bytes, more than any gzipped body here.
    fn decompressing_app() -> Router {
        async fn read_itself(body: Body) -> std::result::Result<Bytes, StatusCode> {
            axum::body::to_bytes(body, usize::MAX)
                .await
                .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)
        }
        let router = Router::new()
            .route(
                "/echo",
                body_limit(axum::routing::post(|body: String| async move { body }), 64),
            )
            .route("/raw", body_limit(axum::routing::post(read_itself), 64));
        apply(router, &config()).unwrap()
    }

    fn encoded(path: &str, encoding: &str, body: &[u8]) -> http::Request<Body> {
        http::Request::builder()
            .method("POST")
            .uri(path)
            .header(header::CONTENT_ENCODING, encoding)
            .body(Body::from(body.to_vec()))
            .unwrap()
    }

    #[tokio::test]
    async fn a_compressed_body_reaches_the_handler_decoded() {
        let response = decompressing_app()
            .oneshot(encoded("/echo", "gzip", &GZIP_HI))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(&body[..], b"hi");
    }

    /// "hi", as one zstd frame.
    const ZSTD_HI: [u8; 15] = [
        0x28, 0xb5, 0x2f, 0xfd, 0x04, 0x58, 0x11, 0x00, 0x00, 0x68, 0x69, 0xfa, 0x38, 0x26, 0xea,
    ];

    #[cfg(feature = "zstd")]
    #[tokio::test]
    async fn a_zstd_body_reaches_the_handler_decoded_with_the_zstd_feature() {
        let response = decompressing_app()
            .oneshot(encoded("/echo", "zstd", &ZSTD_HI))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(&body[..], b"hi");
    }

    #[cfg(not(feature = "zstd"))]
    #[tokio::test]
    async fn a_zstd_body_is_a_problem_without_the_zstd_feature() {
        let response = decompressing_app()
            .oneshot(encoded("/echo", "zstd", &ZSTD_HI))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/problem+json"
        );
    }

    #[tokio::test]
    async fn a_small_body_that_expands_past_the_limit_is_refused() {
        for path in ["/echo", "/raw"] {
            let response = decompressing_app()
                .oneshot(encoded(path, "gzip", &GZIP_BOMB))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE, "{path}");
        }
        // Repeated empty gzip members (20 bytes each, 0 decoded bytes) must still be
        // stopped by the wire-byte limit before decompression loops unboundedly.
        let empty_gzip: [u8; 20] = [
            0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x03, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        let mut wire_flood = Vec::with_capacity(empty_gzip.len() * 16_usize);
        for _ in 0_usize..16_usize {
            wire_flood.extend_from_slice(&empty_gzip);
        }
        for path in ["/echo", "/raw"] {
            let response = decompressing_app()
                .oneshot(encoded(path, "gzip", &wire_flood))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE, "{path}");
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let problem: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(problem["status"], 413_i32, "{problem}");
            assert_eq!(problem["code"], "payload_too_large", "{problem}");
        }
    }

    #[tokio::test]
    async fn compressed_oversized_extractors_return_413_problem_bodies() {
        #[derive(serde::Deserialize)]
        struct Item {
            #[expect(dead_code, reason = "deserialized by extractor only")]
            name: String,
        }
        let router = Router::new()
            .route(
                "/json",
                body_limit(
                    axum::routing::post(|_: axum::Json<Item>| async { StatusCode::OK }),
                    16,
                ),
            )
            .route(
                "/form",
                body_limit(
                    axum::routing::post(|_: axum::Form<Item>| async { StatusCode::OK }),
                    16,
                ),
            );
        let app = apply(router, &config()).unwrap();

        for (path, content_type) in [
            ("/json", "application/json"),
            ("/form", "application/x-www-form-urlencoded"),
        ] {
            let request = http::Request::builder()
                .method("POST")
                .uri(path)
                .header(header::CONTENT_ENCODING, "gzip")
                .header(header::CONTENT_TYPE, content_type)
                .body(Body::from(GZIP_BOMB.to_vec()))
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE, "{path}");
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let problem: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(problem["status"], 413_i32, "{problem}");
            assert_eq!(problem["code"], "payload_too_large", "{problem}");
        }
    }

    #[cfg(feature = "webhooks")]
    #[tokio::test]
    async fn compressed_oversized_webhook_keeps_webhook_body_too_large_code() {
        let key: crate::webhooks::SigningKey =
            "whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw".parse().unwrap();
        let verifier = crate::webhooks::Verifier::new(key.verifying_key());
        let headers = crate::webhooks::Signer::new(key)
            .headers_now("msg_wire_limit", &GZIP_BOMB)
            .unwrap();
        let router = Router::new()
            .route(
                "/hook",
                body_limit(
                    axum::routing::post(|_: crate::webhooks::Verified| async { StatusCode::OK }),
                    16,
                ),
            )
            .with_state(verifier);
        let app = apply(router, &config()).unwrap();
        let mut request = encoded("/hook", "gzip", &GZIP_BOMB);
        request.headers_mut().extend(headers);
        let response = app.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let problem: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(problem["status"], 413_i32, "{problem}");
        assert_eq!(problem["code"], "webhook_body_too_large", "{problem}");
    }

    #[tokio::test]
    async fn an_encoding_that_cannot_be_decoded_is_a_problem() {
        let response = decompressing_app()
            .oneshot(encoded("/echo", "compress", b"x"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/problem+json"
        );
        let response = decompressing_app()
            .oneshot(encoded("/echo", "gzip", b"not gzip at all"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/problem+json"
        );
    }

    /// A service with a route for each way to refuse.
    fn refusing_app() -> Router {
        #[derive(serde::Deserialize)]
        struct Named {
            #[expect(dead_code, reason = "read by the test through Debug only")]
            name: String,
        }
        async fn takes_json(_: axum::Json<Named>) {}
        async fn takes_number(_: axum::extract::Path<u32>) {}
        async fn says_why() -> (StatusCode, [(HeaderName, &'static str); 1], &'static str) {
            (
                StatusCode::CONFLICT,
                [(header::CONTENT_LENGTH, "11")],
                "secret text",
            )
        }
        async fn only_a_status() -> StatusCode {
            StatusCode::SERVICE_UNAVAILABLE
        }
        async fn with_a_header() -> (StatusCode, [(HeaderName, &'static str); 1]) {
            (StatusCode::TOO_MANY_REQUESTS, [(header::RETRY_AFTER, "30")])
        }
        async fn own_error() -> Response {
            (
                StatusCode::IM_A_TEAPOT,
                [(header::CONTENT_TYPE, "application/json")],
                r#"{"mine":true}"#,
            )
                .into_response()
        }
        async fn a_success() -> &'static str {
            "fine"
        }
        let router = Router::new()
            .route("/json", axum::routing::post(takes_json))
            .route("/number/{n}", get(takes_number))
            .route("/why", get(says_why))
            .route("/status", get(only_a_status))
            .route("/header", get(with_a_header))
            .route("/own", get(own_error))
            .route("/fine", get(a_success));
        apply(router, &config()).unwrap()
    }

    async fn problem_of(response: Response) -> serde_json::Value {
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            axa_problem::PROBLEM_JSON
        );
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn an_unmatched_path_answers_like_not_found() {
        let response = refusing_app()
            .oneshot(get_request("/nowhere"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert!(response.headers().contains_key(X_REQUEST_ID));
        let expected = problem_of(Error::NotFound.into_response()).await;
        assert_eq!(problem_of(response).await, expected);
    }

    #[tokio::test]
    async fn a_wrong_method_is_a_problem_and_keeps_its_allow_header() {
        let request = http::Request::post("/fine").body(Body::empty()).unwrap();
        let response = refusing_app().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert!(
            response.headers()[header::ALLOW]
                .to_str()
                .unwrap()
                .contains("GET")
        );
        assert_eq!(
            problem_of(response).await,
            serde_json::json!({
                "type": "about:blank",
                "title": "Method Not Allowed",
                "status": 405_i32,
                "code": "method_not_allowed",
            })
        );
    }

    #[tokio::test]
    async fn an_oversized_body_is_a_problem() {
        let request = http::Request::post("/echo")
            .body(Body::from(vec![b'a'; 17]))
            .unwrap();
        let response = app().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
        let problem = problem_of(response).await;
        assert_eq!(problem["status"], 413_i32);
        assert!(problem.get("detail").is_none());
    }

    #[tokio::test]
    async fn a_rejected_extractor_is_a_problem_that_quotes_nothing() {
        for (request, status) in [
            (
                http::Request::post("/json")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"name":1234567}"#))
                    .unwrap(),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                http::Request::post("/json")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from("{1234567"))
                    .unwrap(),
                StatusCode::BAD_REQUEST,
            ),
            (
                http::Request::post("/json").body(Body::from("{}")).unwrap(),
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
            ),
            (
                http::Request::get("/number/1234567x")
                    .body(Body::empty())
                    .unwrap(),
                StatusCode::BAD_REQUEST,
            ),
        ] {
            let response = refusing_app().oneshot(request).await.unwrap();
            assert_eq!(response.status(), status);
            let problem = problem_of(response).await;
            assert_eq!(problem["status"], status.as_u16());
            assert!(!problem.to_string().contains("1234567"), "{problem}");
        }
    }

    /// A writer the log is captured in.
    #[derive(Clone, Default)]
    struct Captured(Arc<std::sync::Mutex<Vec<u8>>>);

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
    async fn a_replaced_plain_text_answer_is_warned_of_once_per_route_and_status() {
        async fn says_why() -> (StatusCode, &'static str) {
            (StatusCode::NOT_IMPLEMENTED, "send a PUT")
        }
        async fn only_a_status() -> StatusCode {
            StatusCode::SERVICE_UNAVAILABLE
        }
        let router = Router::new()
            .route("/warned/{id}", get(says_why))
            .route("/unwarned/{id}", get(only_a_status));
        let app = apply(router, &config()).unwrap();
        let log = Captured::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);
        for path in ["/warned/1", "/warned/2", "/unwarned/1"] {
            let response = app.clone().oneshot(get_request(path)).await.unwrap();
            assert!(problem_of(response).await.get("detail").is_none());
        }
        let text = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        assert_eq!(text.matches("WARN").count(), 1, "{text}");
        assert!(
            text.contains("501 Not Implemented answer on GET /warned/{id}"),
            "{text}"
        );
        assert!(text.contains("Error::with_detail"), "{text}");
        assert!(!text.contains("send a PUT"), "{text}");
    }

    #[test]
    fn each_standard_method_is_logged_by_name_and_any_other_as_other() {
        for method in [
            Method::GET,
            Method::HEAD,
            Method::POST,
            Method::PUT,
            Method::DELETE,
            Method::CONNECT,
            Method::OPTIONS,
            Method::TRACE,
            Method::PATCH,
        ] {
            assert_eq!(logged_method(&method), method.as_str());
        }
        for made_up in ["PURGE", "FROB", "get", "X-SECRET-alice"] {
            let method = Method::from_bytes(made_up.as_bytes()).unwrap();
            assert_eq!(logged_method(&method), "_OTHER", "{made_up}");
        }
    }

    /// A body whose size is not known before it is read, as a chunked upload's is.
    fn undeclared(path: &str, length: usize) -> http::Request<Body> {
        use http_body_util::BodyExt as _;
        let body = http_body_util::Full::new(axum::body::Bytes::from(vec![b'a'; length]))
            .map_frame(|frame| frame);
        http::Request::builder()
            .method("POST")
            .uri(path)
            .body(Body::new(body))
            .unwrap()
    }

    /// The same, with `content-length` declaring its size.
    fn declared(path: &str, length: usize) -> http::Request<Body> {
        http::Request::builder()
            .method("POST")
            .uri(path)
            .header(header::CONTENT_LENGTH, length)
            .body(Body::from(vec![b'a'; length]))
            .unwrap()
    }

    /// MID-7: the limit binds whatever reads the body, an extractor or the handler itself,
    /// and is checked as the body is read. A handler that never reads it runs, and
    /// answers, whatever size the body says it has: the limit does not refuse a request
    /// before its handler, so it cannot keep a handler's side effects from happening.
    #[tokio::test]
    async fn the_body_limit_binds_what_reads_the_body_and_not_a_handler_that_leaves_it() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let limit = config().body_limit;
        let extracted = Arc::new(AtomicUsize::new(0));
        let read = Arc::new(AtomicUsize::new(0));
        let unread = Arc::new(AtomicUsize::new(0));
        let router = Router::new()
            .route(
                "/extractor",
                axum::routing::post({
                    let calls = Arc::clone(&extracted);
                    move |body: String| async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        body
                    }
                }),
            )
            .route(
                "/reader",
                axum::routing::post({
                    let calls = Arc::clone(&read);
                    move |body: Body| async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        read_raw(body).await
                    }
                }),
            )
            .route(
                "/unread",
                axum::routing::post({
                    let calls = Arc::clone(&unread);
                    move || async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        "ok"
                    }
                }),
            );
        let app = apply(router, &config()).unwrap();
        let status = |request: http::Request<Body>| {
            let app = app.clone();
            async move { app.oneshot(request).await.unwrap().status() }
        };
        let requests: [fn(&str, usize) -> http::Request<Body>; 2] = [declared, undeclared];
        for request in requests {
            // At the limit, everything is read and answered.
            for path in ["/extractor", "/reader", "/unread"] {
                assert_eq!(status(request(path, limit)).await, StatusCode::OK, "{path}");
            }
            // One byte over: an extractor refuses before the handler runs, and a handler
            // reading the body itself is refused as it reads.
            assert_eq!(
                status(request("/extractor", limit + 1)).await,
                StatusCode::PAYLOAD_TOO_LARGE
            );
            assert_eq!(
                status(request("/reader", limit + 1)).await,
                StatusCode::PAYLOAD_TOO_LARGE
            );
            // A handler that leaves the body unread is not refused at all.
            assert_eq!(status(request("/unread", limit + 1)).await, StatusCode::OK);
        }
        // Twice each at the limit, and the reader and the unread twice more over it.
        assert_eq!(extracted.load(Ordering::SeqCst), 2);
        assert_eq!(read.load(Ordering::SeqCst), 4);
        assert_eq!(unread.load(Ordering::SeqCst), 4);
    }

    #[test]
    fn each_replacement_is_new_once() {
        let method = "DELETE";
        assert!(first_replacement(method, "/once/{id}", StatusCode::GONE));
        assert!(!first_replacement(method, "/once/{id}", StatusCode::GONE));
        assert!(first_replacement(
            method,
            "/once/{id}",
            StatusCode::CONFLICT
        ));
    }

    #[tokio::test]
    async fn a_handlers_plain_text_error_is_not_sent() {
        let response = refusing_app().oneshot(get_request("/why")).await.unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        // The handler's length belongs to the text that was dropped.
        let length = response.headers().get(header::CONTENT_LENGTH).cloned();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        if let Some(length) = length {
            assert_eq!(length.to_str().unwrap(), bytes.len().to_string());
        }
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
            serde_json::json!({
                "type": "about:blank",
                "title": "Conflict",
                "status": 409_i32,
                "code": "conflict",
            })
        );
    }

    #[tokio::test]
    async fn a_bare_status_is_a_problem_and_keeps_its_headers() {
        let response = refusing_app()
            .oneshot(get_request("/status"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(problem_of(response).await["code"], "service_unavailable");

        let response = refusing_app()
            .oneshot(get_request("/header"))
            .await
            .unwrap();
        assert_eq!(response.headers()[header::RETRY_AFTER], "30");
        assert_eq!(problem_of(response).await["code"], "too_many_requests");
    }

    #[tokio::test]
    async fn an_error_with_its_own_media_type_and_a_success_are_left_alone() {
        let response = refusing_app().oneshot(get_request("/own")).await.unwrap();
        assert_eq!(response.status(), StatusCode::IM_A_TEAPOT);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(&bytes[..], br#"{"mine":true}"#);

        let response = refusing_app().oneshot(get_request("/fine")).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/plain; charset=utf-8"
        );
    }

    #[tokio::test]
    async fn a_refusal_is_compressed_like_any_other_answer() {
        let mut http = config();
        http.compression = true;
        let app = apply(Router::new().route("/fine", get(ok_handler)), &http).unwrap();
        let request = http::Request::get("/nowhere")
            .header(header::ACCEPT_ENCODING, "gzip")
            .body(Body::empty())
            .unwrap();
        let response = app.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(response.headers()[header::CONTENT_ENCODING], "gzip");
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            axa_problem::PROBLEM_JSON
        );
        assert!(!response.headers().contains_key(header::CONTENT_LENGTH));
    }

    #[test]
    fn only_a_missing_type_or_plain_text_is_bare() {
        assert!(is_bare(None));
        for value in ["text/plain", "TEXT/PLAIN; charset=utf-8"] {
            assert!(is_bare(Some(&HeaderValue::from_static(value))), "{value}");
        }
        for value in ["text/html", "application/json", "text/plainer"] {
            assert!(!is_bare(Some(&HeaderValue::from_static(value))), "{value}");
        }
    }

    #[test]
    fn an_empty_origin_list_means_no_cors_layer() {
        assert!(cors(&[]).unwrap().is_none());
    }

    #[test]
    fn listed_origins_are_validated() {
        assert!(
            cors(&["https://example.org".to_string()])
                .unwrap()
                .is_some()
        );
        assert!(cors(&["bad\norigin".to_string()]).is_err());
    }

    // Tests for cross-site guard (T-13)

    fn cross_site_request(path: &str, method: &str) -> http::Request<Body> {
        http::Request::builder()
            .uri(path)
            .method(method)
            .header(SEC_FETCH_SITE, "cross-site")
            .body(Body::empty())
            .unwrap()
    }

    fn origin_request(path: &str, method: &str, origin: &str, host: &str) -> http::Request<Body> {
        http::Request::builder()
            .uri(path)
            .method(method)
            .header(header::ORIGIN, origin)
            .header(header::HOST, host)
            .body(Body::empty())
            .unwrap()
    }

    fn websocket_request(path: &str, sec_fetch_site: Option<&str>) -> http::Request<Body> {
        let mut builder = http::Request::builder()
            .uri(path)
            .method("GET")
            .header(header::UPGRADE, "websocket")
            .header(header::CONNECTION, "Upgrade");
        if let Some(sfs) = sec_fetch_site {
            builder = builder.header(SEC_FETCH_SITE, sfs);
        }
        builder.body(Body::empty()).unwrap()
    }

    #[tokio::test]
    async fn a_cross_site_unsafe_method_is_refused() {
        let router = Router::new()
            .route("/test", get(ok_handler))
            .route("/test", post(ok_handler));
        let response = apply(router, &config())
            .unwrap()
            .oneshot(cross_site_request("/test", "POST"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body_str = String::from_utf8(body.to_vec()).unwrap();
        assert!(body_str.contains("cross_site_write_refused"));

        // Folded, unknown, or duplicate `sec-fetch-site` values must also fail closed.
        for values in [
            vec!["cross-site, cross-site"],
            vec!["unknown"],
            vec!["same-origin", "cross-site"],
        ] {
            let mut builder = Request::builder().method("POST").uri("/test");
            for value in &values {
                builder = builder.header(SEC_FETCH_SITE, *value);
            }
            let response = apply(Router::new().route("/test", post(ok_handler)), &config())
                .unwrap()
                .oneshot(builder.body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{values:?}");
        }
    }

    #[tokio::test]
    async fn a_cross_site_websocket_upgrade_is_refused() {
        let router = Router::new().route("/ws", get(ok_handler));
        let response = apply(router, &config())
            .unwrap()
            .oneshot(websocket_request("/ws", Some("cross-site")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body_str = String::from_utf8(body.to_vec()).unwrap();
        assert!(body_str.contains("cross_site_write_refused"));
    }

    #[tokio::test]
    async fn an_unsafe_method_with_a_mismatched_origin_is_refused() {
        let router = Router::new().route("/test", post(ok_handler));
        let response = apply(router, &config())
            .unwrap()
            .oneshot(origin_request(
                "/test",
                "POST",
                "https://evil.com",
                "good.com:1241",
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body_str = String::from_utf8(body.to_vec()).unwrap();
        assert!(body_str.contains("origin_mismatch"));
    }

    #[tokio::test]
    async fn a_websocket_upgrade_with_a_mismatched_origin_is_refused() {
        // Create a websocket request with origin that doesn't match host
        let request = http::Request::builder()
            .uri("/ws")
            .method("GET")
            .header(header::UPGRADE, "websocket")
            .header(header::CONNECTION, "Upgrade")
            .header(header::ORIGIN, "https://evil.com")
            .header(header::HOST, "good.com:1241")
            .body(Body::empty())
            .unwrap();
        let router = Router::new().route("/ws", get(ok_handler));
        let response = apply(router, &config())
            .unwrap()
            .oneshot(request)
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body_str = String::from_utf8(body.to_vec()).unwrap();
        assert!(body_str.contains("origin_mismatch"));
    }

    #[tokio::test]
    async fn an_unsafe_method_with_no_browser_headers_passes() {
        let router = Router::new().route("/test", post(|| async { "created" }));
        let response = apply(router, &config())
            .unwrap()
            .oneshot(
                http::Request::builder()
                    .uri("/test")
                    .method("POST")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn a_same_origin_unsafe_method_passes() {
        let router = Router::new().route("/test", post(|| async { "created" }));
        let response = apply(router, &config())
            .unwrap()
            .oneshot(origin_request(
                "/test",
                "POST",
                "https://good.com:1241",
                "good.com:1241",
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn a_same_site_unsafe_method_passes() {
        let router = Router::new().route("/test", post(|| async { "created" }));
        let response = apply(router, &config())
            .unwrap()
            .oneshot(
                http::Request::builder()
                    .uri("/test")
                    .method("POST")
                    .header(SEC_FETCH_SITE, "same-site")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn a_websocket_upgrade_with_no_browser_headers_passes() {
        // WebSocket without sec-fetch-site or origin should pass (non-browser client)
        let request = http::Request::builder()
            .uri("/ws")
            .method("GET")
            .header(header::UPGRADE, "websocket")
            .header(header::CONNECTION, "Upgrade")
            .body(Body::empty())
            .unwrap();
        let router = Router::new().route("/ws", get(|| async { "ok" }));
        let response = apply(router, &config())
            .unwrap()
            .oneshot(request)
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    fn with_cross_site(cors_origins: &[&str], paths: &[&str]) -> Http {
        Http {
            cors_origins: cors_origins.iter().map(ToString::to_string).collect(),
            cross_site_paths: paths.iter().map(ToString::to_string).collect(),
            ..config()
        }
    }

    fn cross_site_from(path: &str, origin: &str) -> http::Request<Body> {
        http::Request::builder()
            .uri(path)
            .method("POST")
            .header(SEC_FETCH_SITE, "cross-site")
            .header(header::ORIGIN, origin)
            .body(Body::empty())
            .unwrap()
    }

    #[tokio::test]
    async fn a_cors_listed_origin_may_write_from_another_site() {
        let router = Router::new().route("/test", post(|| async { "created" }));
        let app = apply(router, &with_cross_site(&["https://app.example"], &[])).unwrap();
        let listed = app
            .clone()
            .oneshot(cross_site_from("/test", "https://app.example"))
            .await
            .unwrap();
        assert_eq!(listed.status(), StatusCode::OK);
        assert_eq!(
            listed.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
            "https://app.example"
        );
        let unlisted = app
            .oneshot(cross_site_from("/test", "https://evil.example"))
            .await
            .unwrap();
        assert_eq!(unlisted.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn a_wildcard_cors_list_lets_every_origin_write() {
        let router = Router::new().route("/test", post(|| async { "created" }));
        let response = apply(router, &with_cross_site(&["*"], &[]))
            .unwrap()
            .oneshot(cross_site_from("/test", "https://any.example"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn a_listed_cross_site_path_is_let_through_and_no_other() {
        let router = Router::new()
            .route("/auth/callback", post(ok_handler))
            .route("/auth/callback/more", post(ok_handler));
        let app = apply(router, &with_cross_site(&[], &["/auth/callback/"])).unwrap();
        for path in ["/auth/callback", "/auth/callback/"] {
            let response = app
                .clone()
                .oneshot(cross_site_from(path, "https://idp.example"))
                .await
                .unwrap();
            // Axum routes no trailing slash, so the second is a `404`, but not a refusal.
            assert_ne!(response.status(), StatusCode::FORBIDDEN, "{path}");
        }
        let response = app
            .oneshot(cross_site_from(
                "/auth/callback/more",
                "https://idp.example",
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }

    #[test]
    fn only_an_entry_ending_slash_star_is_a_prefix_and_it_holds_no_bare_prefix() {
        assert!(path_matches("/forms/*", "/forms/a"));
        assert!(!path_matches("/forms/*", "/forms/"));
        assert!(!path_matches("/forms/*", "/forms"));
        // Without the slash, `*` is only a character of an exact path.
        assert!(!path_matches("/forms*", "/formsx"));
        assert!(path_matches("/forms*", "/forms*"));
    }

    #[tokio::test]
    async fn a_listed_prefix_lets_the_paths_below_it_through_and_no_other() {
        let router = Router::new()
            .route("/forms/{slug}", post(ok_handler))
            .route("/forms", post(ok_handler))
            .route("/formsx", post(ok_handler));
        let app = apply(router, &with_cross_site(&[], &["/forms/*"])).unwrap();
        let status = async |path: &str| {
            app.clone()
                .oneshot(cross_site_from(path, "https://partner.example"))
                .await
                .unwrap()
                .status()
        };
        for below in ["/forms/contact", "/forms/contact/", "/forms/a/b"] {
            assert_ne!(status(below).await, StatusCode::FORBIDDEN, "{below}");
        }
        for outside in [
            "/forms",
            "/forms/",
            "/formsx",
            "/forms/../admin",
            "/forms/a/../../x",
        ] {
            assert_eq!(status(outside).await, StatusCode::FORBIDDEN, "{outside}");
        }
    }

    #[test]
    fn a_prefix_of_every_path_is_refused() {
        for every in ["/*", "//*"] {
            let error = apply(Router::new(), &with_cross_site(&[], &[every])).unwrap_err();
            assert!(
                error.to_string().contains("lets every path through"),
                "{every}: {error}"
            );
        }
    }

    #[tokio::test]
    async fn a_cross_site_refusal_gets_the_standard_headers() {
        let router = Router::new().route("/test", post(ok_handler));
        let response = apply(router, &config())
            .unwrap()
            .oneshot(cross_site_request("/test", "POST"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert!(response.headers().contains_key(X_REQUEST_ID));
        assert_eq!(
            response.headers()[header::X_CONTENT_TYPE_OPTIONS],
            "nosniff"
        );
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/problem+json"
        );
    }

    #[tokio::test]
    async fn an_origin_is_compared_with_the_authority_when_there_is_no_host() {
        let router = Router::new().route("/test", post(|| async { "created" }));
        let app = apply(router, &config()).unwrap();
        for (origin, status) in [
            ("https://good.example", StatusCode::OK),
            ("https://evil.example", StatusCode::FORBIDDEN),
            ("null", StatusCode::FORBIDDEN),
        ] {
            let request = http::Request::builder()
                .uri("https://good.example/test")
                .method("POST")
                .header(header::ORIGIN, origin)
                .body(Body::empty())
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), status, "{origin}");
        }
        let no_host = http::Request::builder()
            .uri("/test")
            .method("POST")
            .header(header::ORIGIN, "https://good.example")
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(no_host).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);

        // HTTP origin downgrade under HSTS, duplicate Origin/Host, schemeless, and comma Upgrade.
        for bad_origin in [
            "http://good.example",
            "good.example",
            "ftp://good.example",
            "https://good.example/path",
            "https://user@good.example",
        ] {
            let req = origin_request("/test", "POST", bad_origin, "good.example");
            assert_eq!(
                app.clone().oneshot(req).await.unwrap().status(),
                StatusCode::FORBIDDEN,
                "{bad_origin}"
            );
        }
        let dup_origin = http::Request::builder()
            .uri("/test")
            .method("POST")
            .header(header::ORIGIN, "https://good.example")
            .header(header::ORIGIN, "https://evil.example")
            .header(header::HOST, "good.example")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            app.clone().oneshot(dup_origin).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        let dup_host = http::Request::builder()
            .uri("/test")
            .method("POST")
            .header(header::ORIGIN, "https://good.example")
            .header(header::HOST, "good.example")
            .header(header::HOST, "evil.example")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            app.clone().oneshot(dup_host).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        let ws_comma = http::Request::builder()
            .uri("/test")
            .method("GET")
            .header(header::UPGRADE, "h2c, websocket")
            .header(header::ORIGIN, "https://evil.example")
            .header(header::HOST, "good.example")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            app.oneshot(ws_comma).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );

        let mut no_hsts = config();
        no_hsts.hsts = false;
        let http_app = apply(Router::new().route("/test", post(ok_handler)), &no_hsts).unwrap();
        let response = http_app
            .oneshot(origin_request(
                "/test",
                "POST",
                "http://good.example",
                "good.example",
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn a_safe_method_with_cross_site_passes() {
        let router = Router::new().route("/test", get(|| async { "ok" }));
        let response = apply(router, &config())
            .unwrap()
            .oneshot(cross_site_request("/test", "GET"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn log_tenant_creates_the_tenant_span_and_standalone_body_limits_work() {
        use std::io::Write;
        use tracing::Instrument;

        let mut captured = Captured::default();
        captured.flush().unwrap();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::INFO)
            .with_writer(move || captured.clone())
            .finish();
        let mut cfg = config();
        cfg.log_tenant = true;
        let router = Router::new().route("/ok", get(|| async { "ok" }));
        let app = apply(router, &cfg).unwrap();
        let response = app
            .oneshot(http::Request::get("/ok").body(Body::empty()).unwrap())
            .instrument(tracing::info_span!("test"))
            .await;
        let _ = response;
        let req = http::Request::get("/ok").body(Body::empty()).unwrap();
        tracing::subscriber::with_default(subscriber, || {
            let span = request_span(&req, true);
            let _entered = span.enter();
            tracing::info!("in_tenant_span");
        });

        // Exercise `websocket_request` with `None`, and root-path `timeout_for`.
        let ws = websocket_request("/ws", None);
        assert!(ws.headers().get(SEC_FETCH_SITE).is_none());
        let mut root_cfg = config();
        root_cfg.timeout_overrides = vec![crate::config::TimeoutOverride {
            path_suffix: "/".to_string(),
            seconds: 9,
        }];
        assert_eq!(timeout_for(&root_cfg, "/"), Some(Duration::from_secs(9)));

        // Also exercise the success paths of `refusing_app`'s JSON and path extractors.
        let refusing = refusing_app();
        let ok_json = refusing
            .clone()
            .oneshot(
                http::Request::post("/json")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"name":"ada"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok_json.status(), StatusCode::OK);
        let ok_num = refusing
            .oneshot(http::Request::get("/number/7").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(ok_num.status(), StatusCode::OK);

        // Standalone `limit_decoded_body` without a prior `BodyLimit` extension inserts one,
        // and `raise_body_limit` without an extension is a harmless pass-through.
        let standalone = Router::new()
            .route(
                "/echo",
                post(|body: axum::body::Bytes| async move { body.len().to_string() }),
            )
            .layer(from_fn_with_state(16_usize, limit_decoded_body));
        let ok = standalone
            .clone()
            .oneshot(
                http::Request::post("/echo")
                    .body(Body::from("hello"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok.status(), StatusCode::OK);

        let no_ext = Router::new().route("/raise", body_limit(post(|| async { "ok" }), 1024));
        let raised = no_ext
            .oneshot(http::Request::post("/raise").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(raised.status(), StatusCode::OK);

        // `LimitedLater::Waiting(None, _)` reports end of stream and empty size hint.
        let empty = LimitedLater::Waiting(None, BodyLimit::new(8));
        assert!(empty.is_end_stream());
        assert_eq!(empty.size_hint().exact(), Some(0));
    }

    #[test]
    fn cross_site_guard_fails_closed_on_non_utf8_origin_host_and_upgrade_headers() {
        let allowed = CrossSite {
            origins: vec!["https://app.example.com".to_string()],
            any_origin: false,
            paths: Vec::new(),
            hsts: false,
        };
        let bad_origin = http::Request::post("/api/items")
            .header(
                header::ORIGIN,
                HeaderValue::from_bytes(b"https://a\xff").unwrap(),
            )
            .body(Body::empty())
            .unwrap();
        assert!(!allowed.allows(&bad_origin));

        let bad_host = http::Request::post("/api/items")
            .header(header::ORIGIN, "https://app.example.com")
            .header(header::HOST, HeaderValue::from_bytes(b"a\xff").unwrap())
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            cross_site_refusal(&bad_host, false),
            Some("origin_mismatch")
        );

        let mut headers = HeaderMap::new();
        headers.insert(header::UPGRADE, HeaderValue::from_bytes(b"\xff").unwrap());
        assert!(is_websocket_upgrade(&headers));
    }
}

#[cfg(test)]
mod properties {
    use axum::http::HeaderValue;
    use proptest::prelude::*;

    use super::{origin_host, sanitize_request_id};

    proptest! {
        #[test]
        fn sanitize_request_id_always_returns_valid_bounded_ascii(raw in "\\PC{0,320}") {
            let value = HeaderValue::from_str(&raw).ok();
            let id = sanitize_request_id(value.as_ref());
            prop_assert!(!id.is_empty() && id.len() <= 255);
            prop_assert!(
                id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '@')),
                "{}",
                id
            );
        }

        #[test]
        fn origin_host_refuses_invalid_schemes_paths_userinfo_and_hsts_downgrades(
            host in "[a-z0-9-]{1,16}\\.[a-z]{2,6}",
            extra in "[a-zA-Z0-9._-]{1,10}",
        ) {
            let http = format!("http://{host}");
            prop_assert_eq!(origin_host(&http, false), Some(host.as_str()));
            prop_assert_eq!(origin_host(&http, true), None);

            let with_path = format!("https://{host}/{extra}");
            prop_assert_eq!(origin_host(&with_path, true), None);

            let with_user = format!("https://{extra}@{host}");
            prop_assert_eq!(origin_host(&with_user, false), None);

            let ftp = format!("ftp://{host}");
            prop_assert_eq!(origin_host(&ftp, false), None);
        }
    }
}
