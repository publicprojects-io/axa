//! PASETO bearer authentication and ABAC enforcement for Axum services.
//!
//! Signature checks and policy evaluation live in
//! [`authentication_verifier`]. This crate adds the Axum layer: a [`Guard`]
//! that decides each request, its [`middleware`], and the [`AuthUser`]
//! extractor.
//!
//! The decision, when enforcement is on:
//!
//! | Request | Result |
//! |---|---|
//! | A public path | Allowed |
//! | No token, or a bad one | `401` |
//! | Valid token, policy denies | `403` |
//! | Valid token, policy allows | Allowed |
//!
//! A refusal is an RFC 9457 problem, and a refused caller is told nothing about why.
//! The reason goes to the log.
//!
//! A [`Guard`] passes the policy no resource. A handler that calls
//! `evaluate_with_resource` itself, with a rule comparing a resource to `$email`, should
//! first refuse a caller whose `email` is empty: `authentication_verifier` up to 0.10.0
//! counts an empty one as equal to an empty resource attribute.
//!
//! Every path is protected unless it is listed as public, so a new route can
//! never be exposed by forgetting to add it to a list.
//!
//! Enforcement is **on by default**, so a service that forgets it refuses
//! requests rather than serving them. [`GuardConfig::require_auth`] turns it off,
//! for a service still integrating or behind another gate, and [`Guard::new`]
//! logs a warning when it does. With it off there is no token check and no policy
//! at all, although [`AuthUser`] still verifies on the handlers that use it.
//!
//! ```
//! use axa_paseto_auth::{GuardConfig, derive_action};
//! use authentication_verifier::Action;
//! use axum::http::Method;
//!
//! let config = GuardConfig::new("place")
//!     .public_path("/metrics.prom")
//!     .public_prefix("/swagger-ui")
//!     .destructive_post_suffix("/merge");
//!
//! assert!(config.is_public("/_health/live"));
//! assert!(config.is_public("/swagger-ui/index.html"));
//! assert!(!config.is_public("/api/places"));
//!
//! // A trailing slash cannot downgrade a destructive action.
//! let action = derive_action(&Method::POST, "/api/places/merge/", &config);
//! assert_eq!(action, Action::Destructive);
//! ```

use std::{future::Future, net::IpAddr, pin::Pin, sync::Arc};

pub use authentication_verifier;
#[cfg(feature = "key-fetch")]
pub mod key_fetch;
mod tenant;
pub use tenant::{
    DEFAULT_TENANT_ATTRIBUTE, MAX_TENANT_ID_LEN, SuspendedCheck, Tenant, TenantRejection,
    is_tenant_id, refuse_suspended,
};

use authentication_verifier::{Action, Claims, Decision, ReloadablePolicy, ReloadableVerifier};
use axa_problem::Problem;
use axum::{
    extract::{FromRequestParts, Request, State},
    http::{
        HeaderMap, HeaderValue, Method, StatusCode,
        header::{AUTHORIZATION, WWW_AUTHENTICATE},
        request::Parts,
    },
    middleware::Next,
    response::{IntoResponse, Response},
};

/// What a refused caller is told, whatever the cause.
const INVALID_TOKEN: &str = "invalid token";

/// What a caller the policy refuses is told. The reason goes to the log.
const FORBIDDEN: &str = "forbidden";

/// A refusal: the status and the text sent to the caller. It answers as an RFC 9457
/// problem, with the text as `detail` and a `code` that says no more than the status. A
/// `401` carries `WWW-Authenticate: Bearer`, as RFC 9110 requires, with no `error`
/// parameter, which would say why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejection(pub StatusCode, pub String);

impl IntoResponse for Rejection {
    fn into_response(self) -> Response {
        let code = if self.0 == StatusCode::FORBIDDEN {
            FORBIDDEN
        } else {
            "unauthorized"
        };
        let challenge = self.0 == StatusCode::UNAUTHORIZED;
        let mut response = Problem::new(self.0)
            .with_detail(self.1)
            .with_extension("code", code.into())
            .into_response();
        if challenge {
            response
                .headers_mut()
                .insert(WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        response
    }
}

fn invalid_token() -> Rejection {
    Rejection(StatusCode::UNAUTHORIZED, INVALID_TOKEN.to_string())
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
    /// The attribute in a token's `attrs` that [`Tenant`] reads.
    /// [`DEFAULT_TENANT_ATTRIBUTE`] unless set.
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
            tenant_attribute: DEFAULT_TENANT_ATTRIBUTE.to_string(),
        }
    }

    /// Name the attribute in a token's `attrs` that [`Tenant`] reads, such as `org`.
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
///
/// Anything else is `None`, for the caller to refuse. A typo must not read as off,
/// because off can be what turns enforcement off.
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
    let mut values = headers.get_all(AUTHORIZATION).iter();
    let Some(first) = values.next() else {
        return Err(invalid_token());
    };
    if values.next().is_some() {
        return Err(invalid_token());
    }
    let header = first.to_str().map_err(|_| invalid_token())?;
    let (scheme, token) = header.split_once(' ').ok_or_else(invalid_token)?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return Err(invalid_token());
    }
    let token = token.trim_matches(' ');
    if token.is_empty() {
        return Err(invalid_token());
    }
    Ok(token)
}

/// Boxed future returned by [`TokenVerifier::verify`].
pub type VerifyFuture<'a> = Pin<Box<dyn Future<Output = Result<Claims, String>> + Send + 'a>>;

/// An additional bearer-token verifier registered on a [`Guard`], such as an OIDC
/// JWT verifier.
///
/// Verifiers are checked in registration order before PASETO. The first verifier whose
/// [`matches`](Self::matches) returns `true` owns the token: if its
/// [`verify`](Self::verify) fails, the request is refused with `401` immediately and
/// never falls through to another verifier or to PASETO.
pub trait TokenVerifier: Send + Sync {
    /// Fast, non-cryptographic routing predicate deciding whether this verifier should
    /// verify `token` (for example, a non-PASETO JWT whose unverified `iss` equals the
    /// verifier's configured issuer).
    fn matches(&self, token: &str) -> bool;

