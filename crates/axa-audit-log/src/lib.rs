//! Tamper-evident hash-chained and optionally MAC-keyed append-only Postgres audit log.
//!
//! Every entry commits in the caller's own transaction (P-9), per-scope writers
//! serialize with a transaction-local advisory lock, database triggers refuse `UPDATE`,
//! `DELETE`, and `TRUNCATE` (P-7), and each row chains its SHA-256 digest (and optional keyed
//! HKDF-SHA256 / HMAC-SHA256 tag) to the previous entry's hash.
//!
//! With a key ring, a report is `verified` only if every row carries a MAC that the
//! ring checks. For a log whose first rows predate the key, say where the MACs begin
//! with [`AuditLog::with_macs_required_from`].
//!
//! To detect tail truncation or full-table replacement by a database administrator,
//! publish periodic [`ChainHead`] checkpoints to an external append-only store and pass
//! them to [`AuditLog::verify_scope`].

use std::{
    collections::BTreeMap,
    fmt,
    time::{SystemTime, UNIX_EPOCH},
};

use axa_environment::secret_from_lookup;
use axa_postgres_sqlx::quote_identifier;
use hkdf::Hkdf;
use hmac::{Hmac, KeyInit as _, Mac as _};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use sqlx::{AssertSqlSafe, PgConnection, PgPool, Row as _};
use thiserror::Error;
use zeroize::Zeroize as _;

/// Default table name created and read by [`AuditLog`].
pub const DEFAULT_TABLE: &str = "axa_audit_log";

/// Version tag embedded in every canonical pre-image.
pub const PREIMAGE_VERSION: &str = "a1";

/// Keyed-MAC scheme prefix embedded in every MAC tag (`"d1.<key_id>:<hex>"`).
pub const MAC_SCHEME: &str = "d1";

/// Minimum length in bytes for any MAC key material.
pub const MIN_KEY_BYTES: usize = 32;

/// `prev_hash` recorded on the first entry (`seq = 1`) of a scope.
pub const GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// Explicit integrity boundary reported alongside every [`VerificationReport`].
pub const VERIFICATION_CAVEAT: &str = "Hash chaining detects edits, mid-chain deletions, and reordering. Detecting chain rewrites by a database administrator requires a keyed MAC ring held outside the database, and detecting tail truncation requires comparing against an external witness checkpoint.";

/// Fixed advisory-lock domain salt (`"axa_aud"` in ASCII).
const ADVISORY_LOCK_SALT: i64 = 0x6178_615f_6175_6400;

/// Keyset page size used by [`AuditLog::verify_scope`] and [`AuditLog::verify_since`]
/// so verification runs in bounded O(1) memory regardless of scope length.
const VERIFY_PAGE_SIZE: i64 = 1024;

