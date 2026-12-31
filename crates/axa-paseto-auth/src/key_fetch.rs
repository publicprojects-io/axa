//! PASETO key-set loading (`_PASETO_KEYS`, `_PASETO_KEYS_FILE`, `_PASETO_KEYS_URL`)
//! and shutdown-aware periodic rotation polling.

use std::{fmt, sync::Arc, time::Duration};

use authentication_verifier::{ReloadableVerifier, Verifier};
use axa_environment::secret_from_lookup;
use serde_json::{Value, json};
use tokio::{sync::watch, task::JoinHandle};
use url::{Host, Url};

/// Default PASETO key-set refresh period in seconds (1 hour).
pub const DEFAULT_REFRESH_SECS: u64 = 3_600;

/// Default HTTP timeout when fetching a remote PASETO key set.
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Maximum bytes read from a remote PASETO key-set URL (1 MiB).
pub const MAX_KEY_SET_BYTES: usize = 1_048_576;

/// Where a service's PASETO verification keys come from.
#[derive(Clone, PartialEq, Eq)]
pub struct KeySetSource {
    /// Inline JSON key set (from `{PREFIX}_PASETO_KEYS` or `{PREFIX}_PASETO_KEYS_FILE`).
    pub inline_keys_json: Option<String>,
    /// Remote JSON key-set URL (from `{PREFIX}_PASETO_KEYS_URL`; HTTPS, or loopback HTTP).
    pub keys_url: Option<String>,
    /// Expected PASETO `iss` claim.
    pub issuer: String,
    /// Expected PASETO `aud` claim.
    pub audience: String,
    /// Refresh interval when `keys_url` is set (`None` disables periodic polling).
    pub refresh_interval: Option<Duration>,
    /// Allow booting with an empty PASETO key set (e.g. when OIDC is the only verifier).
    pub allow_empty_keys: bool,
    /// HTTP timeout for fetching `keys_url`.
    pub request_timeout: Duration,
}

impl fmt::Debug for KeySetSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never print inline_keys_json or any credentials.
        f.debug_struct("KeySetSource")
            .field("has_inline_keys", &self.inline_keys_json.is_some())
            .field("keys_url", &self.keys_url)
            .field("issuer", &self.issuer)
            .field("audience", &self.audience)
            .field("refresh_interval", &self.refresh_interval)
            .field("allow_empty_keys", &self.allow_empty_keys)
            .field("request_timeout", &self.request_timeout)
            .finish_non_exhaustive()
    }
}

/// Errors from configuring or loading a PASETO key set.
#[derive(Debug)]
pub enum KeyLoadError {
    /// Invalid or incomplete configuration.
    Config(String),
    /// Remote fetch failed or returned an unusable response.
    Fetch(String),
    /// JSON key set could not be parsed by `authentication_verifier`.
    InvalidKeys(String),
}

impl fmt::Display for KeyLoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(msg) => write!(f, "paseto key configuration error: {msg}"),
            Self::Fetch(msg) => write!(f, "paseto key fetch error: {msg}"),
            Self::InvalidKeys(msg) => write!(f, "paseto key set invalid: {msg}"),
        }
    }
}

impl std::error::Error for KeyLoadError {}

