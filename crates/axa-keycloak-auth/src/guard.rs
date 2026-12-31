//! The Axum layer: a [`Guard`], its [`middleware`], and the [`AuthUser`] extractor.
//!
//! [`GuardConfig`], [`derive_action`], and [`bearer_token`] are copied from
//! `axa-paseto-auth` 0.2.0, so that this crate does not depend on it. The shape of the
//! body [`Rejection`] answers with is copied from `axa-problem` 0.1.0, for the
//! same reason.

use std::{net::IpAddr, sync::Arc};

use axum::{
    Json,
    extract::{FromRequestParts, Request, State},
    http::{
        HeaderMap, HeaderValue, Method, StatusCode,
        header::{AUTHORIZATION, CONTENT_TYPE, WWW_AUTHENTICATE},
        request::Parts,
    },
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde::Serialize;

use crate::{
    Claims, VerifyError,
    abac::{Action, Decision, ReloadablePolicy},
    keycloak::KeycloakVerifier,
};

/// The start of every PASETO this family issues.
const PASETO_PREFIX: &str = "v4.";

/// What a refused caller is told, whatever the cause.
const INVALID_TOKEN: &str = "invalid token";

/// What a caller the policy refuses is told. The reason goes to the log.
const FORBIDDEN: &str = "forbidden";

/// The media type of a refusal.
const PROBLEM_JSON: &str = "application/problem+json";

/// A refusal: the status and the reason sent to the caller. It answers as an RFC 9457
/// problem, with the reason as `detail` and a `code` that says no more than the status. A
/// `401` carries `WWW-Authenticate: Bearer`, as RFC 9110 requires, with no `error`
/// parameter, which would say why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejection(pub StatusCode, pub String);

/// The body of a refusal, as RFC 9457 defines it.
#[derive(Serialize)]
struct Problem<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    title: &'a str,
    status: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<&'a str>,
    code: &'a str,
}

impl IntoResponse for Rejection {
    fn into_response(self) -> Response {
        let Self(status, detail) = self;
        let code = if status == StatusCode::FORBIDDEN {
            FORBIDDEN
        } else {
            "unauthorized"
        };
        problem_response(status, &detail, code)
    }
}

/// A refusal as an RFC 9457 problem, with `detail` and `code`. A `401` carries
/// `WWW-Authenticate: Bearer`, and `5xx` answers omit `detail`.
pub(crate) fn problem_response(status: StatusCode, detail: &str, code: &str) -> Response {
    let problem = Problem {
        kind: "about:blank",
        title: status.canonical_reason().unwrap_or("Error"),
        status: status.as_u16(),
        detail: (!status.is_server_error() && !detail.is_empty()).then_some(detail),
        code,
    };
    let mut response = (status, Json(problem)).into_response();
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static(PROBLEM_JSON));
    if status == StatusCode::UNAUTHORIZED {
        response
            .headers_mut()
            .insert(WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    }
    response
}

/// What a service declares about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardConfig {
    /// The entity name policies see.
    pub entity: String,
    /// Whether requests must carry a token. On by default.
    pub require_auth: bool,
    /// Paths open to anyone, matched exactly.
    pub public_paths: Vec<String>,
    /// Path prefixes open to anyone, matched on whole path segments.
    pub public_prefixes: Vec<String>,
    /// `POST` path suffixes that count as destructive rather than a write.
    pub destructive_post_suffixes: Vec<String>,
    /// The attribute in a token's `attrs` that [`Tenant`](crate::Tenant) reads.
    /// [`DEFAULT_TENANT_ATTRIBUTE`](crate::DEFAULT_TENANT_ATTRIBUTE) unless set.
    pub tenant_attribute: String,
}

impl GuardConfig {
    /// A config for `entity`, with enforcement on and only the health routes
    /// public. Everything else stays protected until listed.
    #[must_use]
    pub fn new(entity: impl Into<String>) -> Self {
        Self {
            entity: entity.into(),
            require_auth: true,
            public_paths: ["/_health/live", "/_health/ready", "/_health/startup"]
                .map(str::to_string)
                .to_vec(),
            public_prefixes: Vec::new(),
            destructive_post_suffixes: Vec::new(),
            tenant_attribute: crate::DEFAULT_TENANT_ATTRIBUTE.to_string(),
        }
    }