/// Errors returned by [`AuditLog`] and [`MacKeyRing`].
#[derive(Debug, Error)]
pub enum AuditError {
    /// Invalid table/schema name, entry field, key material, or configuration.
    #[error("audit log configuration or input error: {0}")]
    Invalid(String),
    /// Database query or schema setup failed.
    #[error("audit log database error: {0}")]
    Database(#[from] sqlx::Error),
}

/// Zeroizing wrapper holding one raw MAC key.
#[derive(Clone)]
struct SecretKeyBytes(Vec<u8>);

impl Drop for SecretKeyBytes {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl fmt::Debug for SecretKeyBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

fn validate_key_id(id: &str) -> Result<String, AuditError> {
    let trimmed = id.trim();
    let valid = !trimmed.is_empty()
        && trimmed.len() <= 32
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
    if !valid {
        return Err(AuditError::Invalid(
            "MAC key id must be 1..=32 ASCII lower-case letters, digits, '_' or '-'".to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

fn validate_key_bytes(bytes: &[u8]) -> Result<(), AuditError> {
    if bytes.len() < MIN_KEY_BYTES {
        return Err(AuditError::Invalid(format!(
            "MAC key must be at least {MIN_KEY_BYTES} bytes"
        )));
    }
    if let Some(&first) = bytes.first()
        && bytes.iter().all(|&b| b == first)
    {
        return Err(AuditError::Invalid(
            "MAC key must not consist of a single repeated byte".to_string(),
        ));
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        let lower = text.trim().to_ascii_lowercase();
        if [
            "changeme",
            "placeholder",
            "example",
            "replace-me",
            "insecure",
        ]
        .iter()
        .any(|bad| lower.contains(bad))
        {
            return Err(AuditError::Invalid(
                "MAC key looks like a placeholder value".to_string(),
            ));
        }
    }
    Ok(())
}

/// Domain-separated HKDF-SHA256 / HMAC-SHA256 key ring supporting active and retired
/// keys for zero-downtime key rotation.
///
/// Key material is zeroized on drop and never printed by [`fmt::Debug`].
#[derive(Clone)]
pub struct MacKeyRing {
    domain: String,
    active_id: String,
    keys: BTreeMap<String, SecretKeyBytes>,
}

impl fmt::Debug for MacKeyRing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MacKeyRing")
            .field("domain", &self.domain)
            .field("active_id", &self.active_id)
            .field("key_count", &self.keys.len())
            .finish_non_exhaustive()
    }
}

impl MacKeyRing {
    /// Create a key ring for `domain` with one active signing key.
    ///
    /// # Errors
    ///
    /// Returns [`AuditError::Invalid`] when `domain` is blank, `active_id` is invalid,
    /// or `active_key` is shorter than [`MIN_KEY_BYTES`] or looks like a placeholder.
    pub fn new(
        domain: impl Into<String>,
        active_id: impl Into<String>,
        active_key: impl AsRef<[u8]>,
    ) -> Result<Self, AuditError> {
        let domain = domain.into().trim().to_string();
        if domain.is_empty() {
            return Err(AuditError::Invalid(
                "MAC domain separator must not be empty".to_string(),
            ));
        }
        let active_id = validate_key_id(&active_id.into())?;
        let key_bytes = active_key.as_ref();
        validate_key_bytes(key_bytes)?;
        let mut keys = BTreeMap::new();
        keys.insert(active_id.clone(), SecretKeyBytes(key_bytes.to_vec()));
        Ok(Self {
            domain,
            active_id,
            keys,
        })
    }

    /// Add a retired verification-only key for reading entries signed before rotation.
    ///
    /// # Errors
    ///
    /// Returns [`AuditError::Invalid`] on an invalid or duplicate key id, or weak key
    /// material.
    pub fn with_retired(
        mut self,
        key_id: impl Into<String>,
        key_bytes: impl AsRef<[u8]>,
    ) -> Result<Self, AuditError> {
        let key_id = validate_key_id(&key_id.into())?;
        if self.keys.contains_key(&key_id) {
            return Err(AuditError::Invalid(format!(
                "duplicate MAC key id: {key_id}"
            )));
        }
        validate_key_bytes(key_bytes.as_ref())?;
        self.keys
            .insert(key_id, SecretKeyBytes(key_bytes.as_ref().to_vec()));
        Ok(self)
    }

    /// Load an optional [`MacKeyRing`] from `{prefix}_AUDIT_MAC_KEY` (or `_FILE`),
    /// `{prefix}_AUDIT_MAC_KEY_ID` (default `"k1"`), and optional
    /// `{prefix}_AUDIT_MAC_RETIRED_KEYS` (or `_FILE`, comma-separated `id:key` pairs).
    ///
    /// Returns `Ok(None)` when `{prefix}_AUDIT_MAC_KEY` is unset and no retired keys are
    /// configured. Fails closed if retired keys are set without an active key or any key
    /// is invalid.
    ///
    /// # Errors
    ///
    /// Returns [`AuditError::Invalid`] on partial, unreadable, or weak key settings.
    pub fn from_lookup(
        prefix: &str,
        domain: impl Into<String>,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Result<Option<Self>, AuditError> {
        let key_var = format!("{prefix}_AUDIT_MAC_KEY");
        let id_var = format!("{prefix}_AUDIT_MAC_KEY_ID");
        let retired_var = format!("{prefix}_AUDIT_MAC_RETIRED_KEYS");

        let active_key = secret_from_lookup(&key_var, &lookup)
            .map_err(|error| AuditError::Invalid(error.to_string()))?;
        let retired_raw = secret_from_lookup(&retired_var, &lookup)
            .map_err(|error| AuditError::Invalid(error.to_string()))?;

        let Some(active_key) = active_key else {
            if retired_raw.is_some() {
                return Err(AuditError::Invalid(format!(
                    "{key_var} is required when {retired_var} is set"
                )));
            }
            return Ok(None);
        };

        let active_id = lookup(&id_var)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "k1".to_string());

        let mut ring = Self::new(domain, active_id, active_key.as_bytes())?;
        if let Some(retired) = retired_raw {
            for pair in retired.split(',').map(str::trim).filter(|p| !p.is_empty()) {
                let (id, secret) = pair.split_once(':').ok_or_else(|| {
                    AuditError::Invalid(format!("{retired_var} entries must have id:secret format"))
                })?;
                ring = ring.with_retired(id, secret.as_bytes())?;
            }
        }
        Ok(Some(ring))
    }

    /// Safe-to-print `(KEY, VALUE)` summary of this key ring for `service check`.
    ///
    /// Never reveals key material: reports domain, active key id, redacted active key,
    /// and the count of retired verification keys.
    #[must_use]
    pub fn redacted_settings(&self, prefix: &str) -> Vec<(String, String)> {
        vec![
            (format!("{prefix}_AUDIT_MAC_DOMAIN"), self.domain.clone()),
            (format!("{prefix}_AUDIT_MAC_KEY_ID"), self.active_id.clone()),
            (format!("{prefix}_AUDIT_MAC_KEY"), "[redacted]".to_string()),
            (
                format!("{prefix}_AUDIT_MAC_RETIRED_KEY_COUNT"),
                self.keys.len().checked_sub(1).unwrap_or(0).to_string(),
            ),
        ]
    }

    fn derive_subkey(&self, key_id: &str) -> Option<[u8; 32]> {
        let master = self.keys.get(key_id)?;
        let hk = Hkdf::<Sha256>::new(Some(b"axa-audit-log-hkdf-v1"), &master.0);
        let info = format!("{MAC_SCHEME}:{}:{key_id}", self.domain);
        let mut okm = [0_u8; 32];
        hk.expand(info.as_bytes(), &mut okm).ok()?;
        Some(okm)
    }

    /// Compute `"d1.<active_id>:<hex>"` over `preimage`.
    ///
    /// # Errors
    ///
    /// Returns [`AuditError::Invalid`] if the derived subkey cannot be initialized.
    pub fn sign(&self, preimage: &[u8]) -> Result<String, AuditError> {
        let mut subkey = self
            .derive_subkey(&self.active_id)
            .ok_or_else(|| AuditError::Invalid("failed to derive active MAC subkey".to_string()))?;
        let mut mac = Hmac::<Sha256>::new_from_slice(&subkey)
            .map_err(|_| AuditError::Invalid("failed to initialize HMAC".to_string()))?;
        subkey.zeroize();
        mac.update(preimage);
        let tag = mac.finalize().into_bytes();
        Ok(format!(
            "{MAC_SCHEME}.{}:{}",
            self.active_id,
            hex_encode(&tag)
        ))
    }

    /// Verify a stored MAC tag against `preimage` in constant time.
    #[must_use]
    pub fn verify(&self, preimage: &[u8], tag: &str) -> MacCheck {
        let Some((header, hex_tag)) = tag.split_once(':') else {
            return MacCheck::Unverifiable;
        };
        let Some((scheme, key_id)) = header.split_once('.') else {
            return MacCheck::Unverifiable;
        };
        if scheme != MAC_SCHEME {
            return MacCheck::Unverifiable;
        }
        let Some(expected) = hex_decode_32(hex_tag) else {
            return MacCheck::Unverifiable;
        };
        let Some(mut subkey) = self.derive_subkey(key_id) else {
            return MacCheck::Unverifiable;
        };
        let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(&subkey) else {
            subkey.zeroize();
            return MacCheck::Unverifiable;
        };
        subkey.zeroize();
        mac.update(preimage);
        if mac.verify_slice(&expected).is_ok() {
            MacCheck::Valid
        } else {
            MacCheck::Mismatch
        }
    }
}

/// Result of checking one row's keyed MAC tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacCheck {
    /// Tag verified against a known active or retired key.
    Valid,
    /// Key was known, but the computed MAC did not match (tampered row or wrong key).
    Mismatch,
    /// Tag used an unknown scheme/key id, was malformed, or no key ring was configured.
    Unverifiable,
}

/// Input to [`AuditLog::append`].
#[derive(Debug, Clone)]
pub struct NewEntry<'a> {
    /// Partition key for independent chains (e.g. tenant id, or `"default"`).
    pub scope: &'a str,
    /// Identifier of the acting principal (e.g. subject id or `"system"`).
    pub actor: &'a str,
    /// Action performed (e.g. `"incident.close"`).
    pub action: &'a str,
    /// Subject identifier affected (e.g. `"incident/42"`).
    pub subject: &'a str,
    /// Structured event detail serialized canonically before hashing.
    pub detail: &'a Value,
    /// Optional explicit UTC timestamp in microseconds since the Unix epoch; defaults to
    /// the current wall clock when `None`.
    pub at_micros: Option<i64>,
}

/// Chain head returned by [`AuditLog::append`] and [`AuditLog::verify_scope`].
///
/// Publish periodic `ChainHead` checkpoints to external append-only storage and pass
/// them back to [`AuditLog::verify_scope`] to detect tail truncation or table rewrites.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChainHead {
    /// Scope this head belongs to.
    pub scope: String,
    /// Monotonic sequence number (`1, 2, ...`).
    pub seq: i64,
    /// Hex-encoded SHA-256 chain hash at `seq`.
    pub hash: String,
    /// Keyed MAC tag at `seq`, if a [`MacKeyRing`] was configured when appended.
    pub mac: Option<String>,
}

/// Structured outcome of [`AuditLog::verify_scope`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationReport {
    /// Scope verified.
    pub scope: String,
    /// Total rows inspected.
    pub entries_checked: u64,
    /// Latest chain head observed, if any rows exist.
    pub head: Option<ChainHead>,
    /// Sequence numbers where `seq` continuity or `prev_hash` linkage broke.
    pub chain_breaks: Vec<i64>,
    /// Sequence numbers whose recomputed SHA-256 hash did not match the stored `hash`.
    pub hash_mismatches: Vec<i64>,
    /// Count of rows with a valid keyed MAC.
    pub mac_valid: u64,
    /// Count of rows stored with no keyed MAC (`NULL`).
    pub mac_absent: u64,
    /// Count of rows whose MAC could not be verified (unknown key/scheme, malformed, or no ring).
    pub mac_unverifiable: u64,
    /// Sequence numbers whose keyed MAC failed verification against a known key.
    pub mac_mismatches: Vec<i64>,
    /// Whether the supplied external witness checkpoint (if any) matched the stored chain.
    pub checkpoint_matched: bool,
    /// `true` iff no chain breaks, no hash mismatches, no MAC mismatches, any supplied
    /// checkpoint matched, and every row that requires a MAC had a valid one. With a
    /// key ring every row requires one, unless
    /// [`AuditLog::with_macs_required_from`] says where they begin.
    pub verified: bool,
    /// Explicit statement of the verification boundary ([`VERIFICATION_CAVEAT`]).
    pub caveat: String,
}