impl KeySetSource {
    /// Read `{prefix}_PASETO_KEYS` (or `{prefix}_PASETO_KEYS_FILE`),
    /// `{prefix}_PASETO_KEYS_URL`, `{prefix}_TOKEN_ISSUER`, `{prefix}_TOKEN_AUDIENCE`,
    /// and `{prefix}_PASETO_KEYS_REFRESH_SECS` through `lookup`.
    ///
    /// # Errors
    ///
    /// Fails closed when both `_PASETO_KEYS` and `_PASETO_KEYS_FILE` are set, the key
    /// file cannot be read, `_PASETO_KEYS_URL` is not HTTPS (or loopback HTTP), or
    /// `_PASETO_KEYS_REFRESH_SECS` is not a valid non-negative integer.
    pub fn from_lookup(
        prefix: &str,
        default_issuer: impl Into<String>,
        default_audience: impl Into<String>,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, KeyLoadError> {
        let keys_var = format!("{prefix}_PASETO_KEYS");
        let url_var = format!("{prefix}_PASETO_KEYS_URL");
        let issuer_var = format!("{prefix}_TOKEN_ISSUER");
        let audience_var = format!("{prefix}_TOKEN_AUDIENCE");
        let refresh_var = format!("{prefix}_PASETO_KEYS_REFRESH_SECS");

        let inline_keys_json = secret_from_lookup(&keys_var, &lookup)
            .map_err(|error| KeyLoadError::Config(error.to_string()))?;
        let keys_url = lookup(&url_var)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        if let Some(url) = &keys_url {
            validate_keys_url(url)?;
        }
        let issuer = lookup(&issuer_var)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| default_issuer.into());
        let audience = lookup(&audience_var)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| default_audience.into());
        let refresh_secs = match lookup(&refresh_var)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
        {
            Some(raw) => raw.parse::<u64>().map_err(|_| {
                KeyLoadError::Config(format!("{refresh_var} is not a valid number of seconds"))
            })?,
            None => DEFAULT_REFRESH_SECS,
        };

        Ok(Self {
            inline_keys_json,
            keys_url,
            issuer,
            audience,
            refresh_interval: (refresh_secs != 0).then(|| Duration::from_secs(refresh_secs)),
            allow_empty_keys: false,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
        })
    }

    /// Read `{prefix}_PASETO_*` and `{prefix}_TOKEN_*` variables from the process
    /// environment, failing closed on non-UTF-8 values.
    ///
    /// # Errors
    ///
    /// Returns [`KeyLoadError::Config`] on non-UTF-8 or invalid settings.
    pub fn from_env(
        prefix: &str,
        default_issuer: impl Into<String>,
        default_audience: impl Into<String>,
    ) -> Result<Self, KeyLoadError> {
        let vars = [
            format!("{prefix}_PASETO_KEYS"),
            format!("{prefix}_PASETO_KEYS_FILE"),
            format!("{prefix}_PASETO_KEYS_URL"),
            format!("{prefix}_TOKEN_ISSUER"),
            format!("{prefix}_TOKEN_AUDIENCE"),
            format!("{prefix}_PASETO_KEYS_REFRESH_SECS"),
        ];
        let mut values = std::collections::BTreeMap::new();
        for key in vars {
            if let Some(raw) = std::env::var_os(&key) {
                let text = raw
                    .into_string()
                    .map_err(|_| KeyLoadError::Config(format!("{key} is not valid UTF-8")))?;
                values.insert(key, text);
            }
        }
        Self::from_lookup(prefix, default_issuer, default_audience, |key| {
            values.get(key).cloned()
        })
    }

    /// Allow booting with an empty PASETO key set (for services verifying exclusively
    /// through registered external verifiers such as OIDC).
    #[must_use]
    pub const fn allow_empty_keys(mut self, allow: bool) -> Self {
        self.allow_empty_keys = allow;
        self
    }

    /// Safe-to-print `(KEY, VALUE)` summary of these settings for `service check`.
    ///
    /// Inline key JSON is always replaced with `<redacted>`; the remote URL has already
    /// been validated free of embedded credentials.
    #[must_use]
    pub fn redacted_settings(&self, prefix: &str) -> Vec<(String, String)> {
        vec![
            (
                format!("{prefix}_PASETO_KEYS"),
                if self.inline_keys_json.is_some() {
                    "[redacted]".to_string()
                } else {
                    "<unset>".to_string()
                },
            ),
            (
                format!("{prefix}_PASETO_KEYS_URL"),
                self.keys_url.as_deref().unwrap_or("<unset>").to_string(),
            ),
            (format!("{prefix}_TOKEN_ISSUER"), self.issuer.clone()),
            (format!("{prefix}_TOKEN_AUDIENCE"), self.audience.clone()),
            (
                format!("{prefix}_PASETO_KEYS_REFRESH_SECS"),
                self.refresh_interval.map_or(0, |d| d.as_secs()).to_string(),
            ),
            (
                format!("{prefix}_PASETO_ALLOW_EMPTY_KEYS"),
                self.allow_empty_keys.to_string(),
            ),
        ]
    }
}