    /// Name the attribute in a token's `attrs` that [`Tenant`](crate::Tenant) reads,
    /// such as `org`.
    #[must_use]
    pub fn tenant_attribute(mut self, attribute: impl Into<String>) -> Self {
        self.tenant_attribute = attribute.into();
        self
    }

    /// Set whether requests must carry a token.
    #[must_use]
    pub fn require_auth(mut self, require_auth: bool) -> Self {
        self.require_auth = require_auth;
        self
    }

    /// Add a public path.
    #[must_use]
    pub fn public_path(mut self, path: impl Into<String>) -> Self {
        self.public_paths.push(path.into());
        self
    }

    /// Add a public prefix.
    #[must_use]
    pub fn public_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.public_prefixes.push(prefix.into());
        self
    }

    /// Add a `POST` suffix that counts as destructive.
    #[must_use]
    pub fn destructive_post_suffix(mut self, suffix: impl Into<String>) -> Self {
        let suffix = suffix.into();
        let trimmed = suffix.trim_end_matches('/');
        if !trimmed.is_empty() {
            self.destructive_post_suffixes.push(trimmed.to_string());
        }
        self
    }

    /// Decode a percent-encoded path segment, failing closed (`None`) on invalid `%`
    /// escapes or decoded slashes, backslashes, or NUL bytes.
    fn decode_segment(segment: &str) -> Option<String> {
        if !segment.contains('%') {
            return (!segment.contains(['\\', '\0'])).then(|| segment.to_string());
        }
        let bytes = segment.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0_usize;
        while let Some(&b) = bytes.get(i) {
            if b == b'%' {
                let hi = bytes.get(i.checked_add(1)?).copied()?;
                let lo = bytes.get(i.checked_add(2)?).copied()?;
                if !(hi.is_ascii_hexdigit() && lo.is_ascii_hexdigit()) {
                    return None;
                }
                let decoded = std::str::from_utf8(&[hi, lo])
                    .ok()
                    .and_then(|hex| u8::from_str_radix(hex, 16).ok())?;
                out.push(decoded);
                i = i.checked_add(3)?;
            } else {
                out.push(b);
                i = i.checked_add(1)?;
            }
        }
        let text = String::from_utf8(out).ok()?;
        (!text.contains(['/', '\\', '\0'])).then_some(text)
    }

    /// Whether `path` needs no token.
    ///
    /// A prefix matches only on a whole path segment, so a public
    /// `/swagger-ui` does not also open `/swagger-uiX`. An empty prefix, as a
    /// trailing comma in a list can leave, matches nothing, as it would otherwise
    /// open every path. Any path containing a `.` or `..` segment (literal or
    /// percent-encoded) or malformed escape is never matched by a prefix, so
    /// downstream path normalisation cannot climb out of it.
    #[must_use]
    pub fn is_public(&self, path: &str) -> bool {
        if self.public_paths.iter().any(|public| public == path) {
            return true;
        }
        if path.split('/').any(|segment| {
            Self::decode_segment(segment)
                .is_none_or(|decoded| matches!(decoded.as_str(), "." | ".."))
        }) {
            return false;
        }
        self.public_prefixes.iter().any(|prefix| {
            let prefix = prefix.trim_end_matches('/');
            !prefix.is_empty()
                && path
                    .strip_prefix(prefix)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
    }
}

/// Parse an on/off setting: `1`, `true`, `yes`, and `on` mean on, and `0`, `false`,
/// `no`, and `off` mean off, in any case.
#[must_use]
pub fn parse_bool(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// `path` with each `%XX` escape decoded, as a router hands it to a handler. A `%` that
/// does not start an escape stays as it is.
fn percent_decoded(path: &str) -> Vec<u8> {
    let mut rest = path.as_bytes();
    let mut out = Vec::with_capacity(rest.len());
    while let Some((&byte, tail)) = rest.split_first() {
        let escaped = match tail {
            [high, low, after @ ..]
                if byte == b'%' && high.is_ascii_hexdigit() && low.is_ascii_hexdigit() =>
            {
                std::str::from_utf8(&[*high, *low])
                    .ok()
                    .and_then(|hex| u8::from_str_radix(hex, 16).ok())
                    .map(|decoded| (decoded, after))
            }
            _ => None,
        };
        let (next, remainder) = escaped.unwrap_or((byte, tail));
        out.push(next);
        rest = remainder;
    }
    out
}

/// The ABAC action a request performs.
///
/// A `POST` is destructive when its path ends in a destructive suffix, either as it is
/// written or with its percent-encoding undone. Trailing slashes are left out of both.
#[must_use]
pub fn derive_action(method: &Method, path: &str, config: &GuardConfig) -> Action {
    // SEC-G6: normalise a trailing slash before the suffix check, so that
    // `POST .../merge/` stays destructive. Otherwise an `access=write` caller
    // could reach a destructive operation by adding one character.
    let path = path.trim_end_matches('/');
    match *method {
        Method::GET | Method::HEAD | Method::OPTIONS => Action::Read,
        Method::DELETE => Action::Delete,
        Method::POST => {
            let mut decoded = percent_decoded(path);
            while decoded.last() == Some(&b'/') {
                decoded.pop();
            }
            let destructive = config.destructive_post_suffixes.iter().any(|suffix| {
                path.ends_with(suffix.as_str()) || decoded.ends_with(suffix.as_bytes())
            });
            if destructive {
                Action::Destructive
            } else {
                Action::Write
            }
        }
        _ => Action::Write,
    }
}

/// The bearer token in `headers`.
///
/// # Errors
///
/// Fails with `401` when the header is missing, is not text, or is not a
/// bearer token.
pub fn bearer_token(headers: &HeaderMap) -> Result<&str, Rejection> {
    // The caller is told only `invalid token`, as for a bad token (KCK-4).
    let mut values = headers.get_all(AUTHORIZATION).iter();
    let Some(first) = values.next() else {
        tracing::debug!("no authorization header");
        return Err(invalid_token());
    };
    if values.next().is_some() {
        tracing::debug!("multiple authorization headers");
        return Err(invalid_token());
    }
    let Ok(header) = first.to_str() else {
        tracing::debug!("authorization header is not text");
        return Err(invalid_token());
    };
    let Some((scheme, token)) = header.split_once(' ') else {
        tracing::debug!("an authorization header that is not a bearer token");
        return Err(invalid_token());
    };
    if !scheme.eq_ignore_ascii_case("bearer") {
        tracing::debug!("an authorization header that is not a bearer token");
        return Err(invalid_token());
    }
    let token = token.trim_matches(' ');
    if token.is_empty() {
        tracing::debug!("empty bearer token");
        return Err(invalid_token());
    }
    Ok(token)
}

/// Verifies PASETO tokens for a [`Guard`], which holds no PASETO code of its own.
///
/// A service accepting both kinds of token implements this over its PASETO
/// verifier, and converts that verifier's claims into [`Claims`].
pub trait PasetoVerifier: Send + Sync {
    /// Verify `token`.
    ///
    /// # Errors
    ///
    /// Fails when the token does not verify.
    fn verify(&self, token: &str) -> Result<Claims, VerifyError>;
}

/// A service's guard: its config plus its live verifiers and policy.
///
/// The policy is the reloadable holder, so an edited policy takes effect on the
/// next request. Keycloak rotates its own keys, and the verifier follows them.
pub struct Guard {
    config: GuardConfig,
    keycloak: Arc<KeycloakVerifier>,
    paseto: Option<Arc<dyn PasetoVerifier>>,
    policy: Arc<ReloadablePolicy>,
    honoured: Vec<String>,
}

/// A request the policy allowed: who is calling, and the decision. Read it as a handler
/// argument, where the decision's obligations are the handler's to carry out.
///
/// There is none on a public path or with enforcement off, because nothing was decided,
/// and a handler taking this is then refused.
#[derive(Debug, Clone)]
pub struct Allowed {
    /// The verified caller.
    pub claims: Claims,
    /// The policy's decision.
    pub decision: Decision,
}

impl std::fmt::Debug for Guard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The config only: nothing about keys belongs in a log.
        f.debug_struct("Guard")
            .field("config", &self.config)
            .field("accepts_paseto", &self.paseto.is_some())
            .finish_non_exhaustive()
    }
}