/// Deterministically serialize `value` as canonical JSON with recursively sorted object
/// keys, independent of `serde_json`'s `preserve_order` feature.
#[must_use]
pub fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    write_canonical(value, &mut out);
    out
}

fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
            if let Ok(encoded) = serde_json::to_string(value) {
                out.push_str(&encoded);
            }
        }
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut entries: Vec<(&str, &Value)> =
                map.iter().map(|(k, v)| (k.as_str(), v)).collect();
            entries.sort_unstable_by(|a, b| a.0.cmp(b.0));
            out.push('{');
            for (index, (key, val)) in entries.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                if let Ok(encoded_key) = serde_json::to_string(key) {
                    out.push_str(&encoded_key);
                }
                out.push(':');
                write_canonical(val, out);
            }
            out.push('}');
        }
    }
}

/// All fields that enter an audit entry's canonical pre-image.
#[derive(Debug, Clone, Copy)]
pub struct EntryFields<'a> {
    /// Partition scope (e.g. tenant id or `"default"`).
    pub scope: &'a str,
    /// Monotonic sequence number within `scope`.
    pub seq: i64,
    /// UTC timestamp in microseconds since the Unix epoch.
    pub at_micros: i64,
    /// Stored hash of the preceding entry (or [`GENESIS_HASH`] for `seq == 1`).
    pub prev_hash: &'a str,
    /// Acting principal identifier.
    pub actor: &'a str,
    /// Action performed.
    pub action: &'a str,
    /// Affected subject identifier.
    pub subject: &'a str,
    /// Canonical JSON representation of the structured event detail.
    pub canonical_detail_json: &'a str,
}

/// Build the versioned canonical pre-image bytes for one audit entry.
///
/// Using a JSON array (`["a1", scope, seq, at_micros, prev_hash, actor, action, subject, <detail>]`)
/// prevents field-boundary injection regardless of control characters in any string field.
#[must_use]
pub fn canonical_preimage(entry: &EntryFields<'_>) -> Vec<u8> {
    let mut out = String::new();
    out.push('[');
    for item in [PREIMAGE_VERSION, entry.scope] {
        if let Ok(encoded) = serde_json::to_string(item) {
            out.push_str(&encoded);
        }
        out.push(',');
    }
    out.push_str(&entry.seq.to_string());
    out.push(',');
    out.push_str(&entry.at_micros.to_string());
    out.push(',');
    for item in [entry.prev_hash, entry.actor, entry.action, entry.subject] {
        if let Ok(encoded) = serde_json::to_string(item) {
            out.push_str(&encoded);
        }
        out.push(',');
    }
    out.push_str(entry.canonical_detail_json);
    out.push(']');
    out.into_bytes()
}

/// Compute the lowercase hex SHA-256 digest of `preimage`.
#[must_use]
pub fn hash_preimage(preimage: &[u8]) -> String {
    let digest = Sha256::digest(preimage);
    hex_encode(&digest)
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len().checked_mul(2).unwrap_or(bytes.len()));
    for &byte in bytes {
        let hi = usize::from(byte >> 4_u8);
        let lo = usize::from(byte & 0x0f_u8);
        if let (Some(&h), Some(&l)) = (HEX.get(hi), HEX.get(lo)) {
            out.push(char::from(h));
            out.push(char::from(l));
        }
    }
    out
}

fn hex_decode_32(hex: &str) -> Option<[u8; 32]> {
    let bytes = hex.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let mut out = [0_u8; 32];
    for (idx, slot) in out.iter_mut().enumerate() {
        let hi = bytes.get(idx.checked_mul(2)?)?;
        let lo = bytes.get(idx.checked_mul(2)?.checked_add(1)?)?;
        let hi_val = hex_nibble(*hi)?;
        let lo_val = hex_nibble(*lo)?;
        *slot = (hi_val << 4_u8) | lo_val;
    }
    Some(out)
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => byte.checked_sub(b'0'),
        b'a'..=b'f' => byte.checked_sub(b'a').and_then(|v| v.checked_add(10)),
        b'A'..=b'F' => byte.checked_sub(b'A').and_then(|v| v.checked_add(10)),
        _ => None,
    }
}

fn now_micros() -> Result<i64, AuditError> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| AuditError::Invalid("system clock precedes Unix epoch".to_string()))?;
    i64::try_from(elapsed.as_micros())
        .map_err(|_| AuditError::Invalid("timestamp exceeds i64 microseconds".to_string()))
}

/// Handle for appending to and verifying a Postgres hash-chained audit log table.
#[derive(Debug, Clone)]
pub struct AuditLog {
    schema: Option<String>,
    table: String,
    mac_keys: Option<MacKeyRing>,
    macs_required_from: Option<i64>,
}

impl AuditLog {
    /// Handle targeting the default [`DEFAULT_TABLE`] (`axa_audit_log`) in the current
    /// search path, with SHA-256 chaining only (attach a key ring with
    /// [`AuditLog::with_mac_keys`] to also sign every row with HKDF/HMAC-SHA256).
    #[must_use]
    pub fn new() -> Self {
        Self {
            schema: None,
            table: DEFAULT_TABLE.to_string(),
            mac_keys: None,
            macs_required_from: None,
        }
    }

    /// Target a custom table name (validated by [`quote_identifier`]).
    ///
    /// # Errors
    ///
    /// Returns [`AuditError::Invalid`] if `table` is not a plain lower-case identifier.
    pub fn in_table(mut self, table: impl Into<String>) -> Result<Self, AuditError> {
        let table = table.into();
        if quote_identifier(&table).is_none() || table.len() > 50 {
            return Err(AuditError::Invalid(format!(
                "invalid audit table name: {table}"
            )));
        }
        self.table = table;
        Ok(self)
    }