fn validate_keys_url(raw: &str) -> Result<Url, KeyLoadError> {
    let parsed = Url::parse(raw)
        .map_err(|_| KeyLoadError::Config("PASETO keys URL could not be parsed".to_string()))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(KeyLoadError::Config(
            "PASETO keys URL must not contain credentials".to_string(),
        ));
    }
    if parsed.fragment().is_some() {
        return Err(KeyLoadError::Config(
            "PASETO keys URL must not contain a fragment".to_string(),
        ));
    }
    let ok = match parsed.scheme() {
        "https" => parsed.host().is_some(),
        "http" => match parsed.host() {
            Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            None => false,
        },
        _ => false,
    };
    if !ok {
        return Err(KeyLoadError::Config(
            "PASETO keys URL must use https (http is allowed only for loopback hosts)".to_string(),
        ));
    }
    Ok(parsed)
}

fn build_http_client(timeout: Duration) -> Result<reqwest::Client, KeyLoadError> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout)
        .build()
        .map_err(|error| KeyLoadError::Fetch(format!("could not build HTTP client: {error}")))
}

async fn fetch_verifier(
    client: &reqwest::Client,
    url: &str,
    issuer: &str,
    audience: &str,
    allow_empty_keys: bool,
) -> Result<Verifier, KeyLoadError> {
    let parsed = validate_keys_url(url)?;
    let mut response = client
        .get(parsed)
        .send()
        .await
        .map_err(|error| KeyLoadError::Fetch(format!("request failed: {error}")))?;
    if !response.status().is_success() {
        return Err(KeyLoadError::Fetch(format!(
            "keys endpoint returned HTTP {}",
            response.status().as_u16()
        )));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| KeyLoadError::Fetch(format!("failed reading keys response: {error}")))?
    {
        let next = body
            .len()
            .checked_add(chunk.len())
            .ok_or_else(|| KeyLoadError::Fetch("keys response exceeded size limit".to_string()))?;
        if next > MAX_KEY_SET_BYTES {
            return Err(KeyLoadError::Fetch(format!(
                "keys response exceeded {MAX_KEY_SET_BYTES} byte limit"
            )));
        }
        body.extend_from_slice(&chunk);
    }
    let value: Value = serde_json::from_slice(&body)
        .map_err(|error| KeyLoadError::InvalidKeys(format!("invalid JSON: {error}")))?;
    verifier_from_value(&value, issuer, audience, allow_empty_keys)
}

fn parse_inline(
    json_text: &str,
    issuer: &str,
    audience: &str,
    allow_empty_keys: bool,
) -> Result<Verifier, KeyLoadError> {
    let value: Value = serde_json::from_str(json_text)
        .map_err(|error| KeyLoadError::InvalidKeys(format!("invalid JSON: {error}")))?;
    verifier_from_value(&value, issuer, audience, allow_empty_keys)
}

fn verifier_from_value(
    value: &Value,
    issuer: &str,
    audience: &str,
    allow_empty_keys: bool,
) -> Result<Verifier, KeyLoadError> {
    let verifier = Verifier::from_paseto_keys_value(value, issuer, audience)
        .map_err(|error| KeyLoadError::InvalidKeys(error.to_string()))?;
    if !allow_empty_keys && verifier.key_count() == 0 {
        return Err(KeyLoadError::InvalidKeys(
            "PASETO key set contains no usable verification keys".to_string(),
        ));
    }
    Ok(verifier)
}

