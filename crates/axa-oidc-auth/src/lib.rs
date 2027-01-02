//! OIDC JWT access-token verification with discovery, JWKS caching/refetching, and
//! role-claim mapping into [`authentication_verifier::Claims`].
//!
//! Register an [`OidcVerifier`] on [`axa_paseto_auth::Guard::with_verifier`] so one
//! middleware, one ABAC policy, and the standard `AuthUser`, `Allowed`, and `Tenant`
//! extractors cover both PASETO and OIDC bearer tokens.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};

use authentication_verifier::Claims;
use axa_environment::secret_from_lookup;
use axa_paseto_auth::{TokenVerifier, VerifyFuture, parse_bool};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
pub use jsonwebtoken;
use jsonwebtoken::{
    Algorithm, DecodingKey, Validation,
    errors::ErrorKind,
    jwk::{AlgorithmParameters, JwkSet},
};
use serde::Deserialize;
use serde_json::Value;
use thiserror::Error;
use tokio::sync::Mutex;
use tracing::Instrument as _;
use url::{Host, Url};

/// Default JWT claim read for caller roles when `{PREFIX}_OIDC_ROLES_CLAIM` is unset.
pub const DEFAULT_ROLES_CLAIM: &str = "roles";

/// Maximum bytes read from an OIDC discovery document or JWKS endpoint (1 MiB).
pub const MAX_BODY_BYTES: usize = 1_048_576;

/// Default minimum wait between JWKS refetches triggered by an unknown `kid`.
pub const DEFAULT_JWKS_REFRESH_COOLDOWN: Duration = Duration::from_secs(30);

/// Default HTTP timeout for discovery and JWKS fetches.
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Upper bound applied when honouring a JWKS response's `Cache-Control: max-age`
/// directive in [`OidcVerifier::spawn_refresh`] (24 hours).
pub const MAX_CACHE_CONTROL_REFRESH: Duration = Duration::from_hours(24);

/// Clock skew leeway for `exp` and `nbf`, in seconds.
pub const LEEWAY_SECONDS: u64 = 60;

/// Asymmetric signing algorithms accepted for OIDC access tokens.
/// Symmetric (`HS*`) and `none` are refused unconditionally.
const ALGORITHMS: &[Algorithm] = &[
    Algorithm::RS256,
    Algorithm::RS384,
    Algorithm::RS512,
    Algorithm::PS256,
    Algorithm::PS384,
    Algorithm::PS512,
    Algorithm::ES256,
    Algorithm::ES384,
    Algorithm::EdDSA,
];

/// Values of a `typ` claim with which a provider, such as Keycloak, marks a token that is
/// not an access token.
const OTHER_TOKEN_TYPES: &[&str] = &["ID", "Refresh", "Offline", "Logout"];

/// The member of an `events` claim that marks an OIDC back-channel logout token.
const LOGOUT_EVENT: &str = "http://schemas.openid.net/event/backchannel-logout";

/// Errors produced when configuring, discovering, or verifying with [`OidcVerifier`].
#[derive(Debug, Error)]
pub enum OidcError {
    /// Invalid or incomplete OIDC configuration.
    #[error("oidc configuration error: {0}")]
    Config(String),
    /// Discovery or JWKS HTTP fetch failed, exceeded size limits, or returned invalid data.
    #[error("oidc discovery error: {0}")]
    Discovery(String),
    /// Bearer token failed verification or claim checks.
    #[error("oidc token rejected: {0}")]
    Token(String),
}

/// Configuration for one OIDC identity provider.
#[derive(Clone, PartialEq, Eq)]
pub struct OidcSettings {
    /// Expected `iss` claim and discovery base URL (`https://...`, or `http://` on loopback).
    pub issuer: String,
    /// Accepted `aud` values (must be non-empty). Name the API, never a client that signs
    /// users in: an ID token is addressed to that client, and not every provider marks
    /// one so that [`OidcVerifier::verify`] can refuse it.
    pub audiences: Vec<String>,
    /// Dotted claim path carrying caller roles (defaults to `"roles"`).
    pub roles_claim: String,
    /// Map from provider role name to ABAC attribute name → values.
    pub role_map: BTreeMap<String, BTreeMap<String, Vec<String>>>,
    /// Whether `email_verified` must be boolean `true` when `email` is present/required.
    pub require_verified_email: bool,
    /// Minimum wait between unknown-`kid` JWKS refetches.
    pub jwks_refresh_cooldown: Duration,
    /// HTTP timeout for discovery and JWKS fetches.
    pub request_timeout: Duration,
}

impl fmt::Debug for OidcSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OidcSettings")
            .field("issuer", &self.issuer)
            .field("audiences", &self.audiences)
            .field("roles_claim", &self.roles_claim)
            .field("role_map_entries", &self.role_map.len())
            .field("require_verified_email", &self.require_verified_email)
            .field("jwks_refresh_cooldown", &self.jwks_refresh_cooldown)
            .field("request_timeout", &self.request_timeout)
            .finish_non_exhaustive()
    }
}

impl OidcSettings {
    /// Build settings with defaults (`roles_claim = "roles"`, `require_verified_email = true`,
    /// 30s refresh cooldown, 10s HTTP timeout).
    ///
    /// # Errors
    ///
    /// Fails closed when `issuer` is not a valid HTTPS (or loopback HTTP) URL without
    /// embedded credentials, or when `audiences` is empty.
    pub fn new(issuer: impl Into<String>, audiences: Vec<String>) -> Result<Self, OidcError> {
        let issuer = issuer.into().trim().to_string();
        validate_url(&issuer)?;
        let audiences: Vec<String> = audiences
            .into_iter()
            .map(|a| a.trim().to_string())
            .filter(|a| !a.is_empty())
            .collect();
        if audiences.is_empty() {
            return Err(OidcError::Config(
                "at least one OIDC audience is required".to_string(),
            ));
        }
        Ok(Self {
            issuer,
            audiences,
            roles_claim: DEFAULT_ROLES_CLAIM.to_string(),
            role_map: BTreeMap::new(),
            require_verified_email: true,
            jwks_refresh_cooldown: DEFAULT_JWKS_REFRESH_COOLDOWN,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
        })
    }