    /// Target a named Postgres schema (validated by [`quote_identifier`]).
    ///
    /// # Errors
    ///
    /// Returns [`AuditError::Invalid`] if `schema` is not a plain lower-case identifier.
    pub fn in_schema(mut self, schema: impl Into<String>) -> Result<Self, AuditError> {
        let schema = schema.into();
        if quote_identifier(&schema).is_none() || schema.len() > 50 {
            return Err(AuditError::Invalid(format!(
                "invalid audit schema name: {schema}"
            )));
        }
        self.schema = Some(schema);
        Ok(self)
    }

    /// Attach a [`MacKeyRing`] so every appended entry carries a keyed MAC and
    /// [`AuditLog::verify_scope`] verifies stored MAC tags across active and retired keys.
    #[must_use]
    pub fn with_mac_keys(mut self, keys: MacKeyRing) -> Self {
        self.mac_keys = Some(keys);
        self
    }

    /// Require a valid MAC only from sequence number `seq` on, for a log whose earlier
    /// rows were written before it had a key.
    ///
    /// Without this, a log with a key ring requires one on every row. A row before
    /// `seq` may have no MAC, or one the ring cannot check. A MAC that does not match a
    /// key the ring holds fails wherever it is. The number counts within a scope, so a
    /// service whose scopes began signing at different points verifies each with its own
    /// clone of the log. Take it from a record kept outside the database: a `seq` past
    /// the end of a scope asks for no MAC at all. Without a key ring, no row from
    /// `seq` on can be checked, so none verifies.
    #[must_use]
    pub fn with_macs_required_from(mut self, seq: i64) -> Self {
        self.macs_required_from = Some(seq);
        self
    }

    fn accumulator(
        &self,
        scope: &str,
        expected_seq: i64,
        expected_prev: &str,
        checkpoint_matched: bool,
    ) -> VerifyAccumulator {
        let mut acc =
            VerifyAccumulator::new(scope, expected_seq, expected_prev, checkpoint_matched);
        acc.macs_required_from = self
            .macs_required_from
            .or_else(|| self.mac_keys.as_ref().map(|_| 1));
        acc
    }

    fn qualified_table(&self) -> Result<String, AuditError> {
        let quoted_table = quote_identifier(&self.table)
            .ok_or_else(|| AuditError::Invalid(format!("invalid table: {}", self.table)))?;
        match &self.schema {
            Some(schema) => {
                let quoted_schema = quote_identifier(schema)
                    .ok_or_else(|| AuditError::Invalid(format!("invalid schema: {schema}")))?;
                Ok(format!("{quoted_schema}.{quoted_table}"))
            }
            None => Ok(quoted_table),
        }
    }

    fn guard_fn_name(&self) -> Result<String, AuditError> {
        let raw = format!("{}_append_only", self.table);
        let quoted_fn = quote_identifier(&raw)
            .ok_or_else(|| AuditError::Invalid(format!("invalid function name: {raw}")))?;
        match &self.schema {
            Some(schema) => {
                let quoted_schema = quote_identifier(schema)
                    .ok_or_else(|| AuditError::Invalid(format!("invalid schema: {schema}")))?;
                Ok(format!("{quoted_schema}.{quoted_fn}"))
            }
            None => Ok(quoted_fn),
        }
    }

    fn trigger_name(&self, suffix: &str) -> Result<String, AuditError> {
        let raw = format!("{}_{suffix}", self.table);
        quote_identifier(&raw)
            .ok_or_else(|| AuditError::Invalid(format!("invalid trigger name: {raw}")))
    }