/// Load the initial [`ReloadableVerifier`] from `source`.
///
/// When `keys_url` is set, it is fetched first; if that fetch fails and
/// `inline_keys_json` is also set, the inline key set is used as a boot fallback with a
/// warning. If neither yields valid keys, this fails closed unless
/// [`KeySetSource::allow_empty_keys`] is `true`.
///
/// # Errors
///
/// Returns [`KeyLoadError`] when configuration, remote fetch, or key parsing fails.
pub async fn load_verifier(source: &KeySetSource) -> Result<Arc<ReloadableVerifier>, KeyLoadError> {
    if let Some(url) = &source.keys_url {
        let client = build_http_client(source.request_timeout)?;
        match fetch_verifier(
            &client,
            url,
            &source.issuer,
            &source.audience,
            source.allow_empty_keys,
        )
        .await
        {
            Ok(verifier) => return Ok(Arc::new(ReloadableVerifier::new(verifier))),
            Err(remote_err) => {
                if let Some(inline) = &source.inline_keys_json {
                    tracing::warn!(
                        error = %remote_err,
                        "paseto_keys_url_boot_failed_falling_back_to_inline"
                    );
                    let verifier = parse_inline(
                        inline,
                        &source.issuer,
                        &source.audience,
                        source.allow_empty_keys,
                    )?;
                    return Ok(Arc::new(ReloadableVerifier::new(verifier)));
                }
                return Err(remote_err);
            }
        }
    }
    if let Some(inline) = &source.inline_keys_json {
        let verifier = parse_inline(
            inline,
            &source.issuer,
            &source.audience,
            source.allow_empty_keys,
        )?;
        return Ok(Arc::new(ReloadableVerifier::new(verifier)));
    }
    if source.allow_empty_keys {
        let empty = Verifier::from_paseto_keys_value(
            &json!({ "keys": [] }),
            &source.issuer,
            &source.audience,
        )
        .map_err(|error| KeyLoadError::InvalidKeys(error.to_string()))?;
        return Ok(Arc::new(ReloadableVerifier::new(empty)));
    }
    Err(KeyLoadError::Config(
        "no PASETO keys or keys URL configured".to_string(),
    ))
}