impl Guard {
    /// Build a guard that accepts Keycloak tokens.
    #[must_use]
    pub fn new(
        config: GuardConfig,
        keycloak: Arc<KeycloakVerifier>,
        policy: Arc<ReloadablePolicy>,
    ) -> Self {
        if !config.require_auth {
            tracing::warn!(entity = %config.entity, "authentication enforcement is off");
        }
        Self {
            config,
            keycloak,
            paseto: None,
            policy,
            honoured: Vec::new(),
        }
    }

    /// Declare the obligations this service carries out, reading them from [`Allowed`].
    ///
    /// A policy can allow a request only if something is done alongside it, such as
    /// `"audit"`. Nothing here can do that, so a decision carrying an obligation not
    /// declared here is refused with a `403`, rather than allowed with the condition
    /// quietly dropped.
    #[must_use]
    pub fn honouring<S: Into<String>>(mut self, obligations: impl IntoIterator<Item = S>) -> Self {
        self.honoured
            .extend(obligations.into_iter().map(Into::into));
        self
    }

    /// Also accept PASETO tokens.
    #[must_use]
    pub fn with_paseto(mut self, paseto: Arc<dyn PasetoVerifier>) -> Self {
        self.paseto = Some(paseto);
        self
    }

    /// The guard's config.
    #[must_use]
    pub fn config(&self) -> &GuardConfig {
        &self.config
    }