    /// Create the audit table and its append-only `BEFORE UPDATE OR DELETE` and
    /// `BEFORE TRUNCATE` triggers atomically inside one advisory-locked transaction
    /// (idempotent).
    ///
    /// Both triggers are `ENABLE ALWAYS`, so they refuse under
    /// `session_replication_role = replica` too. Call this as the table's owner.
    ///
    /// Serializing DDL under a transaction-local advisory lock and installing the guard
    /// with `CREATE OR REPLACE TRIGGER` and `SET search_path = pg_catalog` eliminates
    /// both multi-replica boot races (`XX000`) and any rolling-deploy window without
    /// append-only trigger enforcement.
    ///
    /// # Errors
    ///
    /// Returns [`AuditError::Database`] if DDL fails.
    pub async fn setup(&self, pool: &PgPool) -> Result<(), AuditError> {
        let table = self.qualified_table()?;
        let guard_fn = self.guard_fn_name()?;
        let trigger = self.trigger_name("no_mutate")?;
        let truncate_trigger = self.trigger_name("no_truncate")?;

        let mut tx = pool.begin().await?;
        let ddl_lock = format!("ddl:{table}");
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, $2))")
            .bind(&ddl_lock)
            .bind(ADVISORY_LOCK_SALT)
            .execute(&mut *tx)
            .await?;

        let create_table = format!(
            "CREATE TABLE IF NOT EXISTS {table} (
                scope TEXT NOT NULL,
                seq BIGINT NOT NULL CHECK (seq > 0),
                at_micros BIGINT NOT NULL,
                actor TEXT NOT NULL,
                action TEXT NOT NULL,
                subject TEXT NOT NULL,
                detail_json TEXT NOT NULL,
                prev_hash TEXT NOT NULL,
                hash TEXT NOT NULL,
                mac TEXT NULL,
                PRIMARY KEY (scope, seq)
            )"
        );
        sqlx::query(AssertSqlSafe(create_table))
            .execute(&mut *tx)
            .await?;

        let create_fn = format!(
            "CREATE OR REPLACE FUNCTION {guard_fn}() RETURNS TRIGGER
             LANGUAGE plpgsql
             SET search_path = pg_catalog
             AS $$
             BEGIN
                 RAISE EXCEPTION 'audit log is append-only' USING ERRCODE = '23001';
             END;
             $$"
        );
        sqlx::query(AssertSqlSafe(create_fn))
            .execute(&mut *tx)
            .await?;

        let create_trigger = format!(
            "CREATE OR REPLACE TRIGGER {trigger}
             BEFORE UPDATE OR DELETE ON {table}
             FOR EACH ROW EXECUTE FUNCTION {guard_fn}()"
        );
        sqlx::query(AssertSqlSafe(create_trigger))
            .execute(&mut *tx)
            .await?;

        let create_truncate_trigger = format!(
            "CREATE OR REPLACE TRIGGER {truncate_trigger}
             BEFORE TRUNCATE ON {table}
             FOR EACH STATEMENT EXECUTE FUNCTION {guard_fn}()"
        );
        sqlx::query(AssertSqlSafe(create_truncate_trigger))
            .execute(&mut *tx)
            .await?;

        let enable_always = format!(
            "ALTER TABLE {table}
             ENABLE ALWAYS TRIGGER {trigger},
             ENABLE ALWAYS TRIGGER {truncate_trigger}"
        );
        sqlx::query(AssertSqlSafe(enable_always))
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Append `entry` inside the caller's open transaction (`conn`), serializing writers
    /// per scope with a transaction-local advisory lock (P-9).
    ///
    /// # Errors
    ///
    /// Returns [`AuditError::Invalid`] if required text fields are blank or sequence
    /// overflows `i64::MAX`, or [`AuditError::Database`] on SQL failure.
    pub async fn append(
        &self,
        conn: &mut PgConnection,
        entry: &NewEntry<'_>,
    ) -> Result<ChainHead, AuditError> {
        let scope = entry.scope.trim();
        let actor = entry.actor.trim();
        let action = entry.action.trim();
        let subject = entry.subject.trim();
        if scope.is_empty() || actor.is_empty() || action.is_empty() || subject.is_empty() {
            return Err(AuditError::Invalid(
                "scope, actor, action, and subject must all be non-empty".to_string(),
            ));
        }
        let table = self.qualified_table()?;
        let lock_key = format!("{table}:{scope}");
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, $2))")
            .bind(&lock_key)
            .bind(ADVISORY_LOCK_SALT)
            .execute(&mut *conn)
            .await?;

        let head_sql =
            format!("SELECT seq, hash FROM {table} WHERE scope = $1 ORDER BY seq DESC LIMIT 1");
        let head = sqlx::query(AssertSqlSafe(head_sql))
            .bind(scope)
            .fetch_optional(&mut *conn)
            .await?;

        let (seq, prev_hash) = match head {
            Some(row) => {
                let last_seq: i64 = row.try_get("seq")?;
                let next_seq = last_seq.checked_add(1).ok_or_else(|| {
                    AuditError::Invalid("audit log sequence overflowed i64::MAX".to_string())
                })?;
                let last_hash: String = row.try_get("hash")?;
                (next_seq, last_hash)
            }
            None => (1_i64, GENESIS_HASH.to_string()),
        };

        let at_micros = match entry.at_micros {
            Some(ts) => ts,
            None => now_micros()?,
        };
        let detail_json = canonical_json(entry.detail);
        let preimage = canonical_preimage(&EntryFields {
            scope,
            seq,
            at_micros,
            prev_hash: &prev_hash,
            actor,
            action,
            subject,
            canonical_detail_json: &detail_json,
        });
        let hash = hash_preimage(&preimage);
        let mac = match &self.mac_keys {
            Some(ring) => Some(ring.sign(&preimage)?),
            None => None,
        };

        let insert_sql = format!(
            "INSERT INTO {table}
                (scope, seq, at_micros, actor, action, subject, detail_json, prev_hash, hash, mac)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)"
        );
        sqlx::query(AssertSqlSafe(insert_sql))
            .bind(scope)
            .bind(seq)
            .bind(at_micros)
            .bind(actor)
            .bind(action)
            .bind(subject)
            .bind(&detail_json)
            .bind(&prev_hash)
            .bind(&hash)
            .bind(mac.as_deref())
            .execute(&mut *conn)
            .await?;

        Ok(ChainHead {
            scope: scope.to_string(),
            seq,
            hash,
            mac,
        })
    }

    /// Verify every entry for `scope` in sequence order in bounded O(1) memory, checking
    /// `seq` continuity, `prev_hash` linkage, recomputed SHA-256 hashes, optional keyed
    /// MAC tags, and an optional external witness `checkpoint`.
    ///
    /// # Errors
    ///
    /// Returns [`AuditError::Invalid`] if `scope` is blank, or [`AuditError::Database`]
    /// on SQL failure.
    pub async fn verify_scope(
        &self,
        conn: &mut PgConnection,
        scope: &str,
        checkpoint: Option<&ChainHead>,
    ) -> Result<VerificationReport, AuditError> {
        let scope = scope.trim();
        if scope.is_empty() {
            return Err(AuditError::Invalid("scope must not be empty".to_string()));
        }
        let mut acc = self.accumulator(scope, 1_i64, GENESIS_HASH, checkpoint.is_none());
        self.stream_after(conn, scope, 0_i64, VERIFY_PAGE_SIZE, checkpoint, &mut acc)
            .await?;
        Ok(acc.finish())
    }

    /// Incrementally verify `anchor.scope` starting from a previously witnessed
    /// `anchor` [`ChainHead`], re-verifying the anchor row itself and streaming only
    /// entries with `seq > anchor.seq` in bounded O(1) memory.
    ///
    /// Periodic background verifiers use this to check new entries in O(delta) time
    /// without re-hashing millions of already-witnessed historical rows. If the anchor
    /// row was deleted, truncated, or altered relative to `anchor`, the returned
    /// [`VerificationReport`] fails verification (`verified == false`).
    ///
    /// # Errors
    ///
    /// Returns [`AuditError::Invalid`] if `anchor.scope` or `anchor.hash` is blank or
    /// `anchor.seq < 1`, or [`AuditError::Database`] on SQL failure.
    pub async fn verify_since(
        &self,
        conn: &mut PgConnection,
        anchor: &ChainHead,
        checkpoint: Option<&ChainHead>,
    ) -> Result<VerificationReport, AuditError> {
        self.verify_since_paged(conn, anchor, checkpoint, VERIFY_PAGE_SIZE)
            .await
    }

    #[doc(hidden)]
    pub async fn verify_since_paged(
        &self,
        conn: &mut PgConnection,
        anchor: &ChainHead,
        checkpoint: Option<&ChainHead>,
        page_size: i64,
    ) -> Result<VerificationReport, AuditError> {
        let scope = anchor.scope.trim();
        let expected_hash = anchor.hash.trim();
        if scope.is_empty() || expected_hash.is_empty() || anchor.seq < 1 || page_size < 1 {
            return Err(AuditError::Invalid(
                "anchor scope and hash must be non-empty and seq >= 1".to_string(),
            ));
        }
        let table = self.qualified_table()?;
        let anchor_sql = format!(
            "SELECT seq, at_micros, actor, action, subject, detail_json, prev_hash, hash, mac
             FROM {table}
             WHERE scope = $1 AND seq = $2"
        );
        let Some(anchor_row) = sqlx::query(AssertSqlSafe(anchor_sql))
            .bind(scope)
            .bind(anchor.seq)
            .fetch_optional(&mut *conn)
            .await?
        else {
            let mut missing = self.accumulator(scope, anchor.seq, "", false);
            missing.chain_breaks.push(anchor.seq);
            return Ok(missing.finish());
        };

        let anchor_prev: String = anchor_row.try_get("prev_hash")?;
        if (anchor.seq == 1 && anchor_prev != GENESIS_HASH)
            || (anchor.seq > 1 && anchor_prev.trim().is_empty())
        {
            let mut bad_prev = self.accumulator(scope, anchor.seq, GENESIS_HASH, false);
            bad_prev.check_row(&anchor_row, self.mac_keys.as_ref(), checkpoint)?;
            return Ok(bad_prev.finish());
        }

        let mut acc = self.accumulator(scope, anchor.seq, &anchor_prev, checkpoint.is_none());
        acc.check_row(&anchor_row, self.mac_keys.as_ref(), checkpoint)?;
        if let Some(head) = &acc.head {
            if head.hash != expected_hash && !acc.hash_mismatches.contains(&anchor.seq) {
                acc.hash_mismatches.push(anchor.seq);
            }
            if anchor.mac.is_some()
                && head.mac != anchor.mac
                && !acc.mac_mismatches.contains(&anchor.seq)
            {
                acc.mac_mismatches.push(anchor.seq);
            }
        }
        self.stream_after(conn, scope, anchor.seq, page_size, checkpoint, &mut acc)
            .await?;
        Ok(acc.finish())
    }

    async fn stream_after(
        &self,
        conn: &mut PgConnection,
        scope: &str,
        after_seq: i64,
        page_size: i64,
        checkpoint: Option<&ChainHead>,
        acc: &mut VerifyAccumulator,
    ) -> Result<(), AuditError> {
        let table = self.qualified_table()?;
        let sql = format!(
            "SELECT seq, at_micros, actor, action, subject, detail_json, prev_hash, hash, mac
             FROM {table}
             WHERE scope = $1 AND seq > $2
             ORDER BY seq ASC
             LIMIT $3"
        );
        let limit_usize = usize::try_from(page_size).unwrap_or(1024);
        let mut cursor = after_seq;
        loop {
            let rows = sqlx::query(AssertSqlSafe(sql.clone()))
                .bind(scope)
                .bind(cursor)
                .bind(page_size)
                .fetch_all(&mut *conn)
                .await?;
            let fetched = rows.len();
            if fetched == 0 {
                break;
            }
            for row in &rows {
                let seq: i64 = row.try_get("seq")?;
                acc.check_row(row, self.mac_keys.as_ref(), checkpoint)?;
                cursor = seq;
            }
            if fetched < limit_usize || cursor == i64::MAX {
                break;
            }
        }
        Ok(())
    }
}

