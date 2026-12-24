//! Header-based API version negotiation.
//!
//! URLs carry no version. A client asks for one with an `Accepts-version`
//! header, and every `/api` response says which version served it.
//!
//! | Request | Result |
//! |---|---|
//! | No header, or an empty one | The current version |
//! | A supported version, or its bare major such as `1` | That version |
//! | Anything else | `406 Not Acceptable`, as an RFC 9457 problem naming what is supported |
//!
//! ```
//! use axa_accepts_version_negotiation::resolve_version;
//!
//! assert_eq!(resolve_version(None), Ok("1.0"));
//! assert_eq!(resolve_version(Some("1")), Ok("1.0"));
//! assert!(resolve_version(Some("9.9")).is_err());
//! ```

use axa_problem::Problem;
use axum::{
    extract::{OriginalUri, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header::VARY},
    middleware::Next,
    response::{IntoResponse, Response},
};

/// The request and response header.
pub const VERSION_HEADER: &str = "accepts-version";

/// The version served when a request names none.
pub const CURRENT_API_VERSION: &str = "1.0";

/// Every version served.
pub const SUPPORTED_API_VERSIONS: &[&str] = &["1.0"];

/// The current API version is not among the supported ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CurrentNotSupported;

impl std::fmt::Display for CurrentNotSupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the current API version must be supported")
    }
}

impl std::error::Error for CurrentNotSupported {}

/// The versions a service serves, for when it serves more than `1.0`.
///
/// ```
/// use axa_accepts_version_negotiation::ApiVersions;
///
/// let versions = ApiVersions::new("2.0", &["2.0", "1.0"])?;
/// assert_eq!(versions.resolve(None), Ok("2.0"));
/// assert_eq!(versions.resolve(Some("1")), Ok("1.0"));
/// assert!(versions.resolve(Some("3")).is_err());
/// # Ok::<(), axa_accepts_version_negotiation::CurrentNotSupported>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApiVersions {
    current: &'static str,
    supported: &'static [&'static str],
}

impl Default for ApiVersions {
    fn default() -> Self {
        Self {
            current: CURRENT_API_VERSION,
            supported: SUPPORTED_API_VERSIONS,
        }
    }
}

impl ApiVersions {
    /// Serve `supported`, with `current` for a request that names none. A bare major
    /// means the first version listed with that major, so list the newest first.
    ///
    /// # Errors
    ///
    /// [`CurrentNotSupported`] if `supported` does not hold `current`. This is fixed in
    /// code, so it is a mistake to find at boot rather than on a request.
    pub fn new(
        current: &'static str,
        supported: &'static [&'static str],
    ) -> Result<Self, CurrentNotSupported> {
        if supported.contains(&current) {
            Ok(Self { current, supported })
        } else {
            Err(CurrentNotSupported)
        }
    }

    /// Resolve a requested version to a supported one.
    ///
    /// # Errors
    ///
    /// Returns the trimmed, lowercased request when no supported version matches.
    pub fn resolve(&self, requested: Option<&str>) -> Result<&'static str, String> {
        let Some(raw) = requested else {
            return Ok(self.current);
        };
        let want = raw.trim().to_ascii_lowercase();
        if want.is_empty() {
            return Ok(self.current);
        }
        self.supported
            .iter()
            .copied()
            .find(|&version| {
                version.eq_ignore_ascii_case(&want)
                    || version
                        .split_once('.')
                        .is_some_and(|(major, _)| major == want)
            })
            .ok_or(want)
    }
}

/// Resolve a requested version to a supported one, of the default versions.
///
/// # Errors
///
/// Returns the trimmed, lowercased request when no supported version matches.
pub fn resolve_version(requested: Option<&str>) -> Result<&'static str, String> {
    ApiVersions::default().resolve(requested)
}

/// Whether `path` is under the versioned `/api` surface. FHIR, health, and
/// documentation routes are not.
#[must_use]
pub fn is_versioned_path(path: &str) -> bool {
    path == "/api" || path.starts_with("/api/")
}

/// Middleware that negotiates the default versions for `/api` paths.
pub async fn require_version_mw(req: Request, next: Next) -> Response {
    negotiate(ApiVersions::default(), req, next).await
}

/// [`require_version_mw`] for a service's own versions, as state.
pub async fn negotiate_versions(
    State(versions): State<ApiVersions>,
    req: Request,
    next: Next,
) -> Response {
    negotiate(versions, req, next).await
}