    /// Read `{prefix}_OIDC_*` variables through `lookup`.
    ///
    /// Variables read:
    /// - `{prefix}_OIDC_ISSUER`
    /// - `{prefix}_OIDC_AUDIENCES` (comma-separated, required when issuer is set; see
    ///   [`OidcSettings::audiences`])
    /// - `{prefix}_OIDC_ROLES_CLAIM` (optional, default `"roles"`)
    /// - `{prefix}_OIDC_ROLE_MAP` or `{prefix}_OIDC_ROLE_MAP_FILE` (optional JSON)
    /// - `{prefix}_OIDC_REQUIRE_VERIFIED_EMAIL` (optional bool, default `true`)
    ///
    /// Returns `Ok(None)` only when none of these variables are set. Any partial or
    /// invalid configuration fails closed.
    ///
    /// # Errors
    ///
    /// Returns [`OidcError::Config`] on partial or invalid settings.
    pub fn from_lookup(
        prefix: &str,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Result<Option<Self>, OidcError> {
        let var = |suffix: &str| format!("{prefix}_OIDC_{suffix}");
        let non_blank = |key: &str| lookup(key).filter(|v| !v.trim().is_empty());

        let issuer_key = var("ISSUER");
        let audiences_key = var("AUDIENCES");
        let roles_key = var("ROLES_CLAIM");
        let role_map_key = var("ROLE_MAP");
        let verified_key = var("REQUIRE_VERIFIED_EMAIL");

        let issuer = non_blank(&issuer_key);
        let audiences_raw = non_blank(&audiences_key);
        let roles_raw = non_blank(&roles_key);
        let verified_raw = non_blank(&verified_key);
        let role_map_raw = secret_from_lookup(&role_map_key, &lookup)
            .map_err(|error| OidcError::Config(error.to_string()))?;

        let Some(issuer) = issuer else {
            if audiences_raw.is_some()
                || roles_raw.is_some()
                || role_map_raw.is_some()
                || verified_raw.is_some()
            {
                return Err(OidcError::Config(format!(
                    "{issuer_key} is required when other {prefix}_OIDC_* settings are set"
                )));
            }
            return Ok(None);
        };

        let audiences: Vec<String> = audiences_raw
            .as_deref()
            .unwrap_or("")
            .split(',')
            .map(|item| item.trim().to_string())
            .filter(|item| !item.is_empty())
            .collect();
        if audiences.is_empty() {
            return Err(OidcError::Config(format!(
                "{audiences_key} is required when {issuer_key} is set"
            )));
        }

        let mut settings = Self::new(issuer, audiences)?;
        if let Some(claim) = roles_raw {
            settings.roles_claim = claim.trim().to_string();
        }
        if let Some(json) = role_map_raw {
            settings.role_map = serde_json::from_str(&json).map_err(|error| {
                OidcError::Config(format!("{role_map_key} is not valid JSON: {error}"))
            })?;
        }
        if let Some(raw) = verified_raw {
            settings.require_verified_email = parse_bool(&raw).ok_or_else(|| {
                OidcError::Config(format!("{verified_key} is not a valid boolean"))
            })?;
        }
        Ok(Some(settings))
    }

    /// Read `{prefix}_OIDC_*` variables from the process environment.
    ///
    /// Non-UTF-8 environment variables fail closed rather than reading as unset.
    ///
    /// # Errors
    ///
    /// Returns [`OidcError::Config`] on non-UTF-8, partial, or invalid settings.
    pub fn from_env(prefix: &str) -> Result<Option<Self>, OidcError> {
        let suffixes = [
            "ISSUER",
            "AUDIENCES",
            "ROLES_CLAIM",
            "ROLE_MAP",
            "ROLE_MAP_FILE",
            "REQUIRE_VERIFIED_EMAIL",
        ];
        let mut values = BTreeMap::new();
        for suffix in suffixes {
            let key = format!("{prefix}_OIDC_{suffix}");
            if let Some(raw) = std::env::var_os(&key) {
                let text = raw
                    .into_string()
                    .map_err(|_| OidcError::Config(format!("{key} is not valid UTF-8")))?;
                values.insert(key, text);
            }
        }
        Self::from_lookup(prefix, |key| values.get(key).cloned())
    }

    /// Safe-to-print `(KEY, VALUE)` summary of these settings for `service check`.
    ///
    /// Never includes raw secrets or inline role-map contents; prints the issuer URL
    /// (already validated free of credentials), audiences, role-claim path, number of
    /// role-map entries, email-verification flag, and refresh cooldown.
    #[must_use]
    pub fn redacted_settings(&self, prefix: &str) -> Vec<(String, String)> {
        vec![
            (format!("{prefix}_OIDC_ISSUER"), self.issuer.clone()),
            (format!("{prefix}_OIDC_AUDIENCES"), self.audiences.join(",")),
            (
                format!("{prefix}_OIDC_ROLES_CLAIM"),
                self.roles_claim.clone(),
            ),
            (
                format!("{prefix}_OIDC_ROLE_MAP_ENTRIES"),
                self.role_map.len().to_string(),
            ),
            (
                format!("{prefix}_OIDC_REQUIRE_VERIFIED_EMAIL"),
                self.require_verified_email.to_string(),
            ),
            (
                format!("{prefix}_OIDC_JWKS_REFRESH_COOLDOWN_SECS"),
                self.jwks_refresh_cooldown.as_secs().to_string(),
            ),
        ]
    }
}

/// Validate that `raw` is a syntactically valid `https://` URL (or `http://` targeting
/// an exact loopback host: `localhost`, `127.0.0.1`, or `::1`), with no embedded
/// username, password, query, or fragment.
fn validate_url(raw: &str) -> Result<Url, OidcError> {
    let parsed =
        Url::parse(raw).map_err(|_| OidcError::Config("URL could not be parsed".to_string()))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(OidcError::Config(
            "URL must not contain user or password credentials".to_string(),
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(OidcError::Config(
            "URL must not contain a query string or fragment".to_string(),
        ));
    }
    let allowed_scheme = match parsed.scheme() {
        "https" => parsed.host().is_some(),
        "http" => is_loopback_host(parsed.host().as_ref()),
        _ => false,
    };
    if !allowed_scheme {
        return Err(OidcError::Config(
            "URL must use https (http is allowed only for loopback hosts)".to_string(),
        ));
    }
    Ok(parsed)
}

fn is_loopback_host(host: Option<&Host<&str>>) -> bool {
    match host {
        Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// Validate a discovered `jwks_uri` (may carry a query string, must still be HTTPS or
/// loopback HTTP without credentials).
fn validate_jwks_url(raw: &str) -> Result<Url, OidcError> {
    let parsed = Url::parse(raw)
        .map_err(|_| OidcError::Discovery("jwks_uri could not be parsed".to_string()))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(OidcError::Discovery(
            "jwks_uri must not contain user or password credentials".to_string(),
        ));
    }
    let allowed_scheme = match parsed.scheme() {
        "https" => parsed.host().is_some(),
        "http" => is_loopback_host(parsed.host().as_ref()),
        _ => false,
    };
    if !allowed_scheme {
        return Err(OidcError::Discovery(
            "jwks_uri must use https (http is allowed only for loopback hosts)".to_string(),
        ));
    }
    Ok(parsed)
}

/// Extract the unverified `iss` string from a 3-segment JWT payload.
///
/// Used only to route a non-PASETO bearer token to a configured [`OidcVerifier`].
/// Never trust the returned string as identity; cryptographic verification still
/// validates `iss` against the configured issuer.
#[must_use]
pub fn unverified_jwt_issuer(token: &str) -> Option<String> {
    if token.starts_with("v4.") {
        return None;
    }
    let mut parts = token.split('.');
    let header = parts.next()?;
    let payload = parts.next()?;
    let sig = parts.next()?;
    if header.is_empty() || payload.is_empty() || sig.is_empty() || parts.next().is_some() {
        return None;
    }
    let bytes = URL_SAFE_NO_PAD.decode(payload).ok()?;
    serde_json::from_slice::<Value>(&bytes)
        .ok()?
        .get("iss")?
        .as_str()
        .map(str::to_string)
}

#[derive(Deserialize)]
struct DiscoveryDocument {
    issuer: String,
    jwks_uri: String,
}

#[derive(Clone)]
enum PreparedEntry {
    Valid(Arc<DecodingKey>),
    Symmetric,
    Unusable(String),
}

struct PreparedJwks {
    by_kid: BTreeMap<String, PreparedEntry>,
    sole: Option<PreparedEntry>,
    max_age: Option<Duration>,
    /// Whether any key of the set can verify a signature.
    usable: bool,
}

impl PreparedJwks {
    fn from_jwk_set(keys: JwkSet, max_age: Option<Duration>) -> Self {
        let count = keys.keys.len();
        let mut by_kid = BTreeMap::new();
        let mut first_entry = None;
        let mut usable = false;
        for jwk in keys.keys {
            let entry = if matches!(jwk.algorithm, AlgorithmParameters::OctetKey(_)) {
                PreparedEntry::Symmetric
            } else {
                match DecodingKey::from_jwk(&jwk) {
                    Ok(dk) => PreparedEntry::Valid(Arc::new(dk)),
                    Err(error) => PreparedEntry::Unusable(format!("unusable JWK: {error}")),
                }
            };
            usable |= matches!(entry, PreparedEntry::Valid(_));
            if first_entry.is_none() {
                first_entry = Some(entry.clone());
            }
            if let Some(kid) = jwk.common.key_id {
                by_kid.entry(kid).or_insert(entry);
            }
        }
        let sole = (count == 1).then_some(first_entry).flatten();
        Self {
            by_kid,
            sole,
            max_age,
            usable,
        }
    }

    fn lookup(&self, kid: Option<&str>) -> Option<&PreparedEntry> {
        match kid {
            Some(kid) => self.by_kid.get(kid),
            None => self.sole.as_ref(),
        }
    }
}

/// Verifies access tokens from one OIDC identity provider using its discovery document
/// and JWKS endpoint.
///
/// Decoded verification keys are cached behind an in-memory [`RwLock`] that is never
/// held across network I/O, while unknown-`kid` JWKS refetches are serialized and
/// cooldown-gated behind a separate async mutex so neither cache stampedes nor
/// bogus-`kid` requests block concurrent verification of valid tokens. A refetch runs
/// in a task of its own, so it finishes and stores the keys even when the request that
/// started it is dropped.
pub struct OidcVerifier {
    settings: OidcSettings,
    // Both shared with the refetch task, which outlives a caller that goes away.
    keys: Arc<RwLock<Option<Arc<PreparedJwks>>>>,
    refresh_lock: Arc<Mutex<Option<Instant>>>,
    http: Option<reqwest::Client>,
}

impl fmt::Debug for OidcVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OidcVerifier")
            .field("settings", &self.settings)
            .finish_non_exhaustive()
    }
}

fn install_tls_provider() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

fn build_http_client(timeout: Duration) -> Result<reqwest::Client, OidcError> {
    install_tls_provider();
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout)
        .build()
        .map_err(|error| OidcError::Config(format!("could not build HTTP client: {error}")))
}

/// Parse a positive `max-age=<seconds>` directive from an HTTP `Cache-Control` header.
///
/// Returns `None` when `no-store` or `no-cache` is present, when `max-age` is absent,
/// zero, or not a valid non-negative integer.
fn parse_cache_control_max_age(header: &str) -> Option<Duration> {
    let mut max_age = None;
    for raw in header.split(',') {
        let directive = raw.trim();
        if directive.eq_ignore_ascii_case("no-store") || directive.eq_ignore_ascii_case("no-cache")
        {
            return None;
        }
        if let Some((name, value)) = directive.split_once('=')
            && name.trim().eq_ignore_ascii_case("max-age")
        {
            let value = value.trim().trim_matches('"');
            let secs = value.parse::<u64>().ok()?;
            if secs == 0 {
                return None;
            }
            max_age = Some(Duration::from_secs(secs));
        }
    }
    max_age
}

async fn fetch_bounded_json<T: serde::de::DeserializeOwned>(
    client: &reqwest::Client,
    url: Url,
    label: &str,
) -> Result<(T, Option<Duration>), OidcError> {
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|error| OidcError::Discovery(format!("{label} request failed: {error}")))?;
    if !response.status().is_success() {
        return Err(OidcError::Discovery(format!(
            "{label} returned HTTP {}",
            response.status().as_u16()
        )));
    }
    let max_age = response
        .headers()
        .get(reqwest::header::CACHE_CONTROL)
        .and_then(|value| value.to_str().ok())
        .and_then(parse_cache_control_max_age);
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| OidcError::Discovery(format!("failed reading {label}: {error}")))?
    {
        let next_len = body
            .len()
            .checked_add(chunk.len())
            .ok_or_else(|| OidcError::Discovery(format!("{label} exceeded size limit")))?;
        if next_len > MAX_BODY_BYTES {
            return Err(OidcError::Discovery(format!(
                "{label} exceeded {MAX_BODY_BYTES} byte limit"
            )));
        }
        body.extend_from_slice(&chunk);
    }
    let parsed = serde_json::from_slice(&body)
        .map_err(|error| OidcError::Discovery(format!("invalid {label} JSON: {error}")))?;
    Ok((parsed, max_age))
}

/// Fetch the provider's discovery document and then its JWKS.
async fn fetch_keys(
    http: &reqwest::Client,
    issuer: &str,
) -> Result<(JwkSet, Option<Duration>), OidcError> {
    let discovery_raw = format!(
        "{}/.well-known/openid-configuration",
        issuer.trim_end_matches('/')
    );
    let discovery_url = validate_jwks_url(&discovery_raw)?;
    let (doc, _): (DiscoveryDocument, _) =
        fetch_bounded_json(http, discovery_url, "OIDC discovery document").await?;
    if doc.issuer != issuer {
        return Err(OidcError::Discovery(
            "discovery document issuer does not match configured issuer".to_string(),
        ));
    }
    let jwks_url = validate_jwks_url(&doc.jwks_uri)?;
    fetch_bounded_json(http, jwks_url, "OIDC JWKS").await
}

/// Replace the cached keys with those of `jwk_set`. A set with no usable key is refused and
/// leaves them as they are, so that a provider answering with an empty set for a moment
/// does not turn every token away.
fn store_keys(
    slot: &RwLock<Option<Arc<PreparedJwks>>>,
    jwk_set: JwkSet,
    max_age: Option<Duration>,
) -> Result<(), OidcError> {
    let prepared = PreparedJwks::from_jwk_set(jwk_set, max_age);
    if !prepared.usable {
        return Err(OidcError::Discovery(
            "OIDC JWKS holds no usable key".to_string(),
        ));
    }
    if let Ok(mut guard) = slot.write() {
        *guard = Some(Arc::new(prepared));
    }
    Ok(())
}