struct VerifyAccumulator {
    scope: String,
    expected_seq: i64,
    expected_prev: String,
    entries_checked: u64,
    chain_breaks: Vec<i64>,
    hash_mismatches: Vec<i64>,
    mac_valid: u64,
    mac_absent: u64,
    mac_unverifiable: u64,
    mac_mismatches: Vec<i64>,
    macs_required_from: Option<i64>,
    required_mac_unproven: bool,
    head: Option<ChainHead>,
    checkpoint_matched: bool,
}

impl VerifyAccumulator {
    fn new(scope: &str, expected_seq: i64, expected_prev: &str, checkpoint_matched: bool) -> Self {
        Self {
            scope: scope.to_string(),
            expected_seq,
            expected_prev: expected_prev.to_string(),
            entries_checked: 0_u64,
            chain_breaks: Vec::new(),
            hash_mismatches: Vec::new(),
            mac_valid: 0_u64,
            mac_absent: 0_u64,
            mac_unverifiable: 0_u64,
            mac_mismatches: Vec::new(),
            macs_required_from: None,
            required_mac_unproven: false,
            head: None,
            checkpoint_matched,
        }
    }

    fn check_row(
        &mut self,
        row: &sqlx::postgres::PgRow,
        mac_keys: Option<&MacKeyRing>,
        checkpoint: Option<&ChainHead>,
    ) -> Result<(), AuditError> {
        let seq: i64 = row.try_get("seq")?;
        let at_micros: i64 = row.try_get("at_micros")?;
        let actor: String = row.try_get("actor")?;
        let action: String = row.try_get("action")?;
        let subject: String = row.try_get("subject")?;
        let detail_json: String = row.try_get("detail_json")?;
        let prev_hash: String = row.try_get("prev_hash")?;
        let stored_hash: String = row.try_get("hash")?;
        let stored_mac: Option<String> = row.try_get("mac")?;

        self.entries_checked = self.entries_checked.checked_add(1).unwrap_or(u64::MAX);
        if seq != self.expected_seq || prev_hash != self.expected_prev {
            self.chain_breaks.push(seq);
        }

        let preimage = canonical_preimage(&EntryFields {
            scope: &self.scope,
            seq,
            at_micros,
            prev_hash: &prev_hash,
            actor: &actor,
            action: &action,
            subject: &subject,
            canonical_detail_json: &detail_json,
        });
        if hash_preimage(&preimage) != stored_hash {
            self.hash_mismatches.push(seq);
        }

        let valid_before = self.mac_valid;
        match (&stored_mac, mac_keys) {
            (None, _) => self.mac_absent = self.mac_absent.checked_add(1).unwrap_or(u64::MAX),
            (Some(_), None) => {
                self.mac_unverifiable = self.mac_unverifiable.checked_add(1).unwrap_or(u64::MAX);
            }
            (Some(tag), Some(ring)) => match ring.verify(&preimage, tag) {
                MacCheck::Valid => {
                    self.mac_valid = self.mac_valid.checked_add(1).unwrap_or(u64::MAX);
                }
                MacCheck::Mismatch => self.mac_mismatches.push(seq),
                MacCheck::Unverifiable => {
                    self.mac_unverifiable =
                        self.mac_unverifiable.checked_add(1).unwrap_or(u64::MAX);
                }
            },
        }

        if self.mac_valid == valid_before && self.macs_required_from.is_some_and(|from| seq >= from)
        {
            self.required_mac_unproven = true;
        }

        if let Some(cp) = checkpoint
            && cp.scope == self.scope
            && cp.seq == seq
            && cp.hash == stored_hash
            && (cp.mac.is_none() || cp.mac == stored_mac)
        {
            self.checkpoint_matched = true;
        }

        self.expected_seq = seq.checked_add(1).unwrap_or(i64::MAX);
        self.expected_prev.clone_from(&stored_hash);
        self.head = Some(ChainHead {
            scope: self.scope.clone(),
            seq,
            hash: stored_hash,
            mac: stored_mac,
        });
        Ok(())
    }

    fn finish(self) -> VerificationReport {
        let verified = self.chain_breaks.is_empty()
            && self.hash_mismatches.is_empty()
            && self.mac_mismatches.is_empty()
            && !self.required_mac_unproven
            && self.checkpoint_matched;
        VerificationReport {
            scope: self.scope,
            entries_checked: self.entries_checked,
            head: self.head,
            chain_breaks: self.chain_breaks,
            hash_mismatches: self.hash_mismatches,
            mac_valid: self.mac_valid,
            mac_absent: self.mac_absent,
            mac_unverifiable: self.mac_unverifiable,
            mac_mismatches: self.mac_mismatches,
            checkpoint_matched: self.checkpoint_matched,
            verified,
            caveat: VERIFICATION_CAVEAT.to_string(),
        }
    }
}

impl Default for AuditLog {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const KEY_1: &[u8] = b"0123456789abcdef0123456789abcdef_active_k1";
    const KEY_2: &[u8] = b"fedcba9876543210fedcba9876543210_active_k2";