/// Spawn a background task that refreshes `verifier` from `source.keys_url` every
/// `source.refresh_interval` until `shutdown` signals `true` (or its sender drops).
///
/// Returns `None` when `keys_url` is unset or `refresh_interval` is `None`. On fetch or
/// parse failures, the error is logged and the previous valid key set stays active.
#[must_use]
pub fn spawn_key_refresh(
    verifier: Arc<ReloadableVerifier>,
    source: KeySetSource,
    mut shutdown: watch::Receiver<bool>,
) -> Option<JoinHandle<()>> {
    let url = source.keys_url?;
    let interval = source.refresh_interval?;
    let client = match build_http_client(source.request_timeout) {
        Ok(client) => client,
        Err(error) => {
            tracing::error!(%error, "paseto_key_refresh_client_failed");
            return None;
        }
    };
    Some(tokio::spawn(async move {
        if *shutdown.borrow() {
            return;
        }
        loop {
            tokio::select! {
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        break;
                    }
                }
                () = tokio::time::sleep(interval) => {
                    match fetch_verifier(
                        &client,
                        &url,
                        &source.issuer,
                        &source.audience,
                        source.allow_empty_keys,
                    )
                    .await
                    {
                        Ok(fresh) => {
                            verifier.store(fresh);
                            tracing::debug!("paseto_keys_refreshed");
                        }
                        Err(error) => {
                            tracing::warn!(%error, "paseto_keys_refresh_failed");
                        }
                    }
                }
            }
        }
    }))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::{Json, Router, routing::get};
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use ed25519_dalek::SigningKey;
    use sha2::{Digest as _, Sha256};
    use tokio::net::TcpListener;

    use super::*;

    fn key_set_json(seed: &[u8; 32]) -> Value {
        let public = SigningKey::from_bytes(seed).verifying_key().to_bytes();
        let kid = URL_SAFE_NO_PAD.encode(Sha256::digest(public));
        json!({
            "keys": [{
                "kty": "OKP",
                "crv": "Ed25519",
                "use": "sig",
                "kid": kid,
                "x": URL_SAFE_NO_PAD.encode(public),
            }]
        })
    }

    #[test]
    fn key_set_source_validates_urls_files_and_refresh_secs() {
        let keys = key_set_json(&[1; 32]).to_string();
        let dir = std::env::temp_dir().join(format!("axa-paseto-keys-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("keys.json");
        std::fs::write(&file, &keys).unwrap();
        let path = file.to_str().unwrap().to_string();

        let from_file = KeySetSource::from_lookup("APP", "iss", "aud", |k| match k {
            "APP_PASETO_KEYS_FILE" => Some(path.clone()),
            "APP_PASETO_KEYS_REFRESH_SECS" => Some("0".to_string()),
            _ => None,
        })
        .unwrap();
        assert!(from_file.inline_keys_json.is_some());
        assert_eq!(from_file.refresh_interval, None);
        let dbg = format!("{from_file:?}");
        assert!(dbg.contains("KeySetSource"), "{dbg}");
        assert!(dbg.contains("has_inline_keys: true"), "{dbg}");
        assert!(!dbg.contains("Ed25519"), "{dbg}");

        let with_refresh = KeySetSource::from_lookup("APP", "iss", "aud", |k| {
            (k == "APP_PASETO_KEYS_REFRESH_SECS").then(|| "45".to_string())
        })
        .unwrap();
        assert_eq!(with_refresh.refresh_interval, Some(Duration::from_secs(45)));

        // Non-HTTPS non-loopback URL, credentials, and bad refresh interval fail closed.
        assert!(
            KeySetSource::from_lookup("APP", "iss", "aud", |k| {
                (k == "APP_PASETO_KEYS_URL").then(|| "http://auth.example.com/keys".to_string())
            })
            .is_err()
        );
        assert!(
            KeySetSource::from_lookup("APP", "iss", "aud", |k| {
                (k == "APP_PASETO_KEYS_URL")
                    .then(|| "https://u:secret@auth.example.com/keys".to_string())
            })
            .is_err()
        );
        assert!(
            KeySetSource::from_lookup("APP", "iss", "aud", |k| {
                (k == "APP_PASETO_KEYS_REFRESH_SECS").then(|| "abc".to_string())
            })
            .is_err()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn load_verifier_and_spawn_key_refresh_rotate_and_stop_on_shutdown() {
        // Fails closed when neither keys nor URL are set unless allow_empty_keys is true.
        let empty = KeySetSource::from_lookup("APP", "iss", "aud", |_| None).unwrap();
        assert!(load_verifier(&empty).await.is_err());
        assert!(
            load_verifier(&empty.clone().allow_empty_keys(true))
                .await
                .is_ok()
        );

        // Remote URL with rotation + clean shutdown.
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/keys",
            get(move || {
                let hits = Arc::clone(&hits_clone);
                async move {
                    let count = hits.fetch_add(1, Ordering::SeqCst);
                    let seed = if count == 0 { [11; 32] } else { [22; 32] };
                    Json(key_set_json(&seed))
                }
            }),
        );
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let mut source = KeySetSource::from_lookup("APP", "iss", "aud", |k| {
            (k == "APP_PASETO_KEYS_URL").then(|| format!("http://{addr}/keys"))
        })
        .unwrap();
        source.refresh_interval = Some(Duration::from_millis(25));

        let verifier = load_verifier(&source).await.unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        let (tx, rx) = watch::channel(false);
        let handle = spawn_key_refresh(Arc::clone(&verifier), source.clone(), rx).unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(hits.load(Ordering::SeqCst) >= 2);

        tx.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(2), handle)
            .await
            .unwrap()
            .unwrap();

        // Boot fallback to inline keys when remote URL is unreachable.
        server.abort();
        let fallback = KeySetSource {
            inline_keys_json: Some(key_set_json(&[33; 32]).to_string()),
            keys_url: Some("http://127.0.0.1:1/unreachable".to_string()),
            issuer: "iss".to_string(),
            audience: "aud".to_string(),
            refresh_interval: None,
            allow_empty_keys: false,
            request_timeout: Duration::from_millis(200),
        };
        assert!(load_verifier(&fallback).await.is_ok());

        let (tx_done, rx_done) = watch::channel(true);
        let already_stopped = spawn_key_refresh(Arc::clone(&verifier), source, rx_done).unwrap();
        already_stopped.await.unwrap();
        drop(tx_done);
    }

    #[tokio::test]
    async fn error_display_inline_only_and_bad_remote_responses() {
        assert!(
            KeyLoadError::Config("bad".into())
                .to_string()
                .contains("bad")
        );
        assert!(
            KeyLoadError::Fetch("net".into())
                .to_string()
                .contains("net")
        );
        assert!(
            KeyLoadError::InvalidKeys("json".into())
                .to_string()
                .contains("json")
        );
        let env_src = KeySetSource::from_env("AXA_UNSET_PASETO_TEST", "iss", "aud").unwrap();
        assert!(env_src.inline_keys_json.is_none());
        let inline_only = KeySetSource {
            inline_keys_json: Some(key_set_json(&[44; 32]).to_string()),
            keys_url: None,
            issuer: "iss".to_string(),
            audience: "aud".to_string(),
            refresh_interval: Some(Duration::from_secs(60)),
            allow_empty_keys: false,
            request_timeout: Duration::from_secs(5),
        };
        let v = load_verifier(&inline_only).await.unwrap();
        let (_tx_done, rx_done) = watch::channel(true);
        assert!(spawn_key_refresh(Arc::clone(&v), inline_only, rx_done).is_none());

        // Exact MAX_KEY_SET_BYTES succeeds; MAX_KEY_SET_BYTES + 1 and non-200 fail closed.
        let valid_base = key_set_json(&[45; 32]).to_string();
        let exact_body = format!(
            "{}{}",
            valid_base,
            " ".repeat(MAX_KEY_SET_BYTES - valid_base.len())
        );
        assert_eq!(exact_body.len(), MAX_KEY_SET_BYTES);
        let over_by_one = format!("{exact_body} ");
        assert_eq!(over_by_one.len(), MAX_KEY_SET_BYTES + 1);

        let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr2 = listener2.local_addr().unwrap();
        let app2 = Router::new()
            .route(
                "/500",
                get(|| async { axum::http::StatusCode::INTERNAL_SERVER_ERROR }),
            )
            .route(
                "/exact",
                get(move || {
                    let body = exact_body.clone();
                    async move { body }
                }),
            )
            .route(
                "/huge",
                get(move || {
                    let body = over_by_one.clone();
                    async move { body }
                }),
            );
        let server2 = tokio::spawn(async move {
            let _ = axum::serve(listener2, app2).await;
        });
        let exact_src = KeySetSource {
            inline_keys_json: None,
            keys_url: Some(format!("http://{addr2}/exact")),
            issuer: "iss".to_string(),
            audience: "aud".to_string(),
            refresh_interval: None,
            allow_empty_keys: false,
            request_timeout: Duration::from_secs(5),
        };
        assert!(
            load_verifier(&exact_src).await.is_ok(),
            "exact 1 MiB body must pass"
        );
        for path in ["500", "huge"] {
            let bad = KeySetSource {
                inline_keys_json: None,
                keys_url: Some(format!("http://{addr2}/{path}")),
                issuer: "iss".to_string(),
                audience: "aud".to_string(),
                refresh_interval: None,
                allow_empty_keys: false,
                request_timeout: Duration::from_secs(5),
            };
            assert!(load_verifier(&bad).await.is_err(), "{path}");
        }
        server2.abort();
    }

    #[tokio::test]
    async fn url_validation_invalid_json_and_refresh_error_recovery() {
        // Custom issuer/audience, refresh_secs = 0, invalid refresh_secs, and URL edge cases.
        let custom = KeySetSource::from_lookup("APP", "def-iss", "def-aud", |k| match k {
            "APP_PASETO_KEYS_URL" => Some("http://[::1]:8080/keys".to_string()),
            "APP_TOKEN_ISSUER" => Some("custom-iss".to_string()),
            "APP_TOKEN_AUDIENCE" => Some("custom-aud".to_string()),
            "APP_PASETO_KEYS_REFRESH_SECS" => Some("0".to_string()),
            _ => None,
        })
        .unwrap();
        assert_eq!(custom.issuer, "custom-iss");
        assert_eq!(custom.audience, "custom-aud");
        assert!(custom.refresh_interval.is_none());

        assert!(
            KeySetSource::from_lookup("APP", "iss", "aud", |k| {
                (k == "APP_PASETO_KEYS_REFRESH_SECS").then(|| "nope".to_string())
            })
            .is_err()
        );
        for bad_url in [
            "not-a-url",
            "ftp://keys.example.org/paseto",
            "https://u:p@keys.example.org/paseto",
            "https://user-only@keys.example.org/paseto",
            "https://:pass-only@keys.example.org/paseto",
            "https://keys.example.org/paseto#frag",
        ] {
            assert!(validate_keys_url(bad_url).is_err(), "{bad_url}");
        }
        assert!(validate_keys_url("https://keys.example.org/paseto").is_ok());
        assert!(validate_keys_url("http://localhost:8080/paseto").is_ok());

        // Remote invalid JSON, invalid PASETO key set, and invalid inline JSON all fail closed.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/badjson", get(|| async { "{not-json" }))
            .route("/badkeys", get(|| async { r#"{"keys":[{"kid":"x"}]}"# }));
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        for path in ["badjson", "badkeys"] {
            let src = KeySetSource {
                inline_keys_json: None,
                keys_url: Some(format!("http://{addr}/{path}")),
                issuer: "iss".to_string(),
                audience: "aud".to_string(),
                refresh_interval: None,
                allow_empty_keys: false,
                request_timeout: Duration::from_secs(5),
            };
            assert!(load_verifier(&src).await.is_err(), "{path}");
        }
        let bad_inline = KeySetSource {
            inline_keys_json: Some("{bad".to_string()),
            keys_url: None,
            issuer: "iss".to_string(),
            audience: "aud".to_string(),
            refresh_interval: None,
            allow_empty_keys: false,
            request_timeout: Duration::from_secs(5),
        };
        assert!(load_verifier(&bad_inline).await.is_err());

        // Background refresh logs transient errors and exits cleanly when sender drops.
        let initial = KeySetSource {
            inline_keys_json: Some(key_set_json(&[55; 32]).to_string()),
            keys_url: None,
            issuer: "iss".to_string(),
            audience: "aud".to_string(),
            refresh_interval: None,
            allow_empty_keys: false,
            request_timeout: Duration::from_secs(5),
        };
        let verifier = load_verifier(&initial).await.unwrap();
        let failing_refresh = KeySetSource {
            inline_keys_json: None,
            keys_url: Some(format!("http://{addr}/badjson")),
            issuer: "iss".to_string(),
            audience: "aud".to_string(),
            refresh_interval: Some(Duration::from_millis(20)),
            allow_empty_keys: false,
            request_timeout: Duration::from_secs(2),
        };
        let (tx, rx) = watch::channel(false);
        let handle = spawn_key_refresh(verifier, failing_refresh, rx).unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;
        drop(tx);
        tokio::time::timeout(Duration::from_secs(2), handle)
            .await
            .unwrap()
            .unwrap();
        server.abort();
    }

    #[test]
    fn redacted_settings_hides_inline_key_material_and_reports_urls() {
        let src = KeySetSource {
            inline_keys_json: Some(r#"{"keys":[{"kid":"k1","public_key":"secret-blob"}]}"#.into()),
            keys_url: Some("https://auth.example.org/paseto/keys".into()),
            issuer: "auth".into(),
            audience: "svc".into(),
            refresh_interval: Some(Duration::from_mins(15)),
            allow_empty_keys: true,
            request_timeout: Duration::from_secs(5),
        };
        let summary = src.redacted_settings("ESM");
        assert!(summary.contains(&("ESM_PASETO_KEYS".into(), "[redacted]".into())));
        assert!(summary.contains(&(
            "ESM_PASETO_KEYS_URL".into(),
            "https://auth.example.org/paseto/keys".into()
        )));
        assert!(summary.contains(&("ESM_TOKEN_ISSUER".into(), "auth".into())));
        assert!(summary.contains(&("ESM_TOKEN_AUDIENCE".into(), "svc".into())));
        assert!(summary.contains(&("ESM_PASETO_KEYS_REFRESH_SECS".into(), "900".into())));
        assert!(summary.contains(&("ESM_PASETO_ALLOW_EMPTY_KEYS".into(), "true".into())));
        for (_, v) in &summary {
            assert!(!v.contains("secret-blob"), "leaked inline keys: {v}");
        }

        let unset = KeySetSource {
            inline_keys_json: None,
            keys_url: None,
            refresh_interval: None,
            ..src
        };
        let unset_summary = unset.redacted_settings("ESM");
        assert!(unset_summary.contains(&("ESM_PASETO_KEYS".into(), "<unset>".into())));
        assert!(unset_summary.contains(&("ESM_PASETO_KEYS_URL".into(), "<unset>".into())));
        assert!(unset_summary.contains(&("ESM_PASETO_KEYS_REFRESH_SECS".into(), "0".into())));
    }
}
