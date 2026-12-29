//! Keycloak (OIDC) access-token verification.
//!
//! A Keycloak-issued JWT is verified against the realm's published keys
//! and mapped onto the same [`Claims`] a PASETO token yields, so the ABAC
//! engine ([`crate::abac`]) and every service's guard treat both alike.
//!
//! The heavy lifting (OIDC discovery, JWKS caching, signature and
//! audience checks) is [`axum-keycloak-auth`].
//!
//! What this module adds on top, fail-closed:
//!
//! - **HTTPS only** for the Keycloak URL and for every address its discovery document
//!   names (loopback excepted), with no redirect followed.
//! - **Strict engine policy.** Only an access token passes: it must carry a
//!   configured audience and `typ: Bearer`, and no `nbf` or `iat` in the future.
//! - **Issuer check.** The token's issuer must equal `{url}/realms/{realm}`.
//! - **At least one audience** is mandatory: an empty list would accept a
//!   token minted for any client of the realm.
//! - **Verified email.** When the token carries an `email`, it must have
//!   `email_verified: true` (unless disabled): `$email` templates in ABAC
//!   policies would otherwise be spoofable.
//! - **Explicit role map.** Keycloak roles become ABAC attributes only
//!   through [`KeycloakSettings::role_map`]; an unmapped role grants
//!   nothing, so an unconfigured realm yields read-only callers under the
//!   default policy rather than an accidental `access=admin`.
//!
//! Build a [`KeycloakVerifier`] inside a Tokio runtime (it starts OIDC
//! discovery in the background) and call [`KeycloakVerifier::verify`] per
//! request.
//!
//! [`axum-keycloak-auth`]: https://crates.io/crates/axum-keycloak-auth

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

use axum_keycloak_auth::{
    Url,
    decode::KeycloakToken,
    instance::{KeycloakAuthInstance, KeycloakConfig},
    layer::KeycloakAuthLayer,
    role::KeycloakRole,
    validation::ValidationPolicy,
};
use serde::Deserialize;

use crate::{Claims, VerifyError};

/// Operator configuration for [`KeycloakVerifier`].
#[derive(Debug, Clone, Deserialize)]
pub struct KeycloakSettings {
    /// Keycloak server base URL, e.g. `https://keycloak.example.com`
    /// (no `/realms/...` suffix). Must be `https` unless it is loopback.
    pub url: String,
    /// Realm name, e.g. `mxi`.
    pub realm: String,
    /// Accepted `aud` values (typically this service's Keycloak client
    /// id). Must not be empty.
    pub audiences: Vec<String>,
    /// Keycloak role → ABAC attributes. A realm role is keyed by its name
    /// (`"editor"`); a client role by `"<client>:<role>"`
    /// (`"mxi-web:editor"`). Each value is `{ "<attr key>": ["<value>", ...] }`,
    /// e.g. `{"editor": {"access": ["write"]}, "root": {"access": ["admin"]}}`.
    /// Attribute keys and values must be short lowercase tokens.
    #[serde(default)]
    pub role_map: BTreeMap<String, BTreeMap<String, Vec<String>>>,
    /// Require `email_verified` when an `email` claim is present.
    /// Defaults to `true`.
    #[serde(default = "default_true")]
    pub require_verified_email: bool,
}

fn default_true() -> bool {
    true
}

/// The Keycloak claims beyond the standard set that we read. Every field
/// is optional so a token minted without the `email` / `profile` scopes
/// still verifies (the engine's own default extras would reject it).
#[derive(Debug, Clone, Deserialize)]
pub struct KeycloakExtra {
    /// `email` claim.
    #[serde(default)]
    pub email: Option<String>,
    /// `email_verified` claim.
    #[serde(default)]
    pub email_verified: bool,
    /// `name` claim (display name).
    #[serde(default)]
    pub name: Option<String>,
    /// `preferred_username` claim (fallback display name).
    #[serde(default)]
    pub preferred_username: Option<String>,
    /// `sid` claim — the Keycloak session id.
    #[serde(default)]
    pub sid: Option<String>,
}