    #[test]
    fn canonical_json_sorts_nested_keys_and_preimage_prevents_delimiter_injection() {
        let a = json!({ "b": 1_i64, "a": { "z": true, "m": [2_i64, 1_i64] } });
        let b = json!({ "a": { "m": [2_i64, 1_i64], "z": true }, "b": 1_i64 });
        assert_eq!(canonical_json(&a), canonical_json(&b));

        // Delimiter characters like \x1f cannot collide across adjacent fields.
        let p1 = canonical_preimage(&EntryFields {
            scope: "t1",
            seq: 1,
            at_micros: 100,
            prev_hash: GENESIS_HASH,
            actor: "a\x1fb",
            action: "c",
            subject: "d",
            canonical_detail_json: "{}",
        });
        let p2 = canonical_preimage(&EntryFields {
            scope: "t1",
            seq: 1,
            at_micros: 100,
            prev_hash: GENESIS_HASH,
            actor: "a",
            action: "b\x1fc",
            subject: "d",
            canonical_detail_json: "{}",
        });
        assert_ne!(hash_preimage(&p1), hash_preimage(&p2));
    }

    #[test]
    fn mac_key_ring_rotates_keys_rejects_weak_material_and_redacts_debug() {
        assert!(MacKeyRing::new("svc", "k1", [0x11_u8; 31]).is_err());
        assert!(MacKeyRing::new("svc", "key_1-a", b"0123456789abcdef0123456789abcdef").is_ok());
        assert!(MacKeyRing::new("svc", "k1", [0x42_u8; 32]).is_err());
        assert!(MacKeyRing::new("svc", "k1", b"changeme_0000000000000000000000000000").is_err());
        assert!(MacKeyRing::new("svc", "BAD ID", KEY_1).is_err());

        let old_ring = MacKeyRing::new("esm", "k1", KEY_1).unwrap();
        let preimage = canonical_preimage(&EntryFields {
            scope: "acme",
            seq: 1,
            at_micros: 42,
            prev_hash: GENESIS_HASH,
            actor: "u1",
            action: "create",
            subject: "doc/1",
            canonical_detail_json: "{}",
        });
        let tag_k1 = old_ring.sign(&preimage).unwrap();
        assert!(tag_k1.starts_with("d1.k1:"));
        assert_eq!(old_ring.verify(&preimage, &tag_k1), MacCheck::Valid);

        // Rotate to k2 while keeping k1 retired: verifies both k1 and k2 tags.
        let rotated = MacKeyRing::new("esm", "k2", KEY_2)
            .unwrap()
            .with_retired("k1", KEY_1)
            .unwrap();
        let tag_k2 = rotated.sign(&preimage).unwrap();
        assert!(tag_k2.starts_with("d1.k2:"));
        assert_eq!(rotated.verify(&preimage, &tag_k1), MacCheck::Valid);
        assert_eq!(rotated.verify(&preimage, &tag_k2), MacCheck::Valid);

        // Tampered preimage fails verification; unknown key or scheme is unverifiable.
        let tampered = canonical_preimage(&EntryFields {
            scope: "acme",
            seq: 1,
            at_micros: 42,
            prev_hash: GENESIS_HASH,
            actor: "u2",
            action: "create",
            subject: "doc/1",
            canonical_detail_json: "{}",
        });
        assert_eq!(rotated.verify(&tampered, &tag_k1), MacCheck::Mismatch);
        assert_eq!(
            rotated.verify(&preimage, &tag_k1.replace("d1.k1:", "d1.k9:")),
            MacCheck::Unverifiable
        );
        assert_eq!(
            rotated.verify(&preimage, &tag_k1.replace("d1.k1:", "d9.k1:")),
            MacCheck::Unverifiable
        );
        assert_eq!(
            rotated.verify(&preimage, "not-a-tag"),
            MacCheck::Unverifiable
        );

        // Different domain derives a different subkey, rejecting cross-service replay.
        let other_domain = MacKeyRing::new("ppm", "k1", KEY_1).unwrap();
        assert_eq!(other_domain.verify(&preimage, &tag_k1), MacCheck::Mismatch);

        // Debug shows metadata and never exposes key material.
        let dbg = format!("{rotated:?}");
        assert!(dbg.contains("MacKeyRing"), "{dbg}");
        assert!(dbg.contains("key_count: 2"), "{dbg}");
        assert!(!dbg.contains("0123456789"), "{dbg}");
        assert!(!dbg.contains("fedcba9876"), "{dbg}");
    }