const MAX_REQUESTED_VERSION_BYTES: usize = 64;

async fn negotiate(versions: ApiVersions, req: Request, next: Next) -> Response {
    // Under `Router::nest` the request's own URI has lost the prefix.
    let path = req
        .extensions()
        .get::<OriginalUri>()
        .map_or_else(|| req.uri().path(), |uri| uri.path());
    if !is_versioned_path(path) {
        return next.run(req).await;
    }
    let mut values = req.headers().get_all(VERSION_HEADER).iter();
    let first = values.next();
    let duplicate = values.next().is_some();
    let resolved = if duplicate {
        Err(String::new())
    } else {
        match first {
            None => versions.resolve(None),
            Some(value) => match value.to_str() {
                Ok(text) => versions.resolve(Some(text)),
                Err(_) => Err(String::new()),
            },
        }
    };
    let mut response = match resolved {
        Ok(resolved) => {
            let mut response = next.run(req).await;
            response.headers_mut().insert(
                HeaderName::from_static(VERSION_HEADER),
                HeaderValue::from_static(resolved),
            );
            response
        }
        Err(bad) => {
            let echoed: String = bad.chars().take(MAX_REQUESTED_VERSION_BYTES).collect();
            Problem::new(StatusCode::NOT_ACCEPTABLE)
                .with_extension("code", "unsupported_api_version".into())
                .with_extension("requested", echoed.into())
                .with_extension("supported", serde_json::json!(versions.supported))
                .into_response()
        }
    };
    vary_on_version(response.headers_mut());
    response
}