    /// Verify the bearer token in `headers`.
    ///
    /// # Errors
    ///
    /// Fails with `401` when the token is missing or does not verify.
    pub async fn claims(&self, headers: &HeaderMap) -> Result<Claims, Rejection> {
        let token = bearer_token(headers)?;
        let verified = if token.starts_with(PASETO_PREFIX) {
            // A PASETO never reaches Keycloak, and is refused when not accepted.
            let Some(paseto) = &self.paseto else {
                return Err(invalid_token());
            };
            paseto.verify(token)
        } else {
            self.keycloak.verify(token).await
        };
        let claims = verified.map_err(|error| {
            tracing::debug!(%error, "bearer token refused");
            invalid_token()
        })?;
        // The Keycloak verifier checks this itself, and the service's PASETO one may not.
        if claims.sub.trim().is_empty() {
            tracing::debug!("bearer token refused: empty subject");
            return Err(invalid_token());
        }
        Ok(claims)
    }

    /// The policy's decision for `claims` performing `action`.
    #[must_use]
    pub fn decide(&self, claims: &Claims, action: Action) -> Decision {
        self.policy
            .current()
            .evaluate(claims, action, &self.config.entity)
    }

    /// Decide one request, giving back what was allowed. `None` means nothing needed
    /// deciding: the path is public, or enforcement is off. A refusal is logged, as
    /// `auth_refused`.
    ///
    /// # Errors
    ///
    /// Fails with `401` for a missing or bad credential, and `403` when the policy
    /// denies a valid credential, or allows it on a condition this service has not
    /// declared with [`Guard::honouring`].
    pub async fn authorize(
        &self,
        method: &Method,
        path: &str,
        headers: &HeaderMap,
    ) -> Result<Option<Allowed>, Rejection> {
        self.check(method, path, headers)
            .await
            .map_err(|refused| refused.logged(None))
    }