    /// Cryptographically verify `token` and return normalized ABAC [`Claims`].
    fn verify<'a>(&'a self, token: &'a str) -> VerifyFuture<'a>;
}

/// A service's guard: its config plus its live verifier and policy.
///
/// The verifier and policy are the reloadable holders, so a rotated key set or
/// an edited policy takes effect on the next request.
pub struct Guard {
    config: GuardConfig,
    verifier: Arc<ReloadableVerifier>,
    // Keep `Guard` `UnwindSafe` and `RefUnwindSafe` when trait-object verifiers are attached.
    verifiers: std::panic::AssertUnwindSafe<Vec<Arc<dyn TokenVerifier>>>,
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
            .finish_non_exhaustive()
    }
}

impl Guard {
    /// Build a guard.
    #[must_use]
    pub fn new(
        config: GuardConfig,
        verifier: Arc<ReloadableVerifier>,
        policy: Arc<ReloadablePolicy>,
    ) -> Self {
        if !config.require_auth {
            tracing::warn!(entity = %config.entity, "authentication enforcement is off");
        }
        Self {
            config,
            verifier,
            verifiers: std::panic::AssertUnwindSafe(Vec::new()),
            policy,
            honoured: Vec::new(),
        }
    }

    /// Register an additional async bearer-token verifier, such as an OIDC JWT
    /// verifier, evaluated under the same policy, obligations, and tenant rules.
    ///
    /// Registered verifiers are checked in order before PASETO. The first whose
    /// [`TokenVerifier::matches`] returns `true` owns the token; a failure from that
    /// verifier returns `401` without falling through to later verifiers or PASETO.
    #[must_use]
    pub fn with_verifier(mut self, verifier: Arc<dyn TokenVerifier>) -> Self {
        self.verifiers.0.push(verifier);
        self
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

    /// The guard's config.
    #[must_use]
    pub fn config(&self) -> &GuardConfig {
        &self.config
    }

    /// Verify the bearer token in `headers` using the PASETO verifier synchronously.
    ///
    /// Use [`Guard::verify_claims`] when additional async verifiers have been
    /// registered via [`Guard::with_verifier`].
    ///
    /// # Errors
    ///
    /// Fails with `401` when the token is missing or does not verify.
    pub fn claims(&self, headers: &HeaderMap) -> Result<Claims, Rejection> {
        let token = bearer_token(headers)?;
        let claims = self.verifier.current().verify(token).map_err(|error| {
            tracing::debug!(%error, "bearer token refused");
            invalid_token()
        })?;
        if claims.sub.trim().is_empty() {
            tracing::debug!("bearer token refused: empty subject");
            return Err(invalid_token());
        }
        Ok(claims)
    }

    /// Verify the bearer token in `headers`, dispatching to the first registered
    /// [`TokenVerifier`] whose [`matches`](TokenVerifier::matches) returns `true`, or
    /// to the PASETO verifier when none match.
    ///
    /// Once a registered verifier matches, a verification failure returns `401`
    /// immediately without falling through to later verifiers or PASETO.
    ///
    /// # Errors
    ///
    /// Fails with `401` when the token is missing, does not verify, or has a blank
    /// subject.
    pub async fn verify_claims(&self, headers: &HeaderMap) -> Result<Claims, Rejection> {
        let token = bearer_token(headers)?;
        let claims = if let Some(verifier) = self.verifiers.0.iter().find(|v| v.matches(token)) {
            verifier.verify(token).await.map_err(|error| {
                tracing::debug!(%error, "bearer token refused by registered verifier");
                invalid_token()
            })?
        } else {
            self.verifier.current().verify(token).map_err(|error| {
                tracing::debug!(%error, "bearer token refused");
                invalid_token()
            })?
        };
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

    /// Decide one request. A refusal is logged, as `auth_refused`.
    ///
    /// # Errors
    ///
    /// Fails with `401` for a missing or bad credential, and `403` when the
    /// credential is valid and the policy denies it.
    pub fn enforce(
        &self,
        method: &Method,
        path: &str,
        headers: &HeaderMap,
    ) -> Result<(), Rejection> {
        self.authorize(method, path, headers).map(|_| ())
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
    pub fn authorize(
        &self,
        method: &Method,
        path: &str,
        headers: &HeaderMap,
    ) -> Result<Option<Allowed>, Rejection> {
        self.check(method, path, headers)
            .map_err(|refused| refused.logged(None))
    }

    /// Decide one request asynchronously across PASETO and any verifiers registered
    /// with [`Guard::with_verifier`]. A refusal is logged, as `auth_refused`.
    ///
    /// # Errors
    ///
    /// Fails with `401` for a missing or bad credential, and `403` when the policy
    /// denies a valid credential or an obligation is not declared.
    pub async fn enforce_async(
        &self,
        method: &Method,
        path: &str,
        headers: &HeaderMap,
    ) -> Result<(), Rejection> {
        self.authorize_async(method, path, headers)
            .await
            .map(|_| ())
    }

    /// Decide one request asynchronously across PASETO and any verifiers registered
    /// with [`Guard::with_verifier`], returning what was allowed or `None` for a public
    /// path or with enforcement off. A refusal is logged, as `auth_refused`.
    ///
    /// # Errors
    ///
    /// Fails with `401` for a missing or bad credential, and `403` when the policy
    /// denies a valid credential or an obligation is not declared.
    pub async fn authorize_async(
        &self,
        method: &Method,
        path: &str,
        headers: &HeaderMap,
    ) -> Result<Option<Allowed>, Rejection> {
        self.check_async(method, path, headers)
            .await
            .map_err(|refused| refused.logged(None))
    }

    fn evaluate_claims(&self, claims: Claims, action: Action) -> Result<Allowed, Refused> {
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
                rejection: Rejection(StatusCode::FORBIDDEN, FORBIDDEN.to_string()),
                subject: Some(claims.sub),
                reason: Some(reason),
                action,
            });
        }
        Ok(Allowed { claims, decision })
    }