impl KeycloakSettings {
    /// Read `<PREFIX>_KEYCLOAK_*` from the process environment, the way
    /// every service configures itself (`PREFIX` is the service's entity
    /// prefix, e.g. `ORGANIZATION`). See [`settings_from_lookup`].
    ///
    /// # Errors
    ///
    /// [`VerifyError::Keycloak`] when Keycloak is configured (the URL is
    /// set) but a variable is malformed.
    pub fn from_env(prefix: &str) -> Result<Option<Self>, VerifyError> {
        settings_from_lookup(prefix, &crate::process_var)
    }
}

/// Build [`KeycloakSettings`] from `<PREFIX>_KEYCLOAK_*` variables read
/// through `lookup` (a closure so tests need not mutate the process
/// environment).
///
/// | Variable | Meaning |
/// |---|---|
/// | `<PREFIX>_KEYCLOAK_URL` | server base URL; **unset or blank ⇒ Keycloak disabled** (`Ok(None)`) |
/// | `<PREFIX>_KEYCLOAK_REALM` | realm name (required once the URL is set) |
/// | `<PREFIX>_KEYCLOAK_AUDIENCES` | comma-separated accepted `aud` values (required) |
/// | `<PREFIX>_KEYCLOAK_ROLE_MAP_FILE` / `_ROLE_MAP` | JSON role → attributes map; the file wins |
/// | `<PREFIX>_KEYCLOAK_REQUIRE_VERIFIED_EMAIL` | `false`/`0`/`no`/`off` disables the check (default on) |
///
/// # Errors
///
/// [`VerifyError::Keycloak`] when the URL is set but the realm or
/// audiences are missing, the role-map file is unreadable, or the role
/// map is not valid JSON of the documented shape. Settings are also
/// [validated](KeycloakSettings::validate) (HTTPS, tokens).
pub fn settings_from_lookup(
    prefix: &str,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<KeycloakSettings>, VerifyError> {
    let var = |suffix: &str| {
        lookup(&format!("{prefix}_KEYCLOAK_{suffix}"))
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    let Some(url) = var("URL") else {
        return Ok(None);
    };
    let realm = var("REALM")
        .ok_or_else(|| VerifyError::Keycloak(format!("{prefix}_KEYCLOAK_REALM is not set")))?;
    let audiences: Vec<String> = var("AUDIENCES").map_or_default(|v| {
        v.split(',')
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .map(str::to_string)
            .collect()
    });
    let role_map_json = match var("ROLE_MAP_FILE") {
        Some(path) => Some(std::fs::read_to_string(&path).map_err(|e| {
            VerifyError::Keycloak(format!("{prefix}_KEYCLOAK_ROLE_MAP_FILE {path:?}: {e}"))
        })?),
        None => var("ROLE_MAP"),
    };
    let role_map = match role_map_json {
        Some(json) => serde_json::from_str(&json)
            .map_err(|e| VerifyError::Keycloak(format!("{prefix}_KEYCLOAK_ROLE_MAP: {e}")))?,
        None => BTreeMap::new(),
    };
    let require_verified_email = match var("REQUIRE_VERIFIED_EMAIL") {
        Some(value) => crate::parse_bool(&value).ok_or_else(|| {
            VerifyError::Keycloak(format!(
                "{prefix}_KEYCLOAK_REQUIRE_VERIFIED_EMAIL must be a boolean"
            ))
        })?,
        None => true,
    };
    let settings = KeycloakSettings {
        url,
        realm,
        audiences,
        role_map,
        require_verified_email,
    };
    settings.validate()?;
    Ok(Some(settings))
}

/// Verifies Keycloak access tokens and yields [`Claims`].
pub struct KeycloakVerifier {
    instance: Arc<KeycloakAuthInstance>,
    layer: KeycloakAuthLayer<String, KeycloakExtra>,
    issuer: String,
    settings: KeycloakSettings,
}

impl std::fmt::Debug for KeycloakVerifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeycloakVerifier")
            .field("issuer", &self.issuer)
            .field("audiences", &self.settings.audiences)
            .finish_non_exhaustive()
    }
}