    async fn check(
        &self,
        method: &Method,
        path: &str,
        headers: &HeaderMap,
    ) -> Result<Option<Allowed>, Refused> {
        if !self.config.require_auth || self.config.is_public(path) {
            return Ok(None);
        }
        let action = derive_action(method, path, &self.config);
        let claims = self.claims(headers).await.map_err(|rejection| Refused {
            rejection,
            subject: None,
            reason: None,
            action,
        })?;
        let decision = self.decide(&claims, action);
        let refusal = if decision.allowed {
            decision
                .obligations
                .iter()
                .find(|obligation| !self.honoured.contains(obligation))
                .map(|obligation| format!("obligation not carried out: {obligation}"))
        } else {
            Some(decision.reason.clone())
        };
        if let Some(reason) = refusal {
            return Err(Refused {
                rejection: forbidden(),
                subject: Some(claims.sub),
                reason: Some(reason),
                action,
            });
        }
        Ok(Some(Allowed { claims, decision }))
    }

    /// Decide one request, as [`Guard::authorize`] does, keeping only the outcome.
    ///
    /// # Errors
    ///
    /// See [`Guard::authorize`].
    pub async fn enforce(
        &self,
        method: &Method,
        path: &str,
        headers: &HeaderMap,
    ) -> Result<(), Rejection> {
        self.authorize(method, path, headers).await.map(|_| ())
    }
}

/// A request a guard turned away, and what the audit log needs to know of it.
struct Refused {
    rejection: Rejection,
    subject: Option<String>,
    reason: Option<String>,
    action: Action,
}

impl Refused {
    /// Write the audit line, and give back what the caller is told. The line is a
    /// warning, so that a production log level keeps it. It runs inside the request's
    /// span, which holds the request id, method, and route. It never holds the token,
    /// and `subject` is the caller's id, not their email.
    fn logged(self, client: Option<IpAddr>) -> Rejection {
        tracing::warn!(
            status = self.rejection.0.as_u16(),
            action = ?self.action,
            subject = self.subject.as_deref(),
            reason = self.reason.as_deref(),
            client = client.map(|client| client.to_string()).as_deref(),
            "auth_refused",
        );
        self.rejection
    }
}

pub(crate) fn invalid_token() -> Rejection {
    Rejection(StatusCode::UNAUTHORIZED, INVALID_TOKEN.to_string())
}

fn forbidden() -> Rejection {
    Rejection(StatusCode::FORBIDDEN, FORBIDDEN.to_string())
}

/// Record the verified caller's tenant on the request span, where the span has a
/// `tenant` field: Axa declares one only when `HTTP_LOG_TENANT` is on. Elsewhere this
/// records nothing.
fn record_tenant(extensions: &axum::http::Extensions) {
    if let Ok(tenant) = crate::Tenant::from_extensions(extensions) {
        tracing::Span::current().record("tenant", tenant.as_str());
    }
}

/// Middleware applying a [`Guard`] to every request. It also makes the guard
/// available to [`AuthUser`], and what was decided available to [`Allowed`].
pub async fn middleware(
    State(guard): State<Arc<Guard>>,
    mut request: Request,
    next: Next,
) -> Response {
    let decision = guard
        .check(request.method(), request.uri().path(), request.headers())
        .await
        .map_err(|refused| refused.logged(request.extensions().get::<IpAddr>().copied()));
    match decision {
        Ok(allowed) => {
            if let Some(allowed) = allowed {
                request.extensions_mut().insert(allowed);
            }
            request.extensions_mut().insert(guard);
            record_tenant(request.extensions());
            next.run(request).await
        }
        Err(rejection) => rejection.into_response(),
    }
}

/// Extractor for a verified caller. A handler taking this requires a valid token,
/// even with enforcement off.
#[derive(Debug, Clone)]
pub struct AuthUser(pub Claims);