/// Tell a cache that the answer depends on the version asked for, beside whatever else
/// it already varies on. `Vary: *` says that and more, so it is left alone.
fn vary_on_version(headers: &mut HeaderMap) {
    let named = headers
        .get_all(VARY)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(str::trim)
        .any(|name| name == "*" || name.eq_ignore_ascii_case(VERSION_HEADER));
    if !named {
        headers.append(VARY, HeaderValue::from_static(VERSION_HEADER));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, body::Body, http, middleware::from_fn, routing::get};
    use tower::ServiceExt;

    #[tokio::test]
    async fn a_layer_inside_a_nested_router_sees_the_whole_path() {
        let inside = |prefix: &str| {
            Router::new().nest(
                prefix,
                Router::new()
                    .route("/x", get(|| async { "ok" }))
                    .layer(from_fn(require_version_mw)),
            )
        };
        for (prefix, expected) in [("/api", 406), ("/fhir", 200)] {
            let request = http::Request::builder()
                .uri(format!("{prefix}/x"))
                .header(VERSION_HEADER, "99.0")
                .body(Body::empty())
                .unwrap();
            let response = inside(prefix).oneshot(request).await.unwrap();
            assert_eq!(response.status(), expected, "{prefix}");
        }
    }

    #[tokio::test]
    async fn a_service_can_serve_its_own_versions() {
        let versions = ApiVersions::new("2.0", &["2.0", "1.0"]).unwrap();
        let app = Router::new()
            .route("/api/things", get(|| async { "ok" }))
            .layer(axum::middleware::from_fn_with_state(
                versions,
                negotiate_versions,
            ));
        let call = |version: &'static str| {
            let app = app.clone();
            async move {
                let request = http::Request::get("/api/things").header(VERSION_HEADER, version);
                app.oneshot(request.body(Body::empty()).unwrap())
                    .await
                    .unwrap()
            }
        };
        assert_eq!(call("1").await.headers()[VERSION_HEADER], "1.0");
        assert_eq!(call("2.0").await.headers()[VERSION_HEADER], "2.0");
        assert_eq!(call("3").await.status(), http::StatusCode::NOT_ACCEPTABLE);
    }

    #[test]
    fn a_current_version_that_is_not_supported_is_a_mistake() {
        let error = ApiVersions::new("2.0", &["1.0"]).unwrap_err();
        assert_eq!(error, CurrentNotSupported);
        assert!(error.to_string().contains("must be supported"));
    }

    fn app() -> Router {
        Router::new()
            .route("/api/things", get(|| async { "ok" }))
            .route("/fhir/metadata", get(|| async { "ok" }))
            .layer(from_fn(require_version_mw))
    }

    async fn call(path: &str, version: Option<&str>) -> Response {
        let mut request = http::Request::builder().uri(path);
        if let Some(version) = version {
            request = request.header(VERSION_HEADER, version);
        }
        app()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    #[test]
    fn no_header_means_the_current_version() {
        assert_eq!(resolve_version(None), Ok(CURRENT_API_VERSION));
        assert_eq!(resolve_version(Some("   ")), Ok(CURRENT_API_VERSION));
    }

    #[test]
    fn a_bare_major_is_an_alias() {
        assert_eq!(resolve_version(Some(" 1 ")), Ok("1.0"));
    }

    #[test]
    fn an_unsupported_version_is_returned_for_the_error() {
        assert_eq!(resolve_version(Some(" 2.0 ")), Err("2.0".to_string()));
    }

    #[test]
    fn only_api_paths_are_versioned() {
        assert!(is_versioned_path("/api"));
        assert!(is_versioned_path("/api/things"));
        assert!(!is_versioned_path("/apiary"));
        assert!(!is_versioned_path("/fhir/metadata"));
    }

    #[tokio::test]
    async fn the_resolved_version_is_echoed() {
        let response = call("/api/things", None).await;
        assert_eq!(response.headers()[VERSION_HEADER], "1.0");
    }

    #[tokio::test]
    async fn a_versioned_answer_varies_on_the_version_asked_for() {
        let app = Router::new()
            .route("/api/plain", get(|| async { "ok" }))
            .route("/api/other", get(|| async { ([(VARY, "origin")], "ok") }))
            .route("/api/any", get(|| async { ([(VARY, "*")], "ok") }))
            .route(
                "/api/named",
                get(|| async { ([(VARY, "Origin, Accepts-Version")], "ok") }),
            )
            .route("/fhir/metadata", get(|| async { "ok" }))
            .layer(from_fn(require_version_mw));
        let vary = |path: &'static str, version: &'static str| {
            let app = app.clone();
            async move {
                let request = http::Request::get(path).header(VERSION_HEADER, version);
                app.oneshot(request.body(Body::empty()).unwrap())
                    .await
                    .unwrap()
                    .headers()
                    .get_all(VARY)
                    .iter()
                    .map(|value| value.to_str().unwrap().to_string())
                    .collect::<Vec<_>>()
            }
        };
        assert_eq!(vary("/api/plain", "1.0").await, ["accepts-version"]);
        assert_eq!(vary("/api/plain", "9.9").await, ["accepts-version"]);
        assert_eq!(
            vary("/api/other", "1.0").await,
            ["origin", "accepts-version"]
        );
        assert_eq!(vary("/api/any", "1.0").await, ["*"]);
        assert_eq!(vary("/api/named", "1.0").await, ["Origin, Accepts-Version"]);
        assert_eq!(vary("/fhir/metadata", "1.0").await, Vec::<String>::new());
    }

    #[tokio::test]
    async fn an_unsupported_version_is_a_406() {
        let response = call("/api/things", Some("9.9")).await;
        assert_eq!(response.status(), StatusCode::NOT_ACCEPTABLE);
        assert_eq!(
            response.headers()[http::header::CONTENT_TYPE],
            axa_problem::PROBLEM_JSON
        );
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(
            bytes,
            r#"{"type":"about:blank","title":"Not Acceptable","status":406,"code":"unsupported_api_version","requested":"9.9","supported":["1.0"]}"#
        );
    }

    #[tokio::test]
    async fn paths_outside_api_ignore_the_header() {
        let response = call("/fhir/metadata", Some("9.9")).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(!response.headers().contains_key(VERSION_HEADER));
    }

    #[tokio::test]
    async fn duplicate_or_non_ascii_version_headers_are_refused() {
        let router = Router::new()
            .route("/api/things", get(|| async { "ok" }))
            .layer(axum::middleware::from_fn_with_state(
                ApiVersions::default(),
                negotiate_versions,
            ));

        let dup = http::Request::builder()
            .uri("/api/things")
            .header(VERSION_HEADER, "1.0")
            .header(VERSION_HEADER, "2.0")
            .body(Body::empty())
            .unwrap();
        let response = router.clone().oneshot(dup).await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_ACCEPTABLE);

        let non_ascii = http::Request::builder()
            .uri("/api/things")
            .header(VERSION_HEADER, HeaderValue::from_bytes(b"\xff").unwrap())
            .body(Body::empty())
            .unwrap();
        let response = router.oneshot(non_ascii).await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_ACCEPTABLE);
    }
}