/// `true` for `localhost` or any loopback IP literal (`127.0.0.0/8`, `::1`).
fn is_loopback(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

/// `raw` as an error may quote it: with whatever could be a user, password, or token
/// before an `@` hidden, and any query. It takes the last `@`, as a password may hold any
/// character unescaped, and does so with no `://`, as the URL parser accepts that too.
fn redact_url(raw: &str) -> String {
    let (scheme, rest) = match raw.split_once("://") {
        Some((scheme, rest)) => (format!("{scheme}://"), rest),
        None => (String::new(), raw),
    };
    let (hidden, shown) = match rest.rsplit_once('@') {
        Some((_, host)) => ("[redacted]@", host),
        None => ("", rest),
    };
    match shown.split_once(['?', '#']) {
        Some((shown, _)) => format!("{scheme}{hidden}{shown}?[redacted]"),
        None => format!("{scheme}{hidden}{shown}"),
    }
}

/// How long a connection to the realm may take to open.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// How long one fetch from the realm may take.
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);

/// The client that fetches the realm's discovery document and keys. Whoever answers it
/// decides which tokens pass, so it speaks `https` alone, whatever address the discovery
/// document names, unless `server` is on this machine, and follows no redirect.
fn http_client(server: &Url) -> Result<reqwest::Client, VerifyError> {
    reqwest::Client::builder()
        .https_only(!is_loopback(server))
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(FETCH_TIMEOUT)
        .build()
        .map_err(|e| VerifyError::Keycloak(format!("the HTTP client: {e}")))
}

/// A short lowercase ABAC token: the shape attribute keys and values take
/// everywhere else in the family.
fn is_token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.')
        })
}

impl KeycloakSettings {
    /// The issuer a token must carry: `{url}/realms/{realm}` with no
    /// trailing slash on `url`.
    #[must_use]
    pub fn expected_issuer(&self) -> String {
        format!("{}/realms/{}", self.url.trim_end_matches('/'), self.realm)
    }

    /// Validate the settings without any I/O.
    ///
    /// # Errors
    ///
    /// [`VerifyError::Keycloak`] for a malformed or non-HTTPS URL, one holding
    /// a user or password, an empty realm, no audiences, or a role map whose attribute keys or values
    /// are not short lowercase tokens.
    pub fn validate(&self) -> Result<Url, VerifyError> {
        let safe_url = redact_url(&self.url);
        let url = Url::parse(&self.url)
            .map_err(|e| VerifyError::Keycloak(format!("invalid url {safe_url:?}: {e}")))?;
        if url.scheme() != "https" && !(url.scheme() == "http" && is_loopback(&url)) {
            return Err(VerifyError::Keycloak(format!(
                "url must be https (loopback excepted), got {safe_url:?}"
            )));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(VerifyError::Keycloak(format!(
                "url must hold no user or password, got {safe_url:?}"
            )));
        }
        if self.realm.trim().is_empty() {
            return Err(VerifyError::Keycloak("realm must not be empty".into()));
        }
        if self.audiences.is_empty() || self.audiences.iter().any(|a| a.trim().is_empty()) {
            return Err(VerifyError::Keycloak(
                "at least one non-empty audience is required".into(),
            ));
        }
        for (role, attrs) in &self.role_map {
            for (key, values) in attrs {
                if !is_token(key) || values.iter().any(|v| !is_token(v)) {
                    return Err(VerifyError::Keycloak(format!(
                        "role_map[{role:?}]: attribute {key:?} and its values must be short lowercase tokens"
                    )));
                }
            }
        }
        Ok(url)
    }
}