    #[test]
    fn mac_key_ring_from_lookup_supports_files_and_retired_keys() {
        let dir = std::env::temp_dir().join(format!("axa-audit-key-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let key_file = dir.join("active.key");
        std::fs::write(&key_file, KEY_2).unwrap();
        let path = key_file.to_str().unwrap().to_string();

        assert!(
            MacKeyRing::from_lookup("APP", "esm", |_| None)
                .unwrap()
                .is_none()
        );
        // Retired without active fails closed.
        assert!(
            MacKeyRing::from_lookup("APP", "esm", |k| {
                (k == "APP_AUDIT_MAC_RETIRED_KEYS")
                    .then(|| format!("k1:{}", std::str::from_utf8(KEY_1).unwrap()))
            })
            .is_err()
        );

        let ring = MacKeyRing::from_lookup("APP", "esm", |k| match k {
            "APP_AUDIT_MAC_KEY_FILE" => Some(path.clone()),
            "APP_AUDIT_MAC_KEY_ID" => Some("k2".to_string()),
            "APP_AUDIT_MAC_RETIRED_KEYS" => {
                Some(format!("k1:{}", std::str::from_utf8(KEY_1).unwrap()))
            }
            _ => None,
        })
        .unwrap()
        .unwrap();

        let msg = b"hello";
        let tag = ring.sign(msg).unwrap();
        assert!(tag.starts_with("d1.k2:"));
        assert_eq!(ring.verify(msg, &tag), MacCheck::Valid);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn audit_log_rejects_unsafe_table_and_schema_names() {
        let log = AuditLog::default().in_table("audit_events").unwrap();
        let scoped = log.in_schema("compliance").unwrap();
        assert_eq!(
            scoped.qualified_table().unwrap(),
            "\"compliance\".\"audit_events\""
        );
        assert_eq!(
            scoped.guard_fn_name().unwrap(),
            "\"compliance\".\"audit_events_append_only\""
        );
        assert_eq!(
            scoped.trigger_name("no_mutate").unwrap(),
            "\"audit_events_no_mutate\""
        );
        let longest = AuditLog::new().in_table("a".repeat(50)).unwrap();
        assert!(longest.trigger_name("no_truncate").unwrap().len() <= 65);
        assert!(AuditLog::new().in_table("bad; DROP TABLE x").is_err());
        assert!(AuditLog::new().in_table("a".repeat(50)).is_ok());
        assert!(AuditLog::new().in_table("a".repeat(51)).is_err());
        assert!(AuditLog::new().in_schema("BadSchema").is_err());
        assert!(AuditLog::new().in_schema("s".repeat(50)).is_ok());
        assert!(AuditLog::new().in_schema("s".repeat(51)).is_err());
        assert!(MacKeyRing::new("   ", "k1", KEY_1).is_err());
        assert!(now_micros().unwrap() > 1_700_000_000_000_000_i64);
        assert!(
            MacKeyRing::new("svc", "k1", KEY_1)
                .unwrap()
                .with_retired("k1", KEY_2)
                .is_err()
        );
        assert!(
            MacKeyRing::from_lookup("APP", "esm", |k| match k {
                "APP_AUDIT_MAC_KEY" => Some(std::str::from_utf8(KEY_1).unwrap().to_string()),
                "APP_AUDIT_MAC_RETIRED_KEYS" => Some("missing-colon".to_string()),
                _ => None,
            })
            .is_err()
        );
        assert!(hex_decode_32("short").is_none());
        assert!(hex_decode_32(&"zz".repeat(32)).is_none());
        assert!(hex_decode_32(&"AB".repeat(32)).is_some());
        assert!(now_micros().unwrap() > 0);
        let err = AuditError::Invalid("bad".to_string());
        assert!(err.to_string().contains("bad"));

        // SecretKeyBytes debug redaction, malformed MAC tags, and primitive canonical JSON.
        assert_eq!(
            format!("{:?}", SecretKeyBytes(KEY_1.to_vec())),
            "<redacted>"
        );
        let ring = MacKeyRing::new("svc", "k1", KEY_1).unwrap();
        assert_eq!(ring.verify(b"m", "no_dot:aa"), MacCheck::Unverifiable);
        assert_eq!(ring.verify(b"m", "d1.k1:short"), MacCheck::Unverifiable);
        assert_eq!(
            canonical_json(&json!([null, true, 1_i64, "hi"])),
            "[null,true,1,\"hi\"]"
        );
    }
}

#[cfg(test)]
mod properties {
    use proptest::prelude::*;
    use serde_json::{Map, Value};

    use super::*;

    fn arb_json() -> impl Strategy<Value = Value> {
        let leaf = prop_oneof![
            Just(Value::Null),
            any::<bool>().prop_map(Value::Bool),
            any::<i64>().prop_map(|n| Value::Number(n.into())),
            "\\PC{0,24}".prop_map(Value::String),
        ];
        leaf.prop_recursive(3, 32, 6, |inner| {
            prop_oneof![
                prop::collection::vec(inner.clone(), 0..6).prop_map(Value::Array),
                prop::collection::vec(("[a-zA-Z0-9_.-]{1,12}", inner), 0..6).prop_map(|pairs| {
                    let mut map = Map::new();
                    for (k, v) in pairs {
                        map.insert(k, v);
                    }
                    Value::Object(map)
                }),
            ]
        })
    }

    proptest! {
        #[test]
        fn canonical_json_is_idempotent_round_trips_and_ignores_key_insertion_order(
            val in arb_json(),
            pairs in prop::collection::vec(("[a-z]{1,8}", any::<i64>()), 1..8),
        ) {
            let encoded = canonical_json(&val);
            let reparsed: Value = serde_json::from_str(&encoded).unwrap();
            prop_assert_eq!(&reparsed, &val);
            prop_assert_eq!(canonical_json(&reparsed), encoded);

            let mut forward = Map::new();
            for (k, v) in &pairs {
                forward.insert(k.clone(), Value::Number((*v).into()));
            }
            let mut reverse = Map::new();
            for (k, v) in pairs.iter().rev() {
                reverse.insert(k.clone(), Value::Number((*v).into()));
            }
            // Only compare when duplicate keys didn't assign different values.
            if forward == reverse {
                prop_assert_eq!(
                    canonical_json(&Value::Object(forward)),
                    canonical_json(&Value::Object(reverse))
                );
            }
        }

        #[test]
        fn canonical_preimage_is_injective_across_arbitrary_text_fields(
            scope_a in "\\PC{1,16}",
            scope_b in "\\PC{1,16}",
            actor_a in "\\PC{1,16}",
            actor_b in "\\PC{1,16}",
            action_a in "\\PC{1,16}",
            action_b in "\\PC{1,16}",
            seq_a in 1_i64..1_000_000,
            seq_b in 1_i64..1_000_000,
        ) {
            let p_a = canonical_preimage(&EntryFields {
                scope: &scope_a,
                seq: seq_a,
                at_micros: 42,
                prev_hash: GENESIS_HASH,
                actor: &actor_a,
                action: &action_a,
                subject: "sub",
                canonical_detail_json: "{}",
            });
            let p_b = canonical_preimage(&EntryFields {
                scope: &scope_b,
                seq: seq_b,
                at_micros: 42,
                prev_hash: GENESIS_HASH,
                actor: &actor_b,
                action: &action_b,
                subject: "sub",
                canonical_detail_json: "{}",
            });
            if (scope_a, seq_a, actor_a, action_a) != (scope_b, seq_b, actor_b, action_b) {
                prop_assert_ne!(p_a, p_b);
            }
        }

        #[test]
        fn mac_key_ring_verifies_signed_preimages_and_detects_any_bit_flip(
            msg in prop::collection::vec(any::<u8>(), 1..128),
            flip_idx in 0_usize..128,
            flip_bit in 0_u8..8,
        ) {
            let ring = MacKeyRing::new(
                "prop-svc",
                "k1",
                b"0123456789abcdef0123456789abcdef_prop_k1",
            )
            .unwrap();
            let tag = ring.sign(&msg).unwrap();
            prop_assert_eq!(ring.verify(&msg, &tag), MacCheck::Valid);

            let mut mutated = msg.clone();
            let pos = flip_idx.checked_rem(mutated.len()).unwrap_or(0);
            let mask = 1_u8.checked_shl(u32::from(flip_bit)).unwrap_or(1);
            if let Some(byte) = mutated.get_mut(pos) {
                *byte ^= mask;
            }
            prop_assert_eq!(ring.verify(&mutated, &tag), MacCheck::Mismatch);
        }
    }

    #[test]
    fn mac_key_ring_redacted_settings_hides_secrets_and_counts_retired_keys() {
        let ring = MacKeyRing::new(
            "ppm-prod",
            "k2",
            b"0123456789abcdef0123456789abcdef_active_k2",
        )
        .unwrap()
        .with_retired("k1", b"fedcba9876543210fedcba9876543210_retired_k1")
        .unwrap();
        let summary = ring.redacted_settings("PPM");
        assert!(summary.contains(&("PPM_AUDIT_MAC_DOMAIN".into(), "ppm-prod".into())));
        assert!(summary.contains(&("PPM_AUDIT_MAC_KEY_ID".into(), "k2".into())));
        assert!(summary.contains(&("PPM_AUDIT_MAC_KEY".into(), "[redacted]".into())));
        assert!(summary.contains(&("PPM_AUDIT_MAC_RETIRED_KEY_COUNT".into(), "1".into())));
        for (_, value) in &summary {
            assert!(!value.contains("active_k2"), "{value}");
            assert!(!value.contains("retired_k1"), "{value}");
        }
    }
}