    fn check(
        &self,
        method: &Method,
        path: &str,
        headers: &HeaderMap,
    ) -> Result<Option<Allowed>, Refused> {
        if !self.config.require_auth || self.config.is_public(path) {
            return Ok(None);
        }
        let action = derive_action(method, path, &self.config);
        let claims = self.claims(headers).map_err(|rejection| Refused {
            rejection,
            subject: None,
            reason: None,
            action,
        })?;
        self.evaluate_claims(claims, action).map(Some)
    }

    async fn check_async(
        &self,
        method: &Method,
        path: &str,
        headers: &HeaderMap,
    ) -> Result<Option<Allowed>, Refused> {
        if !self.config.require_auth || self.config.is_public(path) {
            return Ok(None);
        }
        let action = derive_action(method, path, &self.config);
        let claims = self
            .verify_claims(headers)
            .await
            .map_err(|rejection| Refused {
                rejection,
                subject: None,
                reason: None,
                action,
            })?;
        self.evaluate_claims(claims, action).map(Some)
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

/// Record the verified caller's tenant on the request span, where the span has a
/// `tenant` field: Axa declares one only when `HTTP_LOG_TENANT` is on. Elsewhere this
/// records nothing.
fn record_tenant(extensions: &axum::http::Extensions) {
    if let Ok(tenant) = Tenant::from_extensions(extensions) {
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
        .check_async(request.method(), request.uri().path(), request.headers())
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

/// Extractor for a verified caller. A handler taking this requires a valid
/// token, even with enforcement off.
#[derive(Debug, Clone)]
pub struct AuthUser(pub Claims);

impl<S: Send + Sync> FromRequestParts<S> for AuthUser {
    type Rejection = Rejection;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        // Already verified for this request, so there is no need to do it twice.
        if let Some(allowed) = parts.extensions.get::<Allowed>() {
            return Ok(Self(allowed.claims.clone()));
        }
        // Fail closed: without the middleware there is nothing to verify
        // against, so this must never let the request through.
        let guard = parts
            .extensions
            .get::<Arc<Guard>>()
            .ok_or_else(invalid_token)?;
        guard
            .verify_claims(&parts.headers)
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
    use authentication_verifier::{Policy, Verifier};
    use axum::{
        Json, Router,
        body::Body,
        http::Request as HttpRequest,
        middleware::from_fn_with_state,
        routing::{get, post},
    };
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use ed25519_dalek::SigningKey;
    use rusty_paseto::core::{
        Footer, Key, Paseto, PasetoAsymmetricPrivateKey, Payload, Public, V4,
    };
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    use tower::ServiceExt;

    /// Throwaway seed for test tokens. Not a secret.
    const SEED: [u8; 32] = [17; 32];
    const OTHER_SEED: [u8; 32] = [99; 32];
    const ISSUER: &str = "authentication-service";
    const AUDIENCE: &str = "main-x-service";
    /// `iat` in 2023, and an `exp` thousands of years later.
    const IAT: i64 = 1_700_000_000;
    const FAR_FUTURE: i64 = IAT + 10_000_000_000;

    fn kid(seed: &[u8; 32]) -> String {
        let public = SigningKey::from_bytes(seed).verifying_key().to_bytes();
        URL_SAFE_NO_PAD.encode(Sha256::digest(public))
    }

    fn verifier() -> Arc<ReloadableVerifier> {
        let public = SigningKey::from_bytes(&SEED).verifying_key().to_bytes();
        let keys = json!({
            "keys": [{ "kty": "OKP", "crv": "Ed25519", "use": "sig",
                       "kid": kid(&SEED), "x": URL_SAFE_NO_PAD.encode(public) }]
        });
        let verifier = Verifier::from_paseto_keys_value(&keys, ISSUER, AUDIENCE).unwrap();
        Arc::new(ReloadableVerifier::new(verifier))
    }

    /// Sign a token with `seed`, naming the real key's `kid` so a wrong seed
    /// reaches the signature check rather than failing on an unknown key.
    fn sign(seed: &[u8; 32], exp: i64, attrs: &Value) -> String {
        let payload = json!({
            "sub": "11111111-1111-1111-1111-111111111111",
            "email": "alice@example.com", "name": "Alice",
            "iss": ISSUER, "aud": AUDIENCE,
            "exp": exp, "iat": IAT, "sid": "test-sid", "attrs": attrs,
        })
        .to_string();
        let keypair = SigningKey::from_bytes(seed).to_keypair_bytes();
        let key = Key::<64>::from(keypair);
        let private = PasetoAsymmetricPrivateKey::<V4, Public>::from(&key);
        let footer = format!(r#"{{"kid":"{}"}}"#, kid(&SEED));
        let mut builder = Paseto::<V4, Public>::builder();
        builder.set_payload(Payload::from(payload.as_str()));
        builder.set_footer(Footer::from(footer.as_str()));
        builder.try_sign(&private).unwrap()
    }

    fn token(attrs: &Value) -> String {
        sign(&SEED, FAR_FUTURE, attrs)
    }

    fn config(require_auth: bool) -> GuardConfig {
        GuardConfig::new("place")
            .require_auth(require_auth)
            .public_path("/metrics.prom")
            .public_prefix("/swagger-ui")
            .destructive_post_suffix("/merge")
    }

    fn guard(require_auth: bool) -> Arc<Guard> {
        Arc::new(Guard::new(
            config(require_auth),
            verifier(),
            Arc::new(ReloadablePolicy::new(Policy::default_policy())),
        ))
    }

    async fn whoami(AuthUser(claims): AuthUser) -> Json<String> {
        Json(claims.email)
    }

    fn app(require_auth: bool) -> Router {
        Router::new()
            .route("/_health/live", get(|| async { "ok" }))
            .route(
                "/api/places",
                get(|| async { "ok" }).post(|| async { "ok" }),
            )
            .route("/api/places/merge", post(|| async { "ok" }))
            .route("/api/places/merge/", post(|| async { "ok" }))
            .route("/api/places/1", axum::routing::delete(|| async { "ok" }))
            .route("/api/whoami", get(whoami))
            .layer(from_fn_with_state(guard(require_auth), middleware))
    }

    async fn status(app: Router, method: &str, path: &str, token: Option<&str>) -> StatusCode {
        let mut request = HttpRequest::builder().method(method).uri(path);
        if let Some(token) = token {
            request = request.header(AUTHORIZATION, format!("Bearer {token}"));
        }
        let request = request.body(Body::empty()).unwrap();
        app.oneshot(request).await.unwrap().status()
    }

    // Obligations.

    fn with_obligation() -> Guard {
        let policy = Policy::from_json(
            r#"{ "rules": [{ "effect": "allow", "actions": ["read"], "obligations": ["audit"] }] }"#,
        )
        .unwrap();
        Guard::new(
            config(true),
            verifier(),
            Arc::new(ReloadablePolicy::new(policy)),
        )
    }

    fn obligation_app(guard: Guard) -> Router {
        Router::new()
            .route(
                "/api/places",
                get(|Allowed { decision, .. }: Allowed| async move {
                    decision.requires("audit").to_string()
                }),
            )
            .layer(from_fn_with_state(Arc::new(guard), middleware))
    }

    #[tokio::test]
    async fn an_obligation_nobody_carries_out_is_refused() {
        let token = token(&json!({}));
        let app = obligation_app(with_obligation());
        assert_eq!(
            status(app, "GET", "/api/places", Some(&token)).await,
            StatusCode::FORBIDDEN
        );
    }

    #[tokio::test]
    async fn a_handler_reads_the_obligations_the_service_declared() {
        let token = token(&json!({}));
        let app = obligation_app(with_obligation().honouring(["audit"]));
        let request = HttpRequest::builder()
            .uri("/api/places")
            .header(AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        let response = app.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 64)
            .await
            .unwrap();
        assert_eq!(&body[..], b"true");
    }

    #[tokio::test]
    async fn allowed_is_refused_where_nothing_was_decided() {
        let guard = Guard::new(
            config(false),
            verifier(),
            Arc::new(ReloadablePolicy::new(Policy::default_policy())),
        );
        assert_eq!(
            status(obligation_app(guard), "GET", "/api/places", None).await,
            StatusCode::UNAUTHORIZED
        );
    }

    // Public paths.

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
        let config = config(true);
        assert!(config.is_public("/swagger-ui"));
        assert!(config.is_public("/swagger-ui/index.html"));
        assert!(!config.is_public("/swagger-uiX"));
        assert!(!config.is_public("/api/swagger-ui"));
    }

    #[test]
    fn an_empty_prefix_opens_nothing() {
        let config = config(true).public_prefix("");
        assert!(!config.is_public("/api/anything"));
        assert!(!config.is_public("/"));
        assert!(config.is_public("/swagger-ui/index.html"));
    }

    #[test]
    fn public_paths_match_exactly() {
        assert!(!config(true).is_public("/metrics.prom/secret"));
    }

    // Actions.

    #[test]
    fn methods_map_to_actions() {
        let config = config(true);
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
        let config = config(true);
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
        let config = config(true);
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

    #[tokio::test]
    async fn an_encoded_path_does_not_reach_a_destructive_handler_with_write_access() {
        let app = Router::new()
            .route("/api/places/{op}", post(|| async { "ok" }))
            .layer(from_fn_with_state(guard(true), middleware));
        let token = token(&json!({ "access": ["write"] }));
        for path in ["/api/places/%6Derge", "/api/places/merg%65"] {
            assert_eq!(
                status(app.clone(), "POST", path, Some(&token)).await,
                StatusCode::FORBIDDEN,
                "{path}"
            );
        }
    }

    // Parsing.

    #[test]
    fn on_off_settings_parse() {
        for value in ["1", "true", "TRUE", " yes ", "on"] {
            assert_eq!(parse_bool(value), Some(true), "{value}");
        }
        for value in ["0", "false", "FALSE", " no ", "off"] {
            assert_eq!(parse_bool(value), Some(false), "{value}");
        }
        for value in ["", "junk", "ture", "of"] {
            assert_eq!(parse_bool(value), None, "{value}");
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
        let cfg = config(true).destructive_post_suffix("/");
        assert_eq!(derive_action(&Method::POST, "/a", &cfg), Action::Write);
        assert!(!cfg.is_public("/swagger-ui/%2e%2e/secret"));
        assert!(!cfg.is_public("/swagger-ui/%2fsecret"));
        assert!(!cfg.is_public("/swagger-ui/%zz"));
    }

    // Enforcement off.

    #[tokio::test]
    async fn with_enforcement_off_no_token_is_needed() {
        let status = status(app(false), "POST", "/api/places/merge", None).await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn auth_user_verifies_even_with_enforcement_off() {
        assert_eq!(
            status(app(false), "GET", "/api/whoami", None).await,
            StatusCode::UNAUTHORIZED
        );
        let token = token(&json!({}));
        assert_eq!(
            status(app(false), "GET", "/api/whoami", Some(&token)).await,
            StatusCode::OK
        );
    }

    #[tokio::test]
    async fn auth_user_fails_closed_without_the_middleware() {
        let app = Router::new().route("/api/whoami", get(whoami));
        let token = token(&json!({}));
        assert_eq!(
            status(app, "GET", "/api/whoami", Some(&token)).await,
            StatusCode::UNAUTHORIZED
        );
    }

    // Enforcement on: authentication.

    #[tokio::test]
    async fn public_paths_need_no_token() {
        assert_eq!(
            status(app(true), "GET", "/_health/live", None).await,
            StatusCode::OK
        );
    }

    #[tokio::test]
    async fn a_refusal_tells_the_caller_nothing_about_why() {
        async fn answer(method: &str, header: Option<String>) -> (StatusCode, String) {
            let mut request = HttpRequest::builder().method(method).uri("/api/places");
            if let Some(header) = header {
                request = request.header(AUTHORIZATION, header);
            }
            let request = request.body(Body::empty()).unwrap();
            let response = app(true).oneshot(request).await.unwrap();
            let status = response.status();
            let body = axum::body::to_bytes(response.into_body(), 1024)
                .await
                .unwrap();
            (status, String::from_utf8(body.to_vec()).unwrap())
        }

        let forged = sign(&[9; 32], FAR_FUTURE, &json!({}));
        for header in [
            None,
            Some("Basic abc".to_string()),
            Some("Bearer garbage".to_string()),
            Some(format!("Bearer {forged}")),
        ] {
            let refused = (
                StatusCode::UNAUTHORIZED,
                r#"{"type":"about:blank","title":"Unauthorized","status":401,"detail":"invalid token","code":"unauthorized"}"#.to_string(),
            );
            assert_eq!(answer("GET", header).await, refused);
        }

        let token = token(&json!({}));
        let refused = (
            StatusCode::FORBIDDEN,
            r#"{"type":"about:blank","title":"Forbidden","status":403,"detail":"forbidden","code":"forbidden"}"#.to_string(),
        );
        assert_eq!(
            answer("POST", Some(format!("Bearer {token}"))).await,
            refused
        );
    }

    #[test]
    fn a_rejection_answers_with_the_problem_media_type() {
        let response = invalid_token().into_response();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            response.headers()[axum::http::header::CONTENT_TYPE],
            axa_problem::PROBLEM_JSON
        );
    }

    #[test]
    fn a_401_carries_a_bearer_challenge_and_a_403_does_not() {
        let refused = invalid_token().into_response();
        assert_eq!(refused.headers()[WWW_AUTHENTICATE], "Bearer");
        let forbidden = Rejection(StatusCode::FORBIDDEN, FORBIDDEN.to_string()).into_response();
        assert!(forbidden.headers().get(WWW_AUTHENTICATE).is_none());
    }

    #[tokio::test]
    async fn a_missing_token_is_a_401() {
        assert_eq!(
            status(app(true), "GET", "/api/places", None).await,
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn an_unlisted_path_is_protected_too() {
        assert_eq!(
            status(app(true), "GET", "/api/anything-new", None).await,
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn garbage_is_a_401() {
        assert_eq!(
            status(app(true), "GET", "/api/places", Some("v4.public.garbage")).await,
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn a_token_signed_by_another_key_is_a_401() {
        let forged = sign(&OTHER_SEED, FAR_FUTURE, &json!({ "access": ["admin"] }));
        assert_eq!(
            status(app(true), "GET", "/api/places", Some(&forged)).await,
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn an_expired_token_is_a_401() {
        let expired = sign(&SEED, IAT + 1, &json!({ "access": ["admin"] }));
        assert_eq!(
            status(app(true), "GET", "/api/places", Some(&expired)).await,
            StatusCode::UNAUTHORIZED
        );
    }

    // Enforcement on: authorization under the default policy.

    #[tokio::test]
    async fn any_valid_token_may_read() {
        let token = token(&json!({}));
        assert_eq!(
            status(app(true), "GET", "/api/places", Some(&token)).await,
            StatusCode::OK
        );
    }

    #[tokio::test]
    async fn no_attributes_means_no_mutation() {
        let token = token(&json!({}));
        assert_eq!(
            status(app(true), "POST", "/api/places", Some(&token)).await,
            StatusCode::FORBIDDEN
        );
    }

    #[tokio::test]
    async fn write_access_writes_but_cannot_delete_or_merge() {
        let token = token(&json!({ "access": ["write"] }));
        assert_eq!(
            status(app(true), "POST", "/api/places", Some(&token)).await,
            StatusCode::OK
        );
        assert_eq!(
            status(app(true), "DELETE", "/api/places/1", Some(&token)).await,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            status(app(true), "POST", "/api/places/merge", Some(&token)).await,
            StatusCode::FORBIDDEN
        );
    }

    #[tokio::test]
    async fn a_trailing_slash_does_not_reach_a_destructive_route_with_write_access() {
        let token = token(&json!({ "access": ["write"] }));
        assert_eq!(
            status(app(true), "POST", "/api/places/merge/", Some(&token)).await,
            StatusCode::FORBIDDEN
        );
    }

    #[tokio::test]
    async fn admin_access_may_delete_and_merge() {
        let token = token(&json!({ "access": ["admin"] }));
        assert_eq!(
            status(app(true), "DELETE", "/api/places/1", Some(&token)).await,
            StatusCode::OK
        );
        assert_eq!(
            status(app(true), "POST", "/api/places/merge", Some(&token)).await,
            StatusCode::OK
        );
    }

    #[tokio::test]
    async fn a_machine_peer_may_do_everything() {
        let token = token(&json!({ "svc": ["true"] }));
        assert_eq!(
            status(app(true), "POST", "/api/places/merge", Some(&token)).await,
            StatusCode::OK
        );
    }

    #[tokio::test]
    async fn an_edited_policy_applies_to_the_next_request() {
        let policy = Arc::new(ReloadablePolicy::new(Policy::default_policy()));
        let guard = Arc::new(Guard::new(config(true), verifier(), policy.clone()));
        let app = Router::new()
            .route("/api/places", get(|| async { "ok" }))
            .layer(from_fn_with_state(guard, middleware));
        let token = token(&json!({}));
        assert_eq!(
            status(app.clone(), "GET", "/api/places", Some(&token)).await,
            StatusCode::OK
        );
        policy.store(
            Policy::from_json(r#"{"rules":[{"effect":"deny","actions":["read"],"when":{}}]}"#)
                .unwrap(),
        );
        assert_eq!(
            status(app, "GET", "/api/places", Some(&token)).await,
            StatusCode::FORBIDDEN
        );
    }

    // Tenants.

    fn tenant_app(config: GuardConfig) -> Router {
        let guard = Guard::new(
            config,
            verifier(),
            Arc::new(ReloadablePolicy::new(Policy::default_policy())),
        );
        Router::new()
            .route(
                "/api/tenant",
                get(|tenant: Tenant| async move { tenant.to_string() }),
            )
            .route(
                "/metrics.prom",
                get(|tenant: Tenant| async move { tenant.to_string() }),
            )
            .layer(from_fn_with_state(Arc::new(guard), middleware))
    }

    async fn tenant_call(app: Router, path: &str, token: Option<&str>) -> Response {
        let mut request = HttpRequest::builder().uri(path);
        if let Some(token) = token {
            request = request.header(AUTHORIZATION, format!("Bearer {token}"));
        }
        app.oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    async fn body_of(response: Response) -> String {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[test]
    fn a_tenant_id_is_a_dns_label_in_lower_case() {
        for id in ["acme", "a", "acme-2", "0", &"a".repeat(63)] {
            assert!(is_tenant_id(id), "{id}");
        }
        for id in [
            "",
            "Acme",
            "-acme",
            "acme-",
            "ac me",
            "acme.corp",
            "acme_corp",
            "é",
            "acme'--",
            &"a".repeat(64),
        ] {
            assert!(!is_tenant_id(id), "{id}");
        }
    }

    #[tokio::test]
    async fn a_tenant_is_exactly_one_valid_id_from_the_verified_token() {
        let app = tenant_app(GuardConfig::new("place"));
        let response = tenant_call(
            app.clone(),
            "/api/tenant",
            Some(&token(&json!({ "tenant": ["acme"] }))),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(body_of(response).await, "acme");

        for attrs in [
            json!({}),
            json!({ "tenant": [] }),
            json!({ "tenant": ["acme", "globex"] }),
            json!({ "tenant": ["Acme"] }),
            json!({ "org": ["acme"] }),
        ] {
            let response = tenant_call(app.clone(), "/api/tenant", Some(&token(&attrs))).await;
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{attrs}");
            let body = body_of(response).await;
            assert!(body.contains(r#""code":"no_tenant""#), "{body}");
            assert!(!body.contains("acme") && !body.contains("Acme"), "{body}");
        }
    }

    #[tokio::test]
    async fn with_no_verified_caller_there_is_no_tenant() {
        let app = tenant_app(GuardConfig::new("place").public_path("/metrics.prom"));
        let response = tenant_call(app.clone(), "/api/tenant", None).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        // A public path decides nothing, so even a valid token gives no tenant there.
        let valid = token(&json!({ "tenant": ["acme"] }));
        let response = tenant_call(app, "/metrics.prom", Some(&valid)).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(response.headers()[WWW_AUTHENTICATE], "Bearer");
        // Without the middleware at all, it fails closed.
        let bare = Router::new().route(
            "/api/tenant",
            get(|tenant: Tenant| async move { tenant.to_string() }),
        );
        let response = tenant_call(bare, "/api/tenant", Some(&valid)).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn from_extensions_finds_the_tenant_the_extractor_finds() {
        let from_extensions = |request: axum::extract::Request| async move {
            match Tenant::from_extensions(request.extensions()) {
                Ok(tenant) => tenant.to_string(),
                Err(rejection) => format!("{rejection:?}"),
            }
        };
        let guard = Guard::new(
            GuardConfig::new("place").tenant_attribute("org"),
            verifier(),
            Arc::new(ReloadablePolicy::new(Policy::default_policy())),
        );
        let app = Router::new()
            .route("/api/tenant", get(from_extensions))
            .layer(from_fn_with_state(Arc::new(guard), middleware));
        for (attrs, expected) in [
            (json!({ "org": ["acme"] }), "acme"),
            (json!({ "tenant": ["acme"] }), "NoTenant"),
            (json!({ "org": ["acme", "globex"] }), "NoTenant"),
        ] {
            let response = tenant_call(app.clone(), "/api/tenant", Some(&token(&attrs))).await;
            assert_eq!(body_of(response).await, expected, "{attrs}");
        }
        let bare = Router::new().route("/api/tenant", get(from_extensions));
        let valid = token(&json!({ "org": ["acme"] }));
        let response = tenant_call(bare, "/api/tenant", Some(&valid)).await;
        assert_eq!(body_of(response).await, "Unauthenticated");
    }

    #[tokio::test]
    async fn a_suspended_tenant_is_refused_from_its_next_request() {
        use std::{collections::HashSet, sync::RwLock};

        let suspended: Arc<RwLock<HashSet<String>>> = Arc::default();
        let list = Arc::clone(&suspended);
        let check = SuspendedCheck::new(move |tenant| {
            list.read()
                .map_or(true, |list| list.contains(tenant.as_str()))
        });
        let guard = Guard::new(
            GuardConfig::new("place"),
            verifier(),
            Arc::new(ReloadablePolicy::new(Policy::default_policy())),
        );
        let app = Router::new()
            .route(
                "/api/tenant",
                get(|tenant: Tenant| async move { tenant.to_string() }),
            )
            .layer(from_fn_with_state(check, refuse_suspended))
            .layer(from_fn_with_state(Arc::new(guard), middleware));
        let acme = token(&json!({ "tenant": ["acme"] }));
        let globex = token(&json!({ "tenant": ["globex"] }));
        let call = |token: String| {
            let app = app.clone();
            async move {
                let response = tenant_call(app, "/api/tenant", Some(&token)).await;
                (response.status(), body_of(response).await)
            }
        };

        assert_eq!(call(acme.clone()).await.0, StatusCode::OK);
        suspended.write().unwrap().insert("acme".to_string());
        let (status, body) = call(acme.clone()).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(body.contains(r#""code":"tenant_suspended""#), "{body}");
        assert_eq!(call(globex).await, (StatusCode::OK, "globex".to_string()));
        suspended.write().unwrap().remove("acme");
        assert_eq!(call(acme).await.0, StatusCode::OK);

        // No tenant: passed on, and refused by the extractor as ever.
        let (status, body) = call(token(&json!({}))).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(body.contains(r#""code":"no_tenant""#), "{body}");

        // Mounted without the guard middleware: fails closed rather than bypassing suspension.
        let bare = Router::new()
            .route("/api/open", get(|| async { "ok" }))
            .layer(from_fn_with_state(
                SuspendedCheck::new(|_| true),
                refuse_suspended,
            ));
        let response = tenant_call(bare, "/api/open", None).await;
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);

        // Mounted inside the guard on a public path (Guard extension present, Allowed absent):
        // passes through rather than failing closed with 500.
        let public_app = Router::new()
            .route("/_health/live", get(|| async { "ok" }))
            .layer(from_fn_with_state(
                SuspendedCheck::new(|_| true),
                refuse_suspended,
            ))
            .layer(from_fn_with_state(self::guard(true), middleware));
        let response = tenant_call(public_app, "/_health/live", None).await;
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn the_guard_can_name_the_tenant_attribute() {
        let app = tenant_app(GuardConfig::new("place").tenant_attribute("org"));
        let org = token(&json!({ "org": ["acme"] }));
        let response = tenant_call(app.clone(), "/api/tenant", Some(&org)).await;
        assert_eq!(body_of(response).await, "acme");
        let tenant = token(&json!({ "tenant": ["acme"] }));
        let response = tenant_call(app, "/api/tenant", Some(&tenant)).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }

    /// The headers of a request bearing `token`.
    fn bearing(token: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::AUTHORIZATION,
            format!("Bearer {token}").parse().unwrap(),
        );
        headers
    }

    #[test]
    fn enforce_and_authorize_decide_as_the_middleware_does() {
        let guard = guard(true);
        let nobody = HeaderMap::new();
        for refused in [
            guard.enforce(&Method::GET, "/api/places", &nobody),
            guard
                .authorize(&Method::GET, "/api/places", &nobody)
                .map(|_| ()),
        ] {
            assert_eq!(refused.unwrap_err().0, StatusCode::UNAUTHORIZED);
        }

        let writer = bearing(&token(&json!({ "access": ["write"] })));
        assert_eq!(
            guard
                .enforce(&Method::DELETE, "/api/places/1", &writer)
                .unwrap_err()
                .0,
            StatusCode::FORBIDDEN
        );
        assert!(guard.enforce(&Method::POST, "/api/places", &writer).is_ok());
        let allowed = guard
            .authorize(&Method::POST, "/api/places", &writer)
            .unwrap()
            .expect("a protected path that was allowed says what was allowed");
        assert_eq!(allowed.claims.email, "alice@example.com");

        assert!(
            guard
                .authorize(&Method::GET, "/metrics.prom", &nobody)
                .unwrap()
                .is_none(),
            "a public path needs no decision"
        );
    }

    #[test]
    fn a_guard_shows_its_config_and_nothing_of_its_keys() {
        let text = format!("{:?}", guard(true));
        assert!(text.starts_with("Guard"), "{text}");
        assert!(text.contains("place"), "{text}");
    }

    #[tokio::test]
    async fn an_empty_or_whitespace_subject_is_refused() {
        let guard = guard(true);
        for sub in ["", "   "] {
            let payload = json!({
                "sub": sub,
                "email": "alice@example.com",
                "name": "Alice",
                "iss": ISSUER,
                "aud": AUDIENCE,
                "exp": FAR_FUTURE,
                "iat": IAT,
                "sid": "test-sid",
                "attrs": {},
            })
            .to_string();
            let keypair = SigningKey::from_bytes(&SEED).to_keypair_bytes();
            let key = Key::<64>::from(keypair);
            let private = PasetoAsymmetricPrivateKey::<V4, Public>::from(&key);
            let footer = format!(r#"{{"kid":"{}"}}"#, kid(&SEED));
            let mut builder = Paseto::<V4, Public>::builder();
            builder.set_payload(Payload::from(payload.as_str()));
            builder.set_footer(Footer::from(footer.as_str()));
            let token = builder.try_sign(&private).unwrap();

            let mut headers = HeaderMap::new();
            headers.insert(
                axum::http::header::AUTHORIZATION,
                format!("Bearer {token}").parse().unwrap(),
            );
            assert!(guard.claims(&headers).is_err(), "subject {sub:?} must fail");
        }
    }

    #[tokio::test]
    async fn auth_user_reuses_allowed_claims_when_enforcement_is_on() {
        let tok = token(&json!({ "access": ["read"] }));
        let response = tenant_call(app(true), "/api/whoami", Some(&tok)).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_ne!(body_of(response).await, "");

        let cfg = GuardConfig::new("place").public_prefix("/docs");
        assert!(cfg.is_public("/docs/hello%20world"));
        assert!(!cfg.is_public("/docs/%2z"));
        assert!(!cfg.is_public("/docs/%z2"));
        assert!(!cfg.is_public("/docs/%+a"));
    }

    struct StubVerifier {
        prefix: &'static str,
        outcome: Result<Claims, &'static str>,
    }

    impl TokenVerifier for StubVerifier {
        fn matches(&self, token: &str) -> bool {
            token.starts_with(self.prefix)
        }

        fn verify<'a>(&'a self, _token: &'a str) -> VerifyFuture<'a> {
            let result = self.outcome.clone().map_err(str::to_string);
            Box::pin(async move { result })
        }
    }

    fn stub_claims(sub: &str, access: &str, tenant: &str) -> Claims {
        let mut attrs = std::collections::BTreeMap::new();
        attrs.insert("access".to_string(), vec![access.to_string()]);
        attrs.insert("tenant".to_string(), vec![tenant.to_string()]);
        Claims {
            sub: sub.to_string(),
            email: "oidc@example.com".to_string(),
            name: "OIDC User".to_string(),
            iss: "https://idp.example.org".to_string(),
            aud: AUDIENCE.to_string(),
            exp: FAR_FUTURE,
            iat: IAT,
            nbf: None,
            sid: String::new(),
            scope: Vec::new(),
            roles: Vec::new(),
            attrs,
        }
    }

    #[tokio::test]
    async fn registered_verifiers_dispatch_before_paseto_without_fallthrough_and_share_policy() {
        let g = Arc::new(
            Guard::new(
                config(true),
                verifier(),
                Arc::new(ReloadablePolicy::new(Policy::default_policy())),
            )
            .with_verifier(Arc::new(StubVerifier {
                prefix: "fail.",
                outcome: Err("bad signature"),
            }))
            .with_verifier(Arc::new(StubVerifier {
                prefix: "fail.",
                outcome: Ok(stub_claims("u-2", "admin", "acme")),
            }))
            .with_verifier(Arc::new(StubVerifier {
                prefix: "oidc.",
                outcome: Ok(stub_claims("u-oidc", "write", "acme")),
            }))
            .with_verifier(Arc::new(StubVerifier {
                prefix: "blank.",
                outcome: Ok(stub_claims("   ", "admin", "acme")),
            })),
        );

        let router = Router::new()
            .route(
                "/api/places",
                get(|tenant: Tenant| async move { tenant.as_str().to_string() })
                    .post(|| async { "created" }),
            )
            .route(
                "/api/places/1",
                axum::routing::delete(|| async { "deleted" }),
            )
            .route("/api/whoami", get(whoami))
            .layer(from_fn_with_state(Arc::clone(&g), middleware));

        // OIDC token passes read, write, Tenant, AuthUser, and is denied delete by shared policy.
        let res = tenant_call(router.clone(), "/api/places", Some("oidc.valid")).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_of(res).await, "acme");
        assert_eq!(
            status(router.clone(), "POST", "/api/places", Some("oidc.valid")).await,
            StatusCode::OK
        );
        assert_eq!(
            status(
                router.clone(),
                "DELETE",
                "/api/places/1",
                Some("oidc.valid")
            )
            .await,
            StatusCode::FORBIDDEN
        );

        // Zero fallthrough: "fail." hits first_fail and returns 401 without calling second_catchall.
        assert_eq!(
            status(router.clone(), "GET", "/api/places", Some("fail.tok")).await,
            StatusCode::UNAUTHORIZED
        );

        // Blank subject from registered verifier is still refused as 401.
        assert_eq!(
            status(router.clone(), "GET", "/api/places", Some("blank.tok")).await,
            StatusCode::UNAUTHORIZED
        );

        // PASETO tokens still work through the same guard.
        let paseto_tok = token(&json!({ "access": ["write"], "tenant": ["globex"] }));
        let res = tenant_call(router.clone(), "/api/places", Some(&paseto_tok)).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_of(res).await, "globex");

        // authorize_async / enforce_async match middleware decisions.
        let oidc_headers = bearing("oidc.valid");
        assert!(
            g.enforce_async(&Method::POST, "/api/places", &oidc_headers)
                .await
                .is_ok()
        );
        assert_eq!(
            g.enforce_async(&Method::DELETE, "/api/places/1", &oidc_headers)
                .await
                .unwrap_err()
                .0,
            StatusCode::FORBIDDEN
        );
        assert!(
            g.authorize_async(&Method::GET, "/metrics.prom", &HeaderMap::new())
                .await
                .unwrap()
                .is_none()
        );

        // AuthUser verifies registered verifier even with enforcement off.
        let off_guard = Arc::new(
            Guard::new(
                config(false),
                verifier(),
                Arc::new(ReloadablePolicy::new(Policy::default_policy())),
            )
            .with_verifier(Arc::new(StubVerifier {
                prefix: "oidc.",
                outcome: Ok(stub_claims("u-oidc", "read", "acme")),
            })),
        );
        let off_router = Router::new()
            .route("/api/whoami", get(whoami))
            .layer(from_fn_with_state(off_guard, middleware));
        let res = tenant_call(off_router, "/api/whoami", Some("oidc.valid")).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_of(res).await, "\"oidc@example.com\"");
    }
}

#[cfg(test)]
mod properties {
    use axum::http::Method;
    use proptest::prelude::*;

    use super::{Action, GuardConfig, derive_action};

    proptest! {
        #[test]
        fn public_prefixes_refuse_encoded_dots_and_slashes(
            prefix in "[a-z][a-z0-9_-]{1,12}",
            trick in prop::sample::select(vec![
                "%2e%2e",
                "%2e",
                "..",
                ".",
                "%2f",
                "%5c",
                "%zz",
                "%00",
            ]),
        ) {
            let config = GuardConfig::new("item").public_prefix(format!("/{prefix}"));
            let ok_path = format!("/{prefix}/ok");
            prop_assert!(config.is_public(&ok_path));

            let bad_path = format!("/{prefix}/{trick}/secret");
            prop_assert!(!config.is_public(&bad_path), "{}", bad_path);
        }

        #[test]
        fn destructive_post_suffixes_survive_trailing_slashes(
            resource in "[a-z]{1,12}",
            suffix in prop::sample::select(vec![":delete", ":merge", ":purge"]),
            slashes in 0_usize..5_usize,
        ) {
            let config = GuardConfig::new("item").destructive_post_suffix(suffix);
            let trail = "/".repeat(slashes);
            let path = format!("/api/{resource}{suffix}{trail}");
            prop_assert_eq!(derive_action(&Method::POST, &path, &config), Action::Destructive);
        }
    }
}