impl KeycloakVerifier {
    /// Build a verifier and start OIDC discovery in the background. Must
    /// be called from within a Tokio runtime.
    ///
    /// Until discovery succeeds, every token is rejected (fail-closed);
    /// the service still boots.
    ///
    /// # Errors
    ///
    /// [`VerifyError::Keycloak`] when [`KeycloakSettings::validate`] fails.
    pub fn new(settings: KeycloakSettings) -> Result<Self, VerifyError> {
        let server = settings.validate()?;
        // The client that fetches the keys takes the process's rustls provider, and
        // would panic with none installed: aws-lc-rs, unless one is installed already.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let client = http_client(&server)?;
        let config = KeycloakConfig::builder()
            .server(server)
            .realm(settings.realm.clone())
            .build();
        let instance = Arc::new(
            KeycloakAuthInstance::builder(config)
                .http_client(client)
                .build()
                .map_err(|e| VerifyError::Keycloak(e.to_string()))?,
        );
        // The library's default policy is its legacy one, which passes a token with no
        // audience, an ID or refresh token, and one dated in the future.
        let policy = ValidationPolicy::strict()
            .expected_issuers([settings.expected_issuer()])
            .expected_audiences(settings.audiences.clone())
            .build()
            .map_err(|e| VerifyError::Keycloak(e.to_string()))?;
        let layer = KeycloakAuthLayer::<String, KeycloakExtra>::builder()
            .instance(instance.clone())
            .expected_audiences(settings.audiences.clone())
            .validation_policy(policy)
            .build();
        Ok(Self {
            instance,
            layer,
            issuer: settings.expected_issuer(),
            settings,
        })
    }

    /// Whether tokens can be verified: the realm's keys have been fetched, and a later
    /// failed refresh keeps them. It reads memory only, so it suits a readiness check,
    /// without which a service holding no keys says it is ready and refuses every token.
    ///
    /// ```no_run
    /// # fn example(verifier: std::sync::Arc<axa_keycloak_auth::KeycloakVerifier>) {
    /// // In a service, pass this closure to `axa::health::Checks::add`.
    /// let check = move || {
    ///     let verifier = verifier.clone();
    ///     async move { verifier.ready() }
    /// };
    /// # let _ = check;
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// [`VerifyError::Keycloak`] when there are no keys, with the last failure if any.
    pub fn ready(&self) -> Result<(), VerifyError> {
        let status = self.instance.operational_status();
        if status.is_operational {
            return Ok(());
        }
        Err(VerifyError::Keycloak(status.last_error.map_or_else(
            || "the realm's keys have not been fetched yet".to_string(),
            |failure| failure.message,
        )))
    }

    /// Verify a Keycloak access token and map it onto [`Claims`]. The engine
    /// checks the signature, issuer, audience, token type, and times, and this
    /// checks the issuer again and the verified email.
    ///
    /// A token must name one of the configured audiences. Keycloak adds a client
    /// to `aud` only through an audience mapper, so a realm may need one.
    ///
    /// # Errors
    ///
    /// [`VerifyError::Keycloak`] for any engine rejection (malformed,
    /// bad signature, expired, wrong audience, realm unreachable) and
    /// [`VerifyError::Claim`] for a wrong issuer or an unverified email.
    pub async fn verify(&self, token: &str) -> Result<Claims, VerifyError> {
        let (_, kt) = self
            .layer
            .validate_raw_token(token)
            .await
            .map_err(|e| VerifyError::Keycloak(e.to_string()))?;
        claims_from_token(&kt, &self.settings)
    }
}