impl OidcVerifier {
    /// Build a verifier whose keys are fetched lazily on first verification (or via
    /// [`OidcVerifier::ready`]).
    ///
    /// # Errors
    ///
    /// Fails if `settings` are invalid or the HTTP client cannot be constructed.
    pub fn new(settings: OidcSettings) -> Result<Self, OidcError> {
        validate_url(&settings.issuer)?;
        if settings.audiences.is_empty() {
            return Err(OidcError::Config(
                "at least one OIDC audience is required".to_string(),
            ));
        }
        let http = build_http_client(settings.request_timeout)?;
        Ok(Self {
            settings,
            keys: Arc::new(RwLock::new(None)),
            refresh_lock: Arc::new(Mutex::new(None)),
            http: Some(http),
        })
    }

    /// Build a verifier and eagerly fetch the provider's discovery document and JWKS,
    /// failing closed at boot if the provider is unreachable or misconfigured.
    ///
    /// [`OidcVerifier::verify`] fetches again only for a `kid` it does not hold. A key the
    /// provider withdraws therefore stays trusted until the keys are next fetched, so call
    /// [`OidcVerifier::spawn_refresh`] on the verifier this returns.
    ///
    /// # Errors
    ///
    /// Returns [`OidcError::Config`] or [`OidcError::Discovery`], the latter also for a key
    /// set with no usable key.
    pub async fn discover(settings: OidcSettings) -> Result<Self, OidcError> {
        let verifier = Self::new(settings)?;
        let Some(http) = verifier.http.as_ref() else {
            return Ok(verifier);
        };
        let (keys, max_age) = fetch_keys(http, &verifier.settings.issuer).await?;
        store_keys(&verifier.keys, keys, max_age)?;
        *verifier.refresh_lock.lock().await = Some(Instant::now());
        Ok(verifier)
    }

    /// Build a verifier backed by a fixed [`JwkSet`] that makes no network calls
    /// (for offline unit tests).
    ///
    /// # Errors
    ///
    /// Fails if `settings` are invalid.
    pub fn with_keys(settings: OidcSettings, keys: JwkSet) -> Result<Self, OidcError> {
        validate_url(&settings.issuer)?;
        if settings.audiences.is_empty() {
            return Err(OidcError::Config(
                "at least one OIDC audience is required".to_string(),
            ));
        }
        let prepared = Arc::new(PreparedJwks::from_jwk_set(keys, None));
        Ok(Self {
            settings,
            keys: Arc::new(RwLock::new(Some(prepared))),
            refresh_lock: Arc::new(Mutex::new(Some(Instant::now()))),
            http: None,
        })
    }

    /// Configured issuer URL.
    #[must_use]
    pub fn issuer(&self) -> &str {
        &self.settings.issuer
    }

    /// Last observed `Cache-Control: max-age` duration from the provider's JWKS response,
    /// if the response included a positive `max-age` without `no-store` or `no-cache`.
    #[must_use]
    pub fn jwks_max_age(&self) -> Option<Duration> {
        self.cached_keys().and_then(|keys| keys.max_age)
    }

    fn next_refresh_delay(&self, default_interval: Duration) -> Duration {
        match self.jwks_max_age() {
            Some(max_age) => {
                let floor = self.settings.jwks_refresh_cooldown.min(default_interval);
                let ceiling = MAX_CACHE_CONTROL_REFRESH.max(default_interval);
                max_age.clamp(floor, ceiling)
            }
            None => default_interval,
        }
    }

    /// Spawn a background task that proactively refreshes the provider's JWKS before
    /// rotated keys hit the request path, stopping cleanly when `shutdown` signals `true`
    /// or its sender drops.
    ///
    /// When the provider's JWKS response includes a positive `Cache-Control: max-age`,
    /// the task sleeps for that duration clamped between
    /// `min(jwks_refresh_cooldown, default_interval)` and
    /// `max(MAX_CACHE_CONTROL_REFRESH, default_interval)`; otherwise it sleeps for
    /// `default_interval`. A failed refresh is logged and keeps the last known good keys.
    ///
    /// Returns `None` when the verifier has no HTTP client (built with
    /// [`OidcVerifier::with_keys`]) or when `default_interval` is zero.
    #[must_use]
    pub fn spawn_refresh(
        self: &Arc<Self>,
        default_interval: Duration,
        mut shutdown: tokio::sync::watch::Receiver<bool>,
    ) -> Option<tokio::task::JoinHandle<()>> {
        if self.http.is_none() || default_interval.is_zero() {
            return None;
        }
        let verifier = Arc::clone(self);
        Some(tokio::spawn(async move {
            loop {
                if *shutdown.borrow() {
                    break;
                }
                let delay = verifier.next_refresh_delay(default_interval);
                tokio::select! {
                    changed = shutdown.changed() => {
                        if changed.is_err() || *shutdown.borrow() {
                            break;
                        }
                    }
                    () = tokio::time::sleep(delay) => {
                        if *shutdown.borrow() {
                            break;
                        }
                        if let Err(error) = verifier.ready().await {
                            tracing::error!(
                                issuer = %verifier.settings.issuer,
                                %error,
                                "oidc_jwks_background_refresh_failed"
                            );
                        }
                    }
                }
            }
        }))
    }

    fn cached_keys(&self) -> Option<Arc<PreparedJwks>> {
        self.keys.read().ok().and_then(|guard| guard.clone())
    }

    /// Check that the provider's discovery document and JWKS are reachable and valid.
    ///
    /// # Errors
    ///
    /// Returns [`OidcError::Discovery`] when discovery or JWKS fetch fails, or the key set
    /// holds no usable key. The keys already held stay in use.
    pub async fn ready(&self) -> Result<(), OidcError> {
        let Some(http) = self.http.as_ref() else {
            return Ok(());
        };
        let mut fetched = self.refresh_lock.lock().await;
        let (keys, max_age) = fetch_keys(http, &self.settings.issuer).await?;
        store_keys(&self.keys, keys, max_age)?;
        *fetched = Some(Instant::now());
        Ok(())
    }

    /// Fetch the keys again, unless the cache holds one for `kid` in a set other than
    /// `stale`, the set that has just refused the token.
    async fn refresh_if_needed(&self, kid: Option<&str>, stale: Option<&Arc<PreparedJwks>>) {
        let Some(http) = self.http.as_ref() else {
            return;
        };
        let held = || {
            self.cached_keys().is_some_and(|keys| {
                keys.lookup(kid).is_some() && !stale.is_some_and(|stale| Arc::ptr_eq(stale, &keys))
            })
        };
        if held() {
            return;
        }
        let mut last_fetched = Arc::clone(&self.refresh_lock).lock_owned().await;
        // Re-check after acquiring refresh_lock so concurrent callers coalesce onto one fetch.
        if held() {
            return;
        }
        if last_fetched.is_some_and(|when| when.elapsed() < self.settings.jwks_refresh_cooldown) {
            return;
        }
        *last_fetched = Some(Instant::now());
        // In a task of its own: the cooldown is spent by now, so a request that is
        // dropped must not take the fetch with it. The task holds the lock, so other
        // callers still wait for this one fetch.
        let http = http.clone();
        let issuer = self.settings.issuer.clone();
        let slot = Arc::clone(&self.keys);
        let fetch = async move {
            let _held = last_fetched;
            let fetched = fetch_keys(&http, &issuer).await;
            if let Err(error) = fetched.and_then(|(keys, max_age)| store_keys(&slot, keys, max_age))
            {
                tracing::error!(%issuer, %error, "oidc_jwks_refresh_failed");
            }
        };
        if let Err(error) = tokio::spawn(fetch.in_current_span()).await {
            tracing::error!(
                issuer = %self.settings.issuer,
                %error,
                "oidc_jwks_refresh_failed"
            );
        }
    }

    /// Cryptographically verify a JWT bearer token and map its claims into
    /// [`authentication_verifier::Claims`].
    ///
    /// A token that says it is not an access token is refused: a `typ` claim of `ID`,
    /// `Refresh`, `Offline`, or `Logout`, a `token_use` of `id`, a `c_hash`, a back-channel
    /// logout event, or a `typ` header of `logout+jwt` or `secevent+jwt`. Many providers
    /// mark an ID token in none of these ways, so only the audience keeps those out: see
    /// [`OidcSettings::audiences`].
    ///
    /// The keys are fetched again, at most once in each `jwks_refresh_cooldown`, for a
    /// `kid` the cache does not hold, or for a token with no `kid` that the one cached key
    /// refuses.
    ///
    /// # Errors
    ///
    /// Returns [`OidcError::Token`] for any malformed, unsupported-algorithm,
    /// unsigned, wrong-key, wrong-issuer/audience, expired/not-yet-valid, or
    /// unverified-email token, and for one that says it is not an access token.
    pub async fn verify(&self, token: &str) -> Result<Claims, OidcError> {
        let header = jsonwebtoken::decode_header(token)
            .map_err(|error| OidcError::Token(format!("malformed token: {error}")))?;
        if !ALGORITHMS.contains(&header.alg) {
            return Err(OidcError::Token(format!(
                "algorithm {:?} is not accepted",
                header.alg
            )));
        }
        let requested_kid = header.kid.as_deref();
        if self
            .cached_keys()
            .is_none_or(|keys| keys.lookup(requested_kid).is_none())
        {
            self.refresh_if_needed(requested_kid, None).await;
        }
        let keys = self
            .cached_keys()
            .ok_or_else(|| OidcError::Token("provider keys are not available".to_string()))?;
        let mut outcome = self.signed_claims(&keys, header.alg, requested_kid, token);
        // With no `kid`, the one key held is tried whether or not it is the right one, so
        // its refusal is the only sign that the provider has changed it.
        if requested_kid.is_none() && outcome.as_ref().is_err_and(|refused| refused.wrong_key) {
            self.refresh_if_needed(None, Some(&keys)).await;
            if let Some(fresh) = self
                .cached_keys()
                .filter(|fresh| !Arc::ptr_eq(fresh, &keys))
            {
                outcome = self.signed_claims(&fresh, header.alg, None, token);
            }
        }
        let claims = outcome.map_err(|refused| refused.error)?;
        time_claims_are_numbers(&claims)?;
        may_be_an_access_token(header.typ.as_deref(), &claims)?;
        claims_from(&claims, &self.settings)
    }