impl<S: Send + Sync> FromRequestParts<S> for AuthUser {
    type Rejection = Rejection;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        // Already verified for this request, so there is no need to do it twice.
        if let Some(allowed) = parts.extensions.get::<Allowed>() {
            return Ok(Self(allowed.claims.clone()));
        }
        // Fail closed: without the middleware there is nothing to verify against,
        // so this must never let the request through.
        let Some(guard) = parts.extensions.get::<Arc<Guard>>().cloned() else {
            tracing::error!("AuthUser used on a route without the Keycloak middleware");
            return Err(invalid_token());
        };
        guard
            .claims(&parts.headers)
            .await
            .map(Self)
            .map_err(|rejection| {
                Refused {
                    rejection,
                    subject: None,
                    reason: None,
                    action: derive_action(&parts.method, parts.uri.path(), &guard.config),
                }
                .logged(parts.extensions.get::<IpAddr>().copied())
            })
    }
}

impl<S: Send + Sync> FromRequestParts<S> for Allowed {
    type Rejection = Rejection;

    fn from_request_parts(
        parts: &mut Parts,
        _state: &S,
    ) -> impl Future<Output = Result<Self, Self::Rejection>> + Send {
        std::future::ready(
            parts
                .extensions
                .get::<Self>()
                .cloned()
                .ok_or_else(invalid_token),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> GuardConfig {
        GuardConfig::new("place")
            .public_path("/metrics.prom")
            .public_prefix("/swagger-ui")
            .destructive_post_suffix("/merge")
    }

    #[test]
    fn health_routes_are_public_by_default() {
        let config = GuardConfig::new("x");
        for probe in ["/_health/live", "/_health/ready", "/_health/startup"] {
            assert!(config.is_public(probe), "{probe}");
        }
        // Only the three probes: nothing else under `/_health`, and no old path.
        for closed in [
            "/_health",
            "/_health/other",
            "/_ping",
            "/_readiness",
            "/metrics.prom",
        ] {
            assert!(!config.is_public(closed), "{closed}");
        }
    }

    #[test]
    fn enforcement_is_on_unless_turned_off() {
        assert!(GuardConfig::new("x").require_auth);
        assert!(!GuardConfig::new("x").require_auth(false).require_auth);
    }

    #[test]
    fn prefixes_match_whole_segments_only() {
        let config = config();
        assert!(config.is_public("/swagger-ui"));
        assert!(config.is_public("/swagger-ui/index.html"));
        assert!(!config.is_public("/swagger-uiX"));
        assert!(!config.is_public("/api/swagger-ui"));
    }

    #[test]
    fn an_empty_prefix_opens_nothing() {
        let config = config().public_prefix("");
        assert!(!config.is_public("/api/anything"));
        assert!(!config.is_public("/"));
        assert!(config.is_public("/swagger-ui/index.html"));
    }

    #[test]
    fn a_rejection_answers_with_the_problem_media_type() {
        let response = invalid_token().into_response();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(response.headers()[CONTENT_TYPE], PROBLEM_JSON);
    }

    #[test]
    fn a_401_carries_a_bearer_challenge_and_a_403_does_not() {
        let refused = invalid_token().into_response();
        assert_eq!(refused.headers()[WWW_AUTHENTICATE], "Bearer");
        let forbidden = Rejection(StatusCode::FORBIDDEN, FORBIDDEN.to_string()).into_response();
        assert!(forbidden.headers().get(WWW_AUTHENTICATE).is_none());
    }

    #[test]
    fn public_paths_match_exactly() {
        assert!(!config().is_public("/metrics.prom/secret"));
    }

    #[test]
    fn methods_map_to_actions() {
        let config = config();
        assert_eq!(derive_action(&Method::GET, "/a", &config), Action::Read);
        assert_eq!(derive_action(&Method::HEAD, "/a", &config), Action::Read);
        assert_eq!(derive_action(&Method::OPTIONS, "/a", &config), Action::Read);
        assert_eq!(derive_action(&Method::POST, "/a", &config), Action::Write);
        assert_eq!(derive_action(&Method::PUT, "/a", &config), Action::Write);
        assert_eq!(derive_action(&Method::PATCH, "/a", &config), Action::Write);
        assert_eq!(
            derive_action(&Method::DELETE, "/a", &config),
            Action::Delete
        );
    }

    #[test]
    fn a_trailing_slash_cannot_downgrade_a_destructive_post() {
        let config = config();
        for path in [
            "/api/places/merge",
            "/api/places/merge/",
            "/api/places/merge//",
        ] {
            assert_eq!(
                derive_action(&Method::POST, path, &config),
                Action::Destructive,
                "{path}"
            );
        }
    }

    #[test]
    fn percent_encoding_cannot_downgrade_a_destructive_post() {
        let config = config();
        for path in [
            "/api/places/%6Derge",
            "/api/places/merg%65",
            "/api/places/%6d%65%72%67%65",
            "/api/places%2Fmerge",
            "/api/places/merge%2F",
            "/api/%ff/merg%65",
        ] {
            assert_eq!(
                derive_action(&Method::POST, path, &config),
                Action::Destructive,
                "{path}"
            );
        }
        // Not an escape, so it reaches a handler as it is written.
        for path in [
            "/api/places/merg%6",
            "/api/places/merg%+5",
            "/api/places/%zz",
        ] {
            assert_eq!(
                derive_action(&Method::POST, path, &config),
                Action::Write,
                "{path}"
            );
        }
    }

    #[test]
    fn bearer_tokens_are_extracted() {
        let mut headers = HeaderMap::new();
        assert_eq!(
            bearer_token(&headers).unwrap_err().0,
            StatusCode::UNAUTHORIZED
        );
        headers.insert(AUTHORIZATION, "Basic abc".parse().unwrap());
        assert_eq!(
            bearer_token(&headers).unwrap_err().0,
            StatusCode::UNAUTHORIZED
        );
        headers.insert(AUTHORIZATION, "Bearer abc".parse().unwrap());
        assert_eq!(bearer_token(&headers).unwrap(), "abc");
        headers.insert(AUTHORIZATION, "bearer abc".parse().unwrap());
        assert_eq!(bearer_token(&headers).unwrap(), "abc");
        headers.insert(AUTHORIZATION, "Bearer   ".parse().unwrap());
        assert_eq!(
            bearer_token(&headers).unwrap_err().0,
            StatusCode::UNAUTHORIZED
        );
        headers.append(AUTHORIZATION, "Bearer abc".parse().unwrap());
        assert_eq!(
            bearer_token(&headers).unwrap_err().0,
            StatusCode::UNAUTHORIZED
        );
        headers.insert(
            AUTHORIZATION,
            axum::http::HeaderValue::from_bytes(b"Bearer \xff").unwrap(),
        );
        assert_eq!(
            bearer_token(&headers).unwrap_err().0,
            StatusCode::UNAUTHORIZED
        );
        let cfg = config().destructive_post_suffix("/");
        assert_eq!(derive_action(&Method::POST, "/a", &cfg), Action::Write);
        assert!(cfg.is_public("/swagger-ui/hello%20world"));
        assert!(!cfg.is_public("/swagger-ui/%2e%2e/secret"));
        assert!(!cfg.is_public("/swagger-ui/%2fsecret"));
        assert!(!cfg.is_public("/swagger-ui/%zz"));
        assert!(!cfg.is_public("/swagger-ui/%2z"));
        assert!(!cfg.is_public("/swagger-ui/%z2"));
        assert!(!cfg.is_public("/swagger-ui/%+a"));
        assert_eq!(parse_bool("TRUE"), Some(true));
        assert_eq!(parse_bool("off"), Some(false));
        assert_eq!(parse_bool("junk"), None);
    }

    #[tokio::test]
    async fn server_error_and_empty_detail_omit_detail_from_problem_response() {
        let server_err = problem_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal-secret",
            "internal_server_error",
        );
        let body = axum::body::to_bytes(server_err.into_body(), 1024)
            .await
            .unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(!text.contains("internal-secret"), "{text}");
        assert!(!text.contains("\"detail\""), "{text}");

        let empty_detail = problem_response(StatusCode::FORBIDDEN, "", "forbidden");
        let body = axum::body::to_bytes(empty_detail.into_body(), 1024)
            .await
            .unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(!text.contains("\"detail\""), "{text}");
    }
}