/// Map a verified [`KeycloakToken`] onto [`Claims`], applying the issuer
/// and verified-email checks and the role map. Pure: no I/O.
///
/// # Errors
///
/// [`VerifyError::Claim`] for a wrong issuer or an unverified email.
pub fn claims_from_token(
    token: &KeycloakToken<String, KeycloakExtra>,
    settings: &KeycloakSettings,
) -> Result<Claims, VerifyError> {
    let expected_issuer = settings.expected_issuer();
    if token.issuer != expected_issuer {
        return Err(VerifyError::Claim(format!(
            "issuer {:?} is not {expected_issuer:?}",
            token.issuer
        )));
    }
    if settings.require_verified_email
        && token.extra.email.as_deref().is_some_and(|e| !e.is_empty())
        && !token.extra.email_verified
    {
        return Err(VerifyError::Claim("email is not verified".into()));
    }
    if token.subject.trim().is_empty() {
        return Err(VerifyError::Claim("subject must not be empty".into()));
    }

    let mut attrs: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for role in &token.roles {
        let key = match role {
            KeycloakRole::Realm { role } => role.clone(),
            KeycloakRole::Client { client, role } => format!("{client}:{role}"),
        };
        if let Some(mapped) = settings.role_map.get(&key) {
            for (attr, values) in mapped {
                attrs
                    .entry(attr.clone())
                    .or_default()
                    .extend(values.iter().cloned());
            }
        }
    }

    // The configured audience the token actually carried (the engine has
    // already required at least one); fall back to the first configured.
    let aud = settings
        .audiences
        .iter()
        .find(|a| token.audience.contains(a))
        .or_else(|| settings.audiences.first())
        .cloned()
        .unwrap_or(String::new());

    Ok(Claims {
        sub: token.subject.clone(),
        email: token.extra.email.clone().unwrap_or(String::new()),
        name: token
            .extra
            .name
            .clone()
            .or_else(|| token.extra.preferred_username.clone())
            .unwrap_or(String::new()),
        iss: token.issuer.clone(),
        aud,
        exp: token.expires_at.unix_timestamp(),
        iat: token.issued_at.unix_timestamp(),
        nbf: None,
        sid: token
            .extra
            .sid
            .clone()
            .unwrap_or_else(|| token.jwt_id.clone()),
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
    use super::*;

    fn settings() -> KeycloakSettings {
        serde_json::from_value(serde_json::json!({
            "url": "https://kc.example.com/",
            "realm": "mxi",
            "audiences": ["mxi-api"],
            "role_map": {
                "editor": { "access": ["write"] },
                "root": { "access": ["admin"], "svc": ["true"] },
                "mxi-web:viewer": { "dept": ["care"] }
            }
        }))
        .unwrap()
    }

    fn token(roles: Vec<KeycloakRole<String>>) -> KeycloakToken<String, KeycloakExtra> {
        KeycloakToken {
            expires_at: time::OffsetDateTime::from_unix_timestamp(2_000_000_000).unwrap(),
            issued_at: time::OffsetDateTime::from_unix_timestamp(1_999_999_000).unwrap(),
            jwt_id: "jti-1".into(),
            issuer: "https://kc.example.com/realms/mxi".into(),
            audience: vec!["account".into(), "mxi-api".into()],
            subject: "0c4f1e2a-0000-4000-8000-000000000001".into(),
            authorized_party: "mxi-web".into(),
            roles,
            extra: KeycloakExtra {
                email: Some("a@example.com".into()),
                email_verified: true,
                name: Some("Ada".into()),
                preferred_username: Some("ada".into()),
                sid: Some("sess-9".into()),
            },
        }
    }

    fn realm(r: &str) -> KeycloakRole<String> {
        KeycloakRole::Realm { role: r.into() }
    }

    /// This test, run again in a process of its own with a Keycloak URL and no realm set.
    /// Settings read as absent would turn token checks off without a word.
    #[test]
    fn settings_come_from_the_process_and_incomplete_ones_are_refused() {
        const CHILD: &str = "AXA_KEYCLOAK_TEST_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let settings = KeycloakSettings::from_env("AXATEST").map(|found| found.is_some());
            let verifier = crate::verifier_from_env("AXATEST").map(|found| found.is_some());
            for answer in [settings, verifier] {
                let error = answer.expect_err("no realm is set").to_string();
                assert!(error.contains("AXATEST_KEYCLOAK_REALM"), "{error}");
            }
            assert!(KeycloakSettings::from_env("OTHER").is_ok_and(|found| found.is_none()));
            return;
        }
        let output = std::process::Command::new(std::env::current_exe().expect("a path"))
            .args([
                "--exact",
                "keycloak::tests::settings_come_from_the_process_and_incomplete_ones_are_refused",
            ])
            .env(CHILD, "1")
            .env("AXATEST_KEYCLOAK_URL", "https://id.example")
            .output()
            .expect("the test binary starts again");
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && said.contains("1 passed"),
            "{said}"
        );
    }

    #[test]
    fn a_variable_is_read_from_the_process() {
        // One any test process has.
        assert_eq!(crate::process_var("PATH"), std::env::var("PATH").ok());
        assert_eq!(crate::process_var("AXA_TEST_NEVER_SET"), None);
    }

    #[test]
    fn issuer_has_no_double_slash() {
        assert_eq!(
            settings().expected_issuer(),
            "https://kc.example.com/realms/mxi"
        );
    }

    #[test]
    fn maps_realm_and_client_roles_to_attrs() {
        let t = token(vec![
            realm("editor"),
            realm("root"),
            KeycloakRole::Client {
                client: "mxi-web".into(),
                role: "viewer".into(),
            },
        ]);
        let c = claims_from_token(&t, &settings()).unwrap();
        assert_eq!(
            c.attrs["access"],
            vec!["admin".to_string(), "write".to_string()]
        );
        assert_eq!(c.attrs["svc"], vec!["true".to_string()]);
        assert_eq!(c.attrs["dept"], vec!["care".to_string()]);
        assert_eq!(
            (c.sub.as_str(), c.aud.as_str(), c.sid.as_str()),
            ("0c4f1e2a-0000-4000-8000-000000000001", "mxi-api", "sess-9")
        );
        assert_eq!(
            (c.email.as_str(), c.name.as_str(), c.exp),
            ("a@example.com", "Ada", 2_000_000_000)
        );
    }

    #[test]
    fn a_missing_name_falls_back_to_the_username_and_then_to_nothing() {
        let mut t = token(Vec::new());
        t.extra.name = None;
        assert_eq!(claims_from_token(&t, &settings()).unwrap().name, "ada");
        t.extra.preferred_username = None;
        assert_eq!(claims_from_token(&t, &settings()).unwrap().name, "");
    }

    #[test]
    fn a_missing_session_id_falls_back_to_the_token_id() {
        let mut t = token(Vec::new());
        assert_eq!(claims_from_token(&t, &settings()).unwrap().sid, "sess-9");
        t.extra.sid = None;
        assert_eq!(claims_from_token(&t, &settings()).unwrap().sid, "jti-1");
    }

    #[test]
    fn the_audience_is_the_configured_one_the_token_carried_or_else_the_first() {
        let mut configured = settings();
        configured.audiences = vec!["other".to_string(), "mxi-api".to_string()];
        let t = token(Vec::new());
        assert_eq!(claims_from_token(&t, &configured).unwrap().aud, "mxi-api");
        let mut t = token(Vec::new());
        t.audience = vec!["account".into()];
        assert_eq!(claims_from_token(&t, &configured).unwrap().aud, "other");
    }

    #[test]
    fn nothing_is_configured_where_no_url_is_set() {
        assert!(
            KeycloakSettings::from_env("AXA_SURELY_UNSET_PREFIX_7F3A")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn unmapped_roles_grant_nothing() {
        let t = token(vec![realm("admin"), realm("offline_access")]);
        let c = claims_from_token(&t, &settings()).unwrap();
        assert!(
            c.attrs.is_empty(),
            "an unmapped role must not become an attribute"
        );
    }

    #[test]
    fn wrong_issuer_is_rejected() {
        let mut t = token(vec![]);
        t.issuer = "https://evil.example.com/realms/mxi".into();
        assert!(matches!(
            claims_from_token(&t, &settings()),
            Err(VerifyError::Claim(_))
        ));
    }

    #[test]
    fn unverified_email_is_rejected_unless_disabled() {
        let mut t = token(vec![]);
        t.extra.email_verified = false;
        assert!(matches!(
            claims_from_token(&t, &settings()),
            Err(VerifyError::Claim(_))
        ));
        let mut s = settings();
        s.require_verified_email = false;
        assert!(claims_from_token(&t, &s).is_ok());
    }

    #[test]
    fn a_token_without_email_is_accepted() {
        let mut t = token(vec![]);
        t.extra.email = None;
        t.extra.email_verified = false;
        assert_eq!(claims_from_token(&t, &settings()).unwrap().email, "");
    }

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |k| map.get(k).cloned()
    }

    #[test]
    fn from_env_is_none_when_unconfigured_or_blank() {
        assert!(settings_from_lookup("ORG", &env(&[])).unwrap().is_none());
        assert!(
            settings_from_lookup("ORG", &env(&[("ORG_KEYCLOAK_URL", "  ")]))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn from_env_reads_every_variable() {
        let s = settings_from_lookup(
            "ORG",
            &env(&[
                ("ORG_KEYCLOAK_URL", "https://kc.example.com"),
                ("ORG_KEYCLOAK_REALM", "mxi"),
                ("ORG_KEYCLOAK_AUDIENCES", "mxi-api, mxi-web ,"),
                (
                    "ORG_KEYCLOAK_ROLE_MAP",
                    r#"{"editor":{"access":["write"]}}"#,
                ),
                ("ORG_KEYCLOAK_REQUIRE_VERIFIED_EMAIL", "off"),
            ]),
        )
        .unwrap()
        .unwrap();
        assert_eq!(s.audiences, vec!["mxi-api", "mxi-web"]);
        assert_eq!(s.role_map["editor"]["access"], vec!["write"]);
        assert!(!s.require_verified_email);
    }

    #[tokio::test]
    async fn a_role_map_file_is_read_in_place_of_the_variable_and_one_missing_fails_closed() {
        let path = std::env::temp_dir().join(format!("axa-role-map-{}.json", std::process::id()));
        std::fs::write(&path, r#"{"auditor":{"access":["read"]}}"#).unwrap();
        let file = path.display().to_string();
        let base = [
            // Nowhere: the verifier starts looking for its keys, and must reach no one.
            ("ORG_KEYCLOAK_URL", "http://127.0.0.1:1"),
            ("ORG_KEYCLOAK_REALM", "mxi"),
            ("ORG_KEYCLOAK_AUDIENCES", "mxi-api"),
            (
                "ORG_KEYCLOAK_ROLE_MAP",
                r#"{"editor":{"access":["write"]}}"#,
            ),
        ];
        let mut with_file = base.to_vec();
        with_file.push(("ORG_KEYCLOAK_ROLE_MAP_FILE", &file));
        let settings = settings_from_lookup("ORG", &env(&with_file));
        std::fs::remove_file(&path).unwrap();
        let settings = settings.unwrap().unwrap();
        assert_eq!(settings.role_map["auditor"]["access"], vec!["read"]);
        assert!(!settings.role_map.contains_key("editor"), "the file wins");

        let verifier = KeycloakVerifier::new(settings).unwrap();
        let shown = format!("{verifier:?}");
        assert!(
            shown.starts_with(r#"KeycloakVerifier { issuer: "http://127.0.0.1:1/realms/mxi", audiences: ["mxi-api"]"#),
            "{shown}"
        );
        assert!(!shown.contains("auditor"), "{shown}");

        let mut missing = base.to_vec();
        missing.push((
            "ORG_KEYCLOAK_ROLE_MAP_FILE",
            "/axa-no-such-folder/roles.json",
        ));
        let error = settings_from_lookup("ORG", &env(&missing))
            .unwrap_err()
            .to_string();
        assert!(error.contains("ORG_KEYCLOAK_ROLE_MAP_FILE"), "{error}");
        assert!(error.contains("/axa-no-such-folder/roles.json"), "{error}");
    }

    #[test]
    fn from_env_fails_closed_on_a_half_configured_realm() {
        let base = [("ORG_KEYCLOAK_URL", "https://kc.example.com")];
        assert!(
            settings_from_lookup("ORG", &env(&base)).is_err(),
            "no realm"
        );
        let mut with_realm = base.to_vec();
        with_realm.push(("ORG_KEYCLOAK_REALM", "mxi"));
        assert!(
            settings_from_lookup("ORG", &env(&with_realm)).is_err(),
            "no audiences"
        );
        with_realm.push(("ORG_KEYCLOAK_AUDIENCES", "a"));
        with_realm.push(("ORG_KEYCLOAK_ROLE_MAP", "not json"));
        assert!(
            settings_from_lookup("ORG", &env(&with_realm)).is_err(),
            "bad role map"
        );
        with_realm.pop();
        with_realm.push(("ORG_KEYCLOAK_REQUIRE_VERIFIED_EMAIL", "maybe"));
        assert!(
            settings_from_lookup("ORG", &env(&with_realm)).is_err(),
            "bad require_verified_email boolean"
        );
    }

    #[test]
    fn settings_validation_is_fail_closed() {
        let mut s = settings();
        s.url = "http://kc.example.com".into();
        assert!(s.validate().is_err(), "plain http to a remote host");
        s.url = "http://localhost:8080".into();
        assert!(s.validate().is_ok(), "loopback http is allowed");
        let mut s = settings();
        s.audiences.clear();
        assert!(s.validate().is_err(), "no audiences");
        let mut s = settings();
        s.realm = " ".into();
        assert!(s.validate().is_err(), "blank realm");
        let mut s = settings();
        s.role_map.insert(
            "x".into(),
            [("Access".to_string(), vec!["write".to_string()])].into(),
        );
        assert!(s.validate().is_err(), "uppercase attribute key");
        // Digits, `_`, `-`, and `.` are part of a token.
        let mut s = settings();
        s.role_map.insert(
            "x".into(),
            [("tier_2".to_string(), vec!["eu-west.1".to_string()])].into(),
        );
        assert!(s.validate().is_ok(), "digits and punctuation in a token");
        let mut s = settings();
        s.url = "http://user:hunter2@kc.example.com".into();
        let err = s.validate().unwrap_err().to_string();
        assert!(!err.contains("hunter2"), "{err}");
        s.url = "http://127.0.0.2:8080".into();
        assert!(s.validate().is_ok(), "127.0.0.2 loopback http is allowed");
        s.url = "http:opaque".into();
        assert!(s.validate().is_err(), "url without a host is refused");
    }

    #[test]
    fn a_url_with_a_user_or_password_is_refused_and_never_quoted() {
        for url in [
            "https://user:hunter2@kc.example.com",
            "https://hunter2@kc.example.com",
            "https:user:hunter2@kc.example.com",
            "https://user:hun?ter2@kc.example.com",
            "https://user:hun#ter2@kc.example.com",
            "http://kc.example.com/?token=hunter2",
            "user:hunter2@kc.example.com",
        ] {
            let mut s = settings();
            s.url = url.into();
            let error = s.validate().unwrap_err().to_string();
            assert!(error.contains("kc.example.com"), "{error}");
            assert!(!error.contains("ter2"), "{error}");
        }
    }

    #[tokio::test]
    async fn keys_are_never_fetched_over_plain_http_from_another_machine() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        // Nothing need answer: the scheme is refused before anything is sent.
        let remote = http_client(&"https://kc.example.com".parse().unwrap()).unwrap();
        let error = remote.get("http://127.0.0.1:9/certs").send().await;
        assert!(error.unwrap_err().is_builder());
        let local = http_client(&"http://localhost:8080".parse().unwrap()).unwrap();
        let error = local.get("http://127.0.0.1:9/certs").send().await;
        assert!(error.unwrap_err().is_connect());
    }

    #[tokio::test]
    async fn a_redirect_from_the_realm_is_not_followed() {
        use axum::{Router, response::Redirect, routing::get};
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new()
            .route("/keys", get(|| async { Redirect::temporary("/elsewhere") }))
            .route("/elsewhere", get(|| async { "keys" }));
        tokio::spawn(async move { axum::serve(listener, app).await });
        let client = http_client(&base.parse().unwrap()).unwrap();
        let answer = client.get(format!("{base}/keys")).send().await.unwrap();
        assert_eq!(answer.status().as_u16(), 307);
    }

    #[test]
    fn an_empty_subject_is_rejected() {
        let mut t = token(vec![]);
        t.subject = "   ".to_string();
        let err = claims_from_token(&t, &settings()).unwrap_err();
        assert!(matches!(err, VerifyError::Claim(ref msg) if msg.contains("subject")));
    }

    #[tokio::test]
    async fn ready_reports_the_last_fetch_failure_when_the_realm_is_unreachable() {
        use axum::{Router, http::StatusCode};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().fallback(|| async { StatusCode::INTERNAL_SERVER_ERROR });
        tokio::spawn(async move { axum::serve(listener, app).await });
        let mut s = settings();
        s.url = base;
        let verifier = KeycloakVerifier::new(s).unwrap();
        // Trigger a verification attempt so the discovery task runs and records its error.
        let _ = verifier.verify("not-a-jwt").await;
        let mut message = String::new();
        for _ in 0_i32..200_i32 {
            let err = verifier.ready().unwrap_err().to_string();
            if !err.contains("have not been fetched yet") {
                message = err;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_ne!(
            message, "",
            "ready() should surface the last discovery failure"
        );
    }
}