    /// The claims of `token`, checked against the key that `keys` holds for `kid`.
    fn signed_claims(
        &self,
        keys: &PreparedJwks,
        algorithm: Algorithm,
        kid: Option<&str>,
        token: &str,
    ) -> Result<Value, Refused> {
        let wrong_key = |message: &str| Refused {
            error: OidcError::Token(message.to_string()),
            wrong_key: true,
        };
        let key = match keys.lookup(kid) {
            Some(PreparedEntry::Valid(key)) => key,
            Some(PreparedEntry::Symmetric) => {
                return Err(wrong_key("symmetric keys are not accepted"));
            }
            Some(PreparedEntry::Unusable(message)) => return Err(wrong_key(message)),
            None => return Err(wrong_key("no key matches the token")),
        };

        let mut validation = Validation::new(algorithm);
        validation.set_issuer(&[&self.settings.issuer]);
        validation.set_audience(&self.settings.audiences);
        validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        validation.validate_nbf = true;
        validation.leeway = LEEWAY_SECONDS;

        jsonwebtoken::decode::<Value>(token, key, &validation)
            .map(|data| data.claims)
            .map_err(|error| Refused {
                wrong_key: matches!(
                    error.kind(),
                    ErrorKind::InvalidSignature | ErrorKind::InvalidAlgorithm
                ),
                error: OidcError::Token(format!("signature or claims rejected: {error}")),
            })
    }
}

/// Why a token was refused, and whether another key might accept it.
struct Refused {
    error: OidcError,
    wrong_key: bool,
}

impl TokenVerifier for OidcVerifier {
    fn matches(&self, token: &str) -> bool {
        unverified_jwt_issuer(token).as_deref() == Some(self.settings.issuer.as_str())
    }

    fn verify<'a>(&'a self, token: &'a str) -> VerifyFuture<'a> {
        Box::pin(async move {
            OidcVerifier::verify(self, token)
                .await
                .map_err(|error| error.to_string())
        })
    }
}

/// Defense-in-depth check that present `exp`, `nbf`, and `iat` claims are JSON numbers.
fn time_claims_are_numbers(claims: &Value) -> Result<(), OidcError> {
    for name in ["exp", "nbf", "iat"] {
        if let Some(value) = claims.get(name)
            && !value.is_number()
        {
            return Err(OidcError::Token(format!("claim '{name}' is not a number")));
        }
    }
    Ok(())
}

/// Refuse a token that says it is of another kind. The same keys sign an ID token and a
/// logout token for the same issuer, and their audience may be an accepted one.
///
/// An `at_hash` is no such sign: released versions of Dex put one in their access tokens.
fn may_be_an_access_token(header_type: Option<&str>, claims: &Value) -> Result<(), OidcError> {
    let claim = |name: &str| claims.get(name).and_then(Value::as_str);
    // A media type, so its case is free and "application/" may be left out (RFC 7515).
    let by_header = header_type.is_some_and(|written| {
        let lower = written.to_ascii_lowercase();
        let short = lower.strip_prefix("application/").unwrap_or(&lower);
        matches!(short, "logout+jwt" | "secevent+jwt")
    });
    let by_type = claim("typ").is_some_and(|kind| {
        OTHER_TOKEN_TYPES
            .iter()
            .any(|other| kind.eq_ignore_ascii_case(other))
    });
    let by_use = claim("token_use").is_some_and(|usage| usage.eq_ignore_ascii_case("id"));
    let by_code_hash = claims.get("c_hash").is_some();
    let by_event = claims
        .get("events")
        .is_some_and(|events| events.get(LOGOUT_EVENT).is_some());
    if by_header || by_type || by_use || by_code_hash || by_event {
        return Err(OidcError::Token("not an access token".to_string()));
    }
    Ok(())
}

/// Read roles from a dotted claim path (array of strings or whitespace-separated string).
fn extract_roles(claims: &Value, path: &str) -> Vec<String> {
    let mut cursor = claims;
    for segment in path.split('.') {
        let Some(next) = cursor.get(segment) else {
            return Vec::new();
        };
        cursor = next;
    }
    match cursor {
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect(),
        Value::String(text) => text.split_whitespace().map(str::to_string).collect(),
        _ => Vec::new(),
    }
}

fn claims_from(claims: &Value, settings: &OidcSettings) -> Result<Claims, OidcError> {
    let text = |key: &str| {
        claims
            .get(key)
            .and_then(Value::as_str)
            .map_or("", str::trim)
            .to_string()
    };

    let sub = text("sub");
    if sub.is_empty() {
        return Err(OidcError::Token("subject is empty".to_string()));
    }

    if settings.require_verified_email
        && claims.get("email_verified").and_then(Value::as_bool) != Some(true)
    {
        return Err(OidcError::Token("email is not verified".to_string()));
    }

    let email = text("email");
    let mut attrs: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for role in extract_roles(claims, &settings.roles_claim) {
        if let Some(mapped) = settings.role_map.get(&role) {
            for (attr, values) in mapped {
                attrs
                    .entry(attr.clone())
                    .or_default()
                    .extend(values.iter().cloned());
            }
        }
    }

    let carried: Vec<String> = match claims.get("aud") {
        Some(Value::String(aud)) => vec![aud.clone()],
        Some(Value::Array(list)) => list
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    };
    let aud = settings
        .audiences
        .iter()
        .find(|aud| carried.contains(aud))
        .or_else(|| settings.audiences.first())
        .cloned()
        .unwrap_or_else(String::new);

    let number = |key: &str| claims.get(key).and_then(Value::as_i64);
    let name = [text("name"), text("preferred_username")]
        .into_iter()
        .find(|value| !value.is_empty())
        .unwrap_or_else(String::new);
    let sid = [text("sid"), text("jti")]
        .into_iter()
        .find(|value| !value.is_empty())
        .unwrap_or_else(String::new);

    Ok(Claims {
        sub,
        email,
        name,
        iss: text("iss"),
        aud,
        exp: number("exp").unwrap_or(0_i64),
        iat: number("iat").unwrap_or(0_i64),
        nbf: number("nbf"),
        sid,
        scope: Vec::new(),
        roles: Vec::new(),
        attrs: attrs
            .into_iter()
            .map(|(k, v)| (k, v.into_iter().collect()))
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use axum::{Json, Router, http::StatusCode, routing::get};
    use jsonwebtoken::{EncodingKey, Header};
    use serde_json::json;
    use tokio::net::TcpListener;

    use super::*;

    /// Throwaway P-256 PKCS#8 DER key for unit tests only.
    const TEST_EC_PKCS8_DER: &[u8] = &[
        0x30, 0x81, 0x87, 0x02, 0x01, 0x00, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d,
        0x02, 0x01, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x04, 0x6d, 0x30,
        0x6b, 0x02, 0x01, 0x01, 0x04, 0x20, 0x9b, 0xab, 0xa9, 0x80, 0xaa, 0x6b, 0x11, 0xda, 0x2c,
        0xa4, 0xcc, 0x79, 0x15, 0x43, 0x2d, 0x17, 0x6b, 0xf1, 0x76, 0x5b, 0x15, 0xdd, 0xc1, 0x46,
        0x7e, 0x79, 0xfe, 0x7c, 0xdb, 0xc2, 0xa0, 0xfd, 0xa1, 0x44, 0x03, 0x42, 0x00, 0x04, 0x62,
        0x7c, 0x1e, 0x0b, 0x2a, 0x00, 0x3c, 0xec, 0xe8, 0x88, 0x5f, 0x19, 0x94, 0x6d, 0x98, 0x49,
        0xcf, 0xb6, 0x2e, 0x09, 0xc0, 0xa6, 0x19, 0xcf, 0xe0, 0xb4, 0x88, 0x53, 0xca, 0x5f, 0x82,
        0x64, 0x94, 0x4d, 0xbc, 0x80, 0x3a, 0x2c, 0xb6, 0xf7, 0x3d, 0xf2, 0x87, 0x15, 0xb5, 0xc3,
        0xb6, 0xbd, 0xdf, 0xa1, 0x53, 0xaa, 0x5a, 0xc6, 0xee, 0x9d, 0xc8, 0x1c, 0x31, 0x79, 0xbe,
        0xfe, 0xf7, 0x7b,
    ];
    /// The public half of another P-256 key, whose private half no test holds.
    const OTHER_X: &str = "MKBCTNIcKUSDii11ySs3526iDZ8AiTo7Tu6KPAqv7D4";
    const OTHER_Y: &str = "4Etl6SRW2YiLUrN5vfvVHuhp7x8PxltmWWlbbM4IFyM";
    const ISS: &str = "https://id.example.org/federation";
    const FAR_FUTURE: i64 = 4_102_444_800;

    fn jwks_value() -> Value {
        json!({ "keys": [{
            "kty": "EC", "crv": "P-256", "kid": "k1", "use": "sig", "alg": "ES256",
            "x": "YnweCyoAPOzoiF8ZlG2YSc-2LgnAphnP4LSIU8pfgmQ",
            "y": "lE28gDostvc98ocVtcO2vd-hU6paxu6dyBwxeb7-93s",
        }]})
    }

    fn jwks() -> JwkSet {
        serde_json::from_value(jwks_value()).unwrap()
    }

    fn settings() -> OidcSettings {
        OidcSettings::from_lookup("APP", |key| match key {
            "APP_OIDC_ISSUER" => Some(ISS.to_string()),
            "APP_OIDC_AUDIENCES" => Some("svc-a, svc-b".to_string()),
            "APP_OIDC_ROLES_CLAIM" => Some("realm_access.roles".to_string()),
            "APP_OIDC_ROLE_MAP" => Some(
                r#"{"editor":{"access":["write"],"tenant":["acme"]},"admin":{"access":["admin"]}}"#
                    .to_string(),
            ),
            _ => None,
        })
        .unwrap()
        .unwrap()
    }

    fn mint(claims: &Value, kid: Option<&str>) -> String {
        let mut header = Header::new(Algorithm::ES256);
        header.kid = kid.map(str::to_string);
        let key = EncodingKey::from_ec_der(TEST_EC_PKCS8_DER);
        jsonwebtoken::encode(&header, claims, &key).unwrap()
    }

    fn mint_typed(claims: &Value, typ: Option<&str>) -> String {
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some("k1".to_string());
        header.typ = typ.map(str::to_string);
        let key = EncodingKey::from_ec_der(TEST_EC_PKCS8_DER);
        jsonwebtoken::encode(&header, claims, &key).unwrap()
    }

    /// An access token with no sign of any other kind, and `name` set to `value`.
    fn with_claim(name: &str, value: Value) -> Value {
        let mut claims = json!({
            "sub": "u1", "iss": ISS, "aud": "svc-a", "email_verified": true, "exp": FAR_FUTURE,
        });
        claims[name] = value;
        claims
    }

    #[tokio::test]
    async fn a_token_that_says_it_is_another_kind_is_refused() {
        let verifier = OidcVerifier::with_keys(settings(), jwks()).unwrap();
        let logout = "http://schemas.openid.net/event/backchannel-logout";

        // Each mark refuses a token on its own: signature, issuer, audience, and times are good.
        for (name, value) in [
            ("typ", json!("ID")),
            ("typ", json!("id")),
            ("typ", json!("Refresh")),
            ("typ", json!("Offline")),
            ("typ", json!("Logout")),
            ("token_use", json!("id")),
            ("c_hash", json!("LDktKdoQak3Pk0cnXxCltA")),
            ("events", json!({ logout: {} })),
        ] {
            let token = mint_typed(&with_claim(name, value.clone()), Some("JWT"));
            let refused = verifier.verify(&token).await.unwrap_err().to_string();
            assert!(
                refused.contains("not an access token"),
                "{name} {value}: {refused}"
            );
        }
        for typ in [
            "logout+jwt",
            "LOGOUT+JWT",
            "application/logout+jwt",
            "secevent+jwt",
        ] {
            let token = mint_typed(&with_claim("jti", json!("t1")), Some(typ));
            let refused = verifier.verify(&token).await.unwrap_err().to_string();
            assert!(refused.contains("not an access token"), "{typ}: {refused}");
        }

        // What an access token may carry. Released Dex puts at_hash in its access tokens,
        // and older Keycloak puts nonce in its own.
        for (name, value) in [
            ("typ", json!("Bearer")),
            ("typ", json!("at+jwt")),
            ("token_use", json!("access")),
            ("at_hash", json!("LDktKdoQak3Pk0cnXxCltA")),
            ("nonce", json!("n-0S6_WzA2Mj")),
            ("events", json!({ "https://example.org/events/other": {} })),
        ] {
            let token = mint_typed(&with_claim(name, value.clone()), Some("JWT"));
            assert!(verifier.verify(&token).await.is_ok(), "{name} {value}");
        }
        for typ in [None, Some("JWT"), Some("at+jwt")] {
            let token = mint_typed(&with_claim("jti", json!("t1")), typ);
            assert!(verifier.verify(&token).await.is_ok(), "{typ:?}");
        }
    }

    #[test]
    fn from_lookup_fails_closed_on_partial_or_invalid_settings_and_accepts_role_map_file() {
        assert!(
            OidcSettings::from_lookup("APP", |_| None)
                .unwrap()
                .is_none()
        );

        // Partial config without ISSUER fails closed for every companion variable.
        for partial_key in [
            "APP_OIDC_AUDIENCES",
            "APP_OIDC_ROLES_CLAIM",
            "APP_OIDC_ROLE_MAP",
            "APP_OIDC_REQUIRE_VERIFIED_EMAIL",
        ] {
            assert!(
                OidcSettings::from_lookup("APP", |k| {
                    (k == partial_key).then(|| r#"{"a":{"b":["c"]}}"#.to_string())
                })
                .is_err(),
                "{partial_key}"
            );
        }
        // Issuer without audiences fails closed.
        assert!(
            OidcSettings::from_lookup("APP", |k| {
                (k == "APP_OIDC_ISSUER").then(|| ISS.to_string())
            })
            .is_err()
        );
        // Non-HTTPS non-loopback issuer and embedded credentials fail closed.
        for bad_url in [
            "http://id.example.org/realm",
            "http://localhost.evil.com/realm",
            "https://user:s3cr3t_pw@id.example.org/realm",
            "https://user-only@id.example.org/realm",
            "https://:s3cr3t_pw@id.example.org/realm",
            "https://id.example.org/realm?foo=bar",
            "https://id.example.org/realm#frag",
            "ftp://id.example.org/realm",
        ] {
            let err = OidcSettings::new(bad_url, vec!["svc".to_string()]).unwrap_err();
            assert!(!err.to_string().contains("s3cr3t_pw"), "{err}");
        }
        // Loopback HTTP is allowed for local development/tests.
        assert!(OidcSettings::new("http://127.0.0.1:8080/realm", vec!["svc".to_string()]).is_ok());
        assert!(OidcSettings::new("http://localhost:8080/realm", vec!["svc".to_string()]).is_ok());
        assert!(OidcSettings::new("http://[::1]:8080/realm", vec!["svc".to_string()]).is_ok());

        // Invalid boolean fails closed.
        assert!(
            OidcSettings::from_lookup("APP", |k| match k {
                "APP_OIDC_ISSUER" => Some(ISS.to_string()),
                "APP_OIDC_AUDIENCES" => Some("svc".to_string()),
                "APP_OIDC_REQUIRE_VERIFIED_EMAIL" => Some("maybe".to_string()),
                _ => None,
            })
            .is_err()
        );

        // Role map loaded via _FILE.
        let dir = std::env::temp_dir().join(format!("axa-oidc-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let map_file = dir.join("role_map.json");
        std::fs::write(&map_file, r#"{"ops":{"access":["admin"]}}"#).unwrap();
        let path = map_file.to_str().unwrap().to_string();
        let loaded = OidcSettings::from_lookup("APP", |k| match k {
            "APP_OIDC_ISSUER" => Some(ISS.to_string()),
            "APP_OIDC_AUDIENCES" => Some("svc".to_string()),
            "APP_OIDC_ROLE_MAP_FILE" => Some(path.clone()),
            _ => None,
        })
        .unwrap()
        .unwrap();
        assert!(loaded.role_map.contains_key("ops"));
        let debug = format!("{loaded:?}");
        assert!(debug.contains("OidcSettings"), "{debug}");
        assert!(debug.contains("role_map_entries: 1"), "{debug}");
        assert!(!debug.contains("ops"), "{debug}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unverified_jwt_issuer_ignores_paseto_and_malformed_tokens() {
        let tok = mint(
            &json!({"iss": ISS, "sub": "u1", "aud": "svc-a", "exp": FAR_FUTURE}),
            Some("k1"),
        );
        let parts: Vec<&str> = tok.split('.').collect();
        assert_eq!(parts.len(), 3);
        let (hdr, payload, sig) = (parts[0], parts[1], parts[2]);

        assert_eq!(unverified_jwt_issuer(&tok).as_deref(), Some(ISS));
        assert_eq!(unverified_jwt_issuer("v4.public.abc"), None);
        assert_eq!(unverified_jwt_issuer("not-a-jwt"), None);
        assert_eq!(unverified_jwt_issuer(&format!(".{payload}.{sig}")), None);
        assert_eq!(unverified_jwt_issuer(&format!("{hdr}..{sig}")), None);
        assert_eq!(unverified_jwt_issuer(&format!("{hdr}.{payload}.")), None);
        assert_eq!(
            unverified_jwt_issuer(&format!("{hdr}.{payload}.{sig}.extra")),
            None
        );
    }

    #[tokio::test]
    async fn verifier_maps_roles_and_rejects_bad_algorithms_keys_and_claims() {
        let verifier = OidcVerifier::with_keys(settings(), jwks()).unwrap();
        let good = mint(
            &json!({
                "iss": ISS,
                "sub": "user-1",
                "aud": "svc-a",
                "exp": FAR_FUTURE,
                "iat": 1_700_000_000_i64,
                "email": "alice@example.com",
                "email_verified": true,
                "preferred_username": "alice",
                "realm_access": { "roles": ["editor", "unmapped"] },
            }),
            Some("k1"),
        );
        let claims = verifier.verify(&good).await.unwrap();
        assert_eq!(claims.sub, "user-1");
        assert_eq!(claims.aud, "svc-a");
        assert_eq!(claims.email, "alice@example.com");
        assert_eq!(claims.name, "alice");
        assert_eq!(claims.attrs.get("access"), Some(&vec!["write".to_string()]));
        assert_eq!(claims.attrs.get("tenant"), Some(&vec!["acme".to_string()]));
        assert!(TokenVerifier::matches(&verifier, &good));
        assert!(!TokenVerifier::matches(&verifier, "v4.public.abc"));
        let other_iss = mint(
            &json!({"iss": "https://other.example.org", "sub": "u1", "aud": "svc-a", "exp": FAR_FUTURE}),
            Some("k1"),
        );
        assert!(!TokenVerifier::matches(&verifier, &other_iss));

        // Second configured audience as a plain string is preserved (not defaulted to first).
        let second_aud = mint(
            &json!({
                "iss": ISS,
                "sub": "user-2",
                "aud": "svc-b",
                "exp": FAR_FUTURE,
                "email_verified": true,
            }),
            Some("k1"),
        );
        assert_eq!(verifier.verify(&second_aud).await.unwrap().aud, "svc-b");

        // Unverified email refused when require_verified_email is true.
        let unverified = mint(
            &json!({
                "iss": ISS,
                "sub": "user-1",
                "aud": "svc-a",
                "exp": FAR_FUTURE,
                "email": "alice@example.com",
                "email_verified": false,
            }),
            Some("k1"),
        );
        assert!(verifier.verify(&unverified).await.is_err());

        // Symmetric HS256 token refused unconditionally.
        let hs = jsonwebtoken::encode(
            &Header::new(Algorithm::HS256),
            &json!({"iss": ISS, "sub": "u1", "aud": "svc-a", "exp": FAR_FUTURE}),
            &EncodingKey::from_secret(b"secret").unwrap(),
        )
        .unwrap();
        assert!(verifier.verify(&hs).await.is_err());

        // Wrong audience refused.
        let wrong_aud = mint(
            &json!({
                "iss": ISS,
                "sub": "u1",
                "aud": "other-svc",
                "exp": FAR_FUTURE,
                "email_verified": true,
            }),
            Some("k1"),
        );
        assert!(verifier.verify(&wrong_aud).await.is_err());

        // Non-numeric time claim helper check.
        assert!(time_claims_are_numbers(&json!({"exp": "9999999999"})).is_err());
        assert!(
            time_claims_are_numbers(&json!({"exp": 1_i64, "nbf": 0_i64, "iat": 0_i64})).is_ok()
        );
    }

    #[tokio::test]
    async fn each_of_signature_issuer_expiry_and_not_before_refuses_a_token_alone() {
        let verifier = OidcVerifier::with_keys(settings(), jwks()).unwrap();
        let good = json!({
            "iss": ISS,
            "sub": "u1",
            "aud": "svc-a",
            "exp": FAR_FUTURE,
            "email_verified": true,
        });
        let token = mint(&good, Some("k1"));
        verifier.verify(&token).await.unwrap();

        // The same token, where the set holds another key under `k1`.
        let mut other = jwks_value();
        other["keys"][0]["x"] = json!(OTHER_X);
        other["keys"][0]["y"] = json!(OTHER_Y);
        let other = serde_json::from_value(other).unwrap();
        let other = OidcVerifier::with_keys(settings(), other).unwrap();
        let refused = other.verify(&token).await.unwrap_err().to_string();
        assert!(refused.contains("InvalidSignature"), "{refused}");

        // One claim wrong at a time, so that no other check can refuse in its place.
        for (claim, value, reason) in [
            ("iss", json!("https://other.example.org"), "InvalidIssuer"),
            ("exp", json!(1_i64), "ExpiredSignature"),
            ("nbf", json!(FAR_FUTURE), "ImmatureSignature"),
        ] {
            let mut claims = good.clone();
            claims[claim] = value;
            let token = mint(&claims, Some("k1"));
            let refused = verifier.verify(&token).await.unwrap_err().to_string();
            assert!(refused.contains(reason), "{claim}: {refused}");
        }
    }

    /// A provider on loopback whose key set is whatever `published` holds.
    async fn published_provider(
        published: Arc<std::sync::Mutex<Value>>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let issuer = format!("http://{}", listener.local_addr().unwrap());
        let discovery = json!({ "issuer": issuer, "jwks_uri": format!("{issuer}/jwks") });
        let app = Router::new()
            .route(
                "/.well-known/openid-configuration",
                get(move || std::future::ready(Json(discovery))),
            )
            .route(
                "/jwks",
                get(move || std::future::ready(Json(published.lock().unwrap().clone()))),
            );
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (issuer, server)
    }

    #[tokio::test]
    async fn a_key_set_with_no_usable_key_leaves_the_last_good_keys() {
        let published = Arc::new(std::sync::Mutex::new(jwks_value()));
        let (issuer, server) = published_provider(Arc::clone(&published)).await;
        let cfg = OidcSettings::new(&issuer, vec!["svc".to_string()]).unwrap();
        let verifier = OidcVerifier::discover(cfg.clone()).await.unwrap();
        let claims = json!({"iss": issuer, "sub": "u1", "aud": "svc", "email_verified": true, "exp": FAR_FUTURE});
        let good = mint(&claims, Some("k1"));

        for useless in [
            json!({ "keys": [] }),
            json!({ "keys": [{ "kty": "oct", "kid": "k1", "k": "c2VjcmV0" }] }),
        ] {
            *published.lock().unwrap() = useless.clone();
            assert!(verifier.ready().await.is_err(), "{useless}");
            verifier.verify(&good).await.expect("kept after ready");

            // The refetch a request starts keeps them too.
            *verifier.refresh_lock.lock().await = None;
            assert!(verifier.verify(&mint(&claims, Some("k2"))).await.is_err());
            verifier.verify(&good).await.expect("kept after a refetch");

            assert!(
                OidcVerifier::discover(cfg.clone()).await.is_err(),
                "{useless}"
            );
        }
        server.abort();
    }

    #[tokio::test]
    async fn a_token_with_no_kid_is_retried_once_the_keys_have_changed() {
        let mut before = jwks_value();
        before["keys"][0]["x"] = json!(OTHER_X);
        before["keys"][0]["y"] = json!(OTHER_Y);
        before["keys"][0].as_object_mut().unwrap().remove("kid");
        let published = Arc::new(std::sync::Mutex::new(before));
        let (issuer, server) = published_provider(Arc::clone(&published)).await;
        let cfg = OidcSettings::new(&issuer, vec!["svc".to_string()]).unwrap();
        let verifier = OidcVerifier::discover(cfg).await.unwrap();
        let token = mint(
            &json!({"iss": issuer, "sub": "u1", "aud": "svc", "email_verified": true, "exp": FAR_FUTURE}),
            None,
        );

        // The provider rotates to another key, still with no `kid`.
        let mut after = jwks_value();
        after["keys"][0].as_object_mut().unwrap().remove("kid");
        *published.lock().unwrap() = after;

        // Within the cooldown nothing is fetched.
        assert!(verifier.verify(&token).await.is_err());
        // Once it has passed, the callers that arrive together share one fetch.
        *verifier.refresh_lock.lock().await = None;
        let (first, second) = tokio::join!(verifier.verify(&token), verifier.verify(&token));
        assert_eq!(first.unwrap().sub, "u1");
        assert_eq!(second.unwrap().sub, "u1");
        server.abort();
    }

    #[tokio::test]
    async fn discover_and_cooldown_jwks_refresh_work_over_loopback_http() {
        let jwks_hits = Arc::new(AtomicUsize::new(0));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let issuer = format!("http://{addr}/realm");
        let jwks_uri = format!("http://{addr}/jwks");

        let hits = Arc::clone(&jwks_hits);
        let issuer_for_route = issuer.clone();
        let jwks_for_route = jwks_uri.clone();
        let app = Router::new()
            .route(
                "/realm/.well-known/openid-configuration",
                get(move || {
                    let issuer = issuer_for_route.clone();
                    let jwks_uri = jwks_for_route.clone();
                    async move { Json(json!({ "issuer": issuer, "jwks_uri": jwks_uri })) }
                }),
            )
            .route(
                "/jwks",
                get(move || {
                    let hits = Arc::clone(&hits);
                    async move {
                        let n = hits.fetch_add(1, Ordering::SeqCst);
                        let mut doc = jwks_value();
                        if n >= 1 {
                            let mut k2 = doc["keys"][0].clone();
                            k2["kid"] = json!("k2");
                            doc["keys"].as_array_mut().unwrap().push(k2);
                        }
                        Json(doc)
                    }
                }),
            )
            .route(
                "/redirect/.well-known/openid-configuration",
                get(|| async { (StatusCode::FOUND, [("location", "/jwks")]) }),
            );
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let mut cfg = OidcSettings::new(issuer.clone(), vec!["svc".to_string()]).unwrap();
        cfg.jwks_refresh_cooldown = Duration::from_secs(60);
        let verifier = OidcVerifier::discover(cfg).await.unwrap();
        assert_eq!(jwks_hits.load(Ordering::SeqCst), 1);

        let good = mint(
            &json!({
                "iss": issuer,
                "sub": "u-live",
                "aud": "svc",
                "exp": FAR_FUTURE,
                "email_verified": true,
            }),
            Some("k1"),
        );
        let claims = verifier.verify(&good).await.unwrap();
        assert_eq!(claims.sub, "u-live");

        // Unknown kid within cooldown does not hammer JWKS endpoint.
        let rotated_k2 = mint(
            &json!({
                "iss": issuer,
                "sub": "u-rotated",
                "aud": "svc",
                "exp": FAR_FUTURE,
                "email_verified": true,
            }),
            Some("k2"),
        );
        assert!(verifier.verify(&rotated_k2).await.is_err());
        assert_eq!(jwks_hits.load(Ordering::SeqCst), 1);

        // Once cooldown has elapsed, unknown kid triggers a single refetch and verifies k2.
        let mut quick_cfg = OidcSettings::new(issuer.clone(), vec!["svc".to_string()]).unwrap();
        quick_cfg.jwks_refresh_cooldown = Duration::from_millis(10);
        let rotating = OidcVerifier::new(quick_cfg).unwrap();
        // Lazy initial fetch on k1 (hit 2, serving k1+k2; or verify lazy fetch on fresh lazy verifier).
        assert_eq!(rotating.verify(&rotated_k2).await.unwrap().sub, "u-rotated");

        // Redirects on discovery are refused.
        let redirect_cfg =
            OidcSettings::new(format!("http://{addr}/redirect"), vec!["svc".to_string()]).unwrap();
        assert!(OidcVerifier::discover(redirect_cfg).await.is_err());

        // Ready, TokenVerifier::verify, and Debug paths.
        assert_eq!(verifier.issuer(), issuer);
        assert!(verifier.ready().await.is_ok());
        assert!(format!("{verifier:?}").contains("OidcVerifier"));
        let via_trait = TokenVerifier::verify(&verifier, &good).await.unwrap();
        assert_eq!(via_trait.sub, "u-live");
        assert!(
            TokenVerifier::verify(&verifier, "bad.jwt.sig")
                .await
                .is_err()
        );

        server.abort();
    }

    #[tokio::test]
    async fn edge_branches_for_roles_urls_env_and_discovery_errors_are_covered() {
        // Space-separated roles, missing claim, non-string claim, single-key without kid.
        let mut cfg = settings();
        cfg.roles_claim = "scope".to_string();
        cfg.require_verified_email = false;
        let verifier = OidcVerifier::with_keys(cfg, jwks()).unwrap();
        assert!(verifier.ready().await.is_ok());
        let space_roles = mint(
            &json!({
                "iss": ISS,
                "sub": "u-space",
                "aud": ["svc-b"],
                "exp": FAR_FUTURE,
                "scope": "editor admin",
                "name": "Bob",
                "jti": "jti-1",
            }),
            None,
        );
        let claims = verifier.verify(&space_roles).await.unwrap();
        assert_eq!(claims.aud, "svc-b");
        assert_eq!(claims.name, "Bob");
        assert_eq!(claims.sid, "jti-1");
        assert_eq!(claims.attrs.get("access").unwrap().len(), 2);

        // Blank subject refused.
        let blank_sub = mint(
            &json!({"iss": ISS, "sub": "   ", "aud": "svc-a", "exp": FAR_FUTURE}),
            Some("k1"),
        );
        assert!(verifier.verify(&blank_sub).await.is_err());

        // Unset from_env returns Ok(None).
        assert!(
            OidcSettings::from_env("AXA_UNSET_OIDC_TEST_PREFIX")
                .unwrap()
                .is_none()
        );
        assert!(OidcSettings::new(ISS, vec![]).is_err());

        // validate_jwks_url rejects non-https non-loopback and credentials.
        assert!(validate_jwks_url("https://id.example.org/jwks?k=1").is_ok());
        assert!(validate_jwks_url("http://id.example.org/jwks").is_err());
        assert!(validate_jwks_url("https://u:pw@id.example.org/jwks").is_err());
        assert!(validate_jwks_url("https://user-only@id.example.org/jwks").is_err());
        assert!(validate_jwks_url("https://:pw-only@id.example.org/jwks").is_err());
        assert!(validate_jwks_url("not-a-url").is_err());

        // extract_roles handles missing paths and non-string/array values.
        assert_eq!(extract_roles(&json!({}), "a.b"), Vec::<String>::new());
        assert_eq!(
            extract_roles(&json!({"roles": 42_i64}), "roles"),
            Vec::<String>::new()
        );
    }

    #[tokio::test]
    async fn discovery_errors_and_exact_1_mib_limit_are_enforced() {
        // Discovery error paths: HTTP 500, issuer mismatch, exact 1 MiB body, and 1 MiB + 1 body.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let exact_iss = format!("http://{addr}/exact");
        let base_doc = json!({
            "issuer": exact_iss,
            "jwks_uri": format!("http://{addr}/jwks-exact"),
        })
        .to_string();
        let exact_discovery = format!(
            "{}{}",
            base_doc,
            " ".repeat(MAX_BODY_BYTES - base_doc.len())
        );
        assert_eq!(exact_discovery.len(), MAX_BODY_BYTES);
        let over_by_one = format!("{exact_discovery} ");
        assert_eq!(over_by_one.len(), MAX_BODY_BYTES + 1);

        let app = Router::new()
            .route(
                "/err/.well-known/openid-configuration",
                get(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
            )
            .route(
                "/mismatch/.well-known/openid-configuration",
                get(move || async move {
                    Json(json!({
                        "issuer": "https://other.example.org",
                        "jwks_uri": format!("http://{addr}/jwks"),
                    }))
                }),
            )
            .route(
                "/exact/.well-known/openid-configuration",
                get(move || {
                    let body = exact_discovery.clone();
                    async move { body }
                }),
            )
            .route("/jwks-exact", get(|| async { Json(jwks_value()) }))
            .route(
                "/huge/.well-known/openid-configuration",
                get(move || {
                    let body = over_by_one.clone();
                    async move { body }
                }),
            );
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let exact_cfg = OidcSettings::new(exact_iss, vec!["svc".to_string()]).unwrap();
        assert!(
            OidcVerifier::discover(exact_cfg).await.is_ok(),
            "exact 1 MiB discovery body must succeed"
        );
        for path in ["err", "mismatch", "huge"] {
            let bad = OidcSettings::new(format!("http://{addr}/{path}"), vec!["svc".to_string()])
                .unwrap();
            assert!(OidcVerifier::discover(bad).await.is_err(), "{path}");
        }
        // Lazy verifier fails ready() and verify() cleanly when keys cannot be fetched.
        let lazy = OidcVerifier::new(
            OidcSettings::new(format!("http://{addr}/err"), vec!["svc".to_string()]).unwrap(),
        )
        .unwrap();
        assert!(lazy.ready().await.is_err());
        let tok = mint(
            &json!({"iss": format!("http://{addr}/err"), "sub": "u", "aud": "svc", "exp": FAR_FUTURE}),
            Some("k1"),
        );
        assert!(lazy.verify(&tok).await.is_err());

        server.abort();
    }

    #[tokio::test]
    async fn config_url_jwt_and_claim_edge_cases_fail_closed() {
        // from_lookup error paths: partial without ISSUER, custom ROLES_CLAIM, bad ROLE_MAP, bad bool.
        assert!(
            OidcSettings::from_lookup("APP", |k| {
                (k == "APP_OIDC_AUDIENCES").then(|| "svc".to_string())
            })
            .is_err()
        );
        assert!(
            OidcSettings::from_lookup("APP", |k| match k {
                "APP_OIDC_ISSUER" => Some(ISS.to_string()),
                "APP_OIDC_AUDIENCES" => Some("svc".to_string()),
                "APP_OIDC_ROLE_MAP" => Some("{bad".to_string()),
                _ => None,
            })
            .is_err()
        );
        assert!(
            OidcSettings::from_lookup("APP", |k| match k {
                "APP_OIDC_ISSUER" => Some(ISS.to_string()),
                "APP_OIDC_AUDIENCES" => Some("svc".to_string()),
                "APP_OIDC_REQUIRE_VERIFIED_EMAIL" => Some("maybe".to_string()),
                _ => None,
            })
            .is_err()
        );
        let with_roles = OidcSettings::from_lookup("APP", |k| match k {
            "APP_OIDC_ISSUER" => Some(ISS.to_string()),
            "APP_OIDC_AUDIENCES" => Some("svc".to_string()),
            "APP_OIDC_ROLES_CLAIM" => Some("realm_access.roles".to_string()),
            _ => None,
        })
        .unwrap()
        .unwrap();
        assert_eq!(with_roles.roles_claim, "realm_access.roles");

        // validate_url & validate_jwks_url edge cases.
        assert!(validate_url("http://127.0.0.1:8080/r").is_ok());
        assert!(validate_url("http://[::1]:8080/r").is_ok());
        assert!(validate_url("ftp://id.example.org/r").is_err());
        assert!(validate_url("not-a-url").is_err());
        assert!(validate_url("https://id.example.org/r?q=1").is_err());
        assert!(validate_jwks_url("http://localhost:8080/jwks").is_ok());
        assert!(validate_jwks_url("http://[::1]:8080/jwks").is_ok());
        assert!(validate_jwks_url("ftp://id.example.org/jwks").is_err());

        // unverified_jwt_issuer rejects malformed segments and non-JSON payloads.
        assert!(unverified_jwt_issuer("a..c").is_none());
        assert!(unverified_jwt_issuer("a.b.c.d").is_none());
        assert!(unverified_jwt_issuer("a.!!!.c").is_none());
        assert!(unverified_jwt_issuer("a.bm90LWpzb24.c").is_none());

        // OidcVerifier::new / with_keys reject empty audiences; ready() on with_keys is Ok.
        let mut empty_aud = OidcSettings::new(ISS, vec!["svc".to_string()]).unwrap();
        empty_aud.audiences.clear();
        assert!(OidcVerifier::new(empty_aud.clone()).is_err());
        assert!(OidcVerifier::with_keys(empty_aud, jwks()).is_err());
    }

    #[tokio::test]
    async fn token_verification_edge_cases_and_fallbacks() {
        let verifier = OidcVerifier::with_keys(
            OidcSettings::new(ISS, vec!["svc-b".to_string(), "svc-a".to_string()]).unwrap(),
            jwks(),
        )
        .unwrap();
        assert!(format!("{verifier:?}").contains("OidcVerifier"));
        assert!(verifier.ready().await.is_ok());

        // Malformed token, disallowed alg, kidless single-key OK, array aud + preferred_username/jti.
        assert!(verifier.verify("not-a-jwt").await.is_err());
        let hs_key = EncodingKey::from_secret(b"secret").unwrap();
        let hs = jsonwebtoken::encode(
            &Header::new(Algorithm::HS256),
            &json!({"iss": ISS, "sub": "u", "aud": "svc-a", "exp": FAR_FUTURE}),
            &hs_key,
        )
        .unwrap();
        assert!(verifier.verify(&hs).await.is_err());

        let kidless = mint(
            &json!({
                "iss": ISS,
                "sub": "u-arr",
                "aud": ["other", "svc-a"],
                "email_verified": true,
                "preferred_username": "jdoe",
                "jti": "jti-9",
                "exp": FAR_FUTURE,
            }),
            None,
        );
        let claims = verifier.verify(&kidless).await.unwrap();
        assert_eq!(claims.aud, "svc-a");
        assert_eq!(claims.name, "jdoe");
        assert_eq!(claims.sid, "jti-9");

        // Multi-key JWKS without kid fails closed; OctetKey JWK fails closed; non-number iat fails closed.
        let mut two_keys = jwks();
        two_keys.keys.extend(jwks().keys);
        let multi = OidcVerifier::with_keys(
            OidcSettings::new(ISS, vec!["svc-a".to_string()]).unwrap(),
            two_keys,
        )
        .unwrap();
        assert!(multi.verify(&kidless).await.is_err());

        let oct_jwks: JwkSet = serde_json::from_value(json!({
            "keys": [{ "kty": "oct", "kid": "oct1", "k": "c2VjcmV0" }]
        }))
        .unwrap();
        let oct_verifier = OidcVerifier::with_keys(
            OidcSettings::new(ISS, vec!["svc-a".to_string()]).unwrap(),
            oct_jwks,
        )
        .unwrap();
        let tok_oct = mint(
            &json!({"iss": ISS, "sub": "u", "aud": "svc-a", "exp": FAR_FUTURE}),
            Some("oct1"),
        );
        assert!(oct_verifier.verify(&tok_oct).await.is_err());
        assert!(time_claims_are_numbers(&json!({"exp": 1_i64, "iat": "not-a-number"})).is_err());
    }

    #[tokio::test]
    async fn slow_unknown_kid_refresh_does_not_block_cached_valid_tokens() {
        let jwks_hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&jwks_hits);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let issuer = format!("http://{addr}");
        let issuer_clone = issuer.clone();
        let app = Router::new()
            .route(
                "/.well-known/openid-configuration",
                get(move || {
                    let iss = issuer_clone.clone();
                    async move {
                        Json(json!({
                            "issuer": iss,
                            "jwks_uri": format!("{iss}/jwks"),
                        }))
                    }
                }),
            )
            .route(
                "/jwks",
                get(move || {
                    let hits = Arc::clone(&hits_clone);
                    async move {
                        let n = hits.fetch_add(1, Ordering::SeqCst);
                        if n > 0 {
                            tokio::time::sleep(Duration::from_millis(400)).await;
                        }
                        Json(jwks())
                    }
                }),
            );
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let mut settings = OidcSettings::new(&issuer, vec!["svc".to_string()]).unwrap();
        settings.jwks_refresh_cooldown = Duration::ZERO;
        let verifier = Arc::new(OidcVerifier::discover(settings).await.unwrap());

        let valid_token = mint(
            &json!({"iss": issuer, "sub": "fast-user", "aud": "svc", "email_verified": true, "exp": FAR_FUTURE}),
            Some("k1"),
        );
        let unknown_kid_token = mint(
            &json!({"iss": issuer, "sub": "bogus", "aud": "svc", "exp": FAR_FUTURE}),
            Some("unknown-kid"),
        );

        // Start a slow refresh on an unknown kid, then verify that cached k1 still finishes immediately.
        let v_slow = Arc::clone(&verifier);
        let slow_task = tokio::spawn(async move { v_slow.verify(&unknown_kid_token).await });
        tokio::time::sleep(Duration::from_millis(30)).await;

        let started = Instant::now();
        let fast_claims = verifier.verify(&valid_token).await.unwrap();
        assert_eq!(fast_claims.sub, "fast-user");
        assert!(
            started.elapsed() < Duration::from_millis(150),
            "cached key verification blocked on slow JWKS refresh: {:?}",
            started.elapsed()
        );

        assert!(slow_task.await.unwrap().is_err());
        server.abort();
    }

    #[test]
    fn from_env_reads_configured_process_variables_in_child_process() {
        const MODE: &str = "AXA_OIDC_CHILD_TEST_MODE";
        if let Ok(mode) = std::env::var(MODE) {
            match mode.as_str() {
                "configured" => {
                    let cfg = OidcSettings::from_env("AXACHILD")
                        .expect("valid child env")
                        .expect("configured");
                    assert_eq!(cfg.issuer, ISS);
                    assert_eq!(cfg.audiences, vec!["api".to_string()]);
                }
                "non_utf8" => {
                    assert!(OidcSettings::from_env("AXACHILD").is_err());
                }
                other => panic!("unexpected mode: {other}"),
            }
            return;
        }
        let exe = std::env::current_exe().unwrap();
        let out = std::process::Command::new(&exe)
            .args([
                "--exact",
                "tests::from_env_reads_configured_process_variables_in_child_process",
            ])
            .env(MODE, "configured")
            .env("AXACHILD_OIDC_ISSUER", ISS)
            .env("AXACHILD_OIDC_AUDIENCES", "api")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stdout)
        );

        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt as _;
            let out_bad = std::process::Command::new(&exe)
                .args([
                    "--exact",
                    "tests::from_env_reads_configured_process_variables_in_child_process",
                ])
                .env(MODE, "non_utf8")
                .env(
                    "AXACHILD_OIDC_ISSUER",
                    std::ffi::OsString::from_vec(vec![0xff, 0xfe]),
                )
                .output()
                .unwrap();
            assert!(
                out_bad.status.success(),
                "{}",
                String::from_utf8_lossy(&out_bad.stdout)
            );
        }
    }

    #[test]
    fn parse_cache_control_max_age_and_redacted_settings_work() {
        assert_eq!(
            parse_cache_control_max_age("public, max-age=120"),
            Some(Duration::from_mins(2))
        );
        assert_eq!(
            parse_cache_control_max_age("MAX-AGE=\"300\", s-maxage=60"),
            Some(Duration::from_mins(5))
        );
        assert_eq!(parse_cache_control_max_age("no-store, max-age=120"), None);
        assert_eq!(parse_cache_control_max_age("no-cache, max-age=120"), None);
        assert_eq!(parse_cache_control_max_age("max-age=0"), None);
        assert_eq!(parse_cache_control_max_age("max-age=notanumber"), None);
        assert_eq!(parse_cache_control_max_age("private"), None);

        let cfg = settings();
        let summary = cfg.redacted_settings("APP");
        assert!(summary.contains(&("APP_OIDC_ISSUER".to_string(), ISS.to_string())));
        assert!(summary.contains(&("APP_OIDC_AUDIENCES".to_string(), "svc-a,svc-b".to_string())));
        assert!(summary.contains(&(
            "APP_OIDC_ROLES_CLAIM".to_string(),
            "realm_access.roles".to_string()
        )));
        assert!(summary.contains(&("APP_OIDC_ROLE_MAP_ENTRIES".to_string(), "2".to_string())));
        assert!(summary.contains(&(
            "APP_OIDC_REQUIRE_VERIFIED_EMAIL".to_string(),
            "true".to_string()
        )));
    }

    async fn spawn_refresh_provider(
        phase: Arc<AtomicUsize>,
        jwks_hits: Arc<AtomicUsize>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let issuer = format!("http://{addr}/oidc");
        let app = Router::new()
            .route(
                "/oidc/.well-known/openid-configuration",
                get({
                    let issuer = issuer.clone();
                    move || {
                        let issuer = issuer.clone();
                        async move {
                            Json(json!({ "issuer": issuer, "jwks_uri": format!("{issuer}/jwks") }))
                        }
                    }
                }),
            )
            .route(
                "/oidc/jwks",
                get(move || {
                    let phase = Arc::clone(&phase);
                    let jwks_hits = Arc::clone(&jwks_hits);
                    async move {
                        jwks_hits.fetch_add(1, Ordering::SeqCst);
                        let mut headers = axum::http::HeaderMap::new();
                        match phase.load(Ordering::SeqCst) {
                            0 => {
                                headers.insert(
                                    axum::http::header::CACHE_CONTROL,
                                    axum::http::HeaderValue::from_static("public, max-age=120"),
                                );
                                (StatusCode::OK, headers, Json(jwks_value()))
                            }
                            1 => {
                                let mut rotated = jwks_value();
                                rotated["keys"][0]["kid"] = json!("k2");
                                (StatusCode::OK, headers, Json(rotated))
                            }
                            _ => (
                                StatusCode::INTERNAL_SERVER_ERROR,
                                headers,
                                Json(json!({"error": "upstream down"})),
                            ),
                        }
                    }
                }),
            );
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (issuer, server)
    }

    #[tokio::test]
    async fn a_dropped_caller_does_not_cancel_the_key_refetch() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let issuer = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let arrived = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let app = Router::new()
            .route(
                "/.well-known/openid-configuration",
                get({
                    let issuer = issuer.clone();
                    move || {
                        let issuer = issuer.clone();
                        async move {
                            Json(json!({ "issuer": issuer, "jwks_uri": format!("{issuer}/jwks") }))
                        }
                    }
                }),
            )
            .route(
                "/jwks",
                get({
                    let arrived = Arc::clone(&arrived);
                    let release = Arc::clone(&release);
                    move || {
                        let hits = Arc::clone(&hits);
                        let arrived = Arc::clone(&arrived);
                        let release = Arc::clone(&release);
                        async move {
                            let mut doc = jwks_value();
                            if hits.fetch_add(1, Ordering::SeqCst) > 0 {
                                // The rotated set, held back until the first caller has gone.
                                arrived.notify_one();
                                release.notified().await;
                                doc["keys"][0]["kid"] = json!("k2");
                            }
                            Json(doc)
                        }
                    }
                }),
            );
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let cfg = OidcSettings::new(&issuer, vec!["svc".to_string()]).unwrap();
        let verifier = Arc::new(OidcVerifier::discover(cfg).await.unwrap());
        // The cooldown since discovery has passed.
        *verifier.refresh_lock.lock().await = None;

        let token = mint(
            &json!({"iss": issuer, "sub": "u2", "aud": "svc", "email_verified": true, "exp": FAR_FUTURE}),
            Some("k2"),
        );
        let first = tokio::spawn({
            let verifier = Arc::clone(&verifier);
            let token = token.clone();
            async move { verifier.verify(&token).await }
        });
        arrived.notified().await;
        first.abort();
        assert!(first.await.unwrap_err().is_cancelled());
        release.notify_one();

        assert_eq!(verifier.verify(&token).await.unwrap().sub, "u2");
        server.abort();
    }

    #[tokio::test]
    async fn spawn_refresh_honours_cache_control_rotates_keys_and_stops_on_shutdown() {
        let offline = Arc::new(OidcVerifier::with_keys(settings(), jwks()).unwrap());
        let (_tx0, rx0) = tokio::sync::watch::channel(false);
        assert!(offline.spawn_refresh(Duration::from_mins(1), rx0).is_none());

        let phase = Arc::new(AtomicUsize::new(0));
        let jwks_hits = Arc::new(AtomicUsize::new(0));
        let (issuer, server) =
            spawn_refresh_provider(Arc::clone(&phase), Arc::clone(&jwks_hits)).await;

        let mut cfg = OidcSettings::new(&issuer, vec!["svc".to_string()]).unwrap();
        cfg.jwks_refresh_cooldown = Duration::from_millis(10);
        let verifier = Arc::new(OidcVerifier::discover(cfg).await.unwrap());
        assert_eq!(verifier.jwks_max_age(), Some(Duration::from_mins(2)));
        assert_eq!(
            verifier.next_refresh_delay(Duration::from_mins(5)),
            Duration::from_mins(2)
        );
        let (_txz, rxz) = tokio::sync::watch::channel(false);
        assert!(verifier.spawn_refresh(Duration::ZERO, rxz).is_none());

        phase.store(1, Ordering::SeqCst);
        verifier.ready().await.unwrap();
        assert_eq!(verifier.jwks_max_age(), None);

        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let handle = verifier
            .spawn_refresh(Duration::from_millis(25), shutdown_rx)
            .expect("live verifier spawns background refresh");

        let hits_before = jwks_hits.load(Ordering::SeqCst);
        phase.store(2, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(jwks_hits.load(Ordering::SeqCst) > hits_before);
        let token_k2 = mint(
            &json!({
                "sub": "u1",
                "email": "u1@example.org",
                "email_verified": true,
                "iss": issuer,
                "aud": "svc",
                "exp": FAR_FUTURE,
            }),
            Some("k2"),
        );
        assert_eq!(verifier.verify(&token_k2).await.unwrap().sub, "u1");

        let _ = shutdown_tx.send(true);
        tokio::time::timeout(Duration::from_secs(2), handle)
            .await
            .expect("background refresh stops on shutdown")
            .unwrap();
        server.abort();
    }
}

#[cfg(test)]
mod properties {
    use proptest::prelude::*;
    use serde_json::json;

    use super::*;

    proptest! {
        #[test]
        fn unverified_jwt_issuer_never_panics_and_round_trips_valid_iss(
            raw in "\\PC*",
            iss in "[a-zA-Z0-9:/._-]{1,64}",
        ) {
            let _ = unverified_jwt_issuer(&raw);
            let payload = URL_SAFE_NO_PAD.encode(json!({ "iss": iss }).to_string().as_bytes());
            let token = format!("eyJhbGciOiJFUzI1NiJ9.{payload}.c2ln");
            prop_assert_eq!(unverified_jwt_issuer(&token), Some(iss));
        }

        #[test]
        fn paseto_tokens_never_match_unverified_jwt_issuer(rest in "[a-zA-Z0-9._-]{0,128}") {
            let paseto = format!("v4.public.{rest}");
            prop_assert_eq!(unverified_jwt_issuer(&paseto), None);
        }

        #[test]
        fn validate_url_rejects_all_non_http_and_credential_urls(
            user in "[a-z]{1,8}",
            host in "[a-z]{1,12}\\.example\\.org",
        ) {
            let with_creds = format!("https://{user}:pw@{host}/oidc");
            prop_assert!(validate_url(&with_creds).is_err());
            let plain_http = format!("http://{host}/oidc");
            prop_assert!(validate_url(&plain_http).is_err());
        }
    }
}
