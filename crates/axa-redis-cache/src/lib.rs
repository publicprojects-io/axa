//! A Redis cache with mandatory expiry.
//!
//! Values are stored as JSON under a key prefix, so several services can share
//! one Redis without colliding. [`Cache::memory`] gives the same behaviour inside
//! one process, for tests and for development with no Redis.
//!
//! ```no_run
//! use axa_redis_cache::{Cache, CacheConfig};
//! use std::time::Duration;
//!
//! # async fn run() -> Result<(), axa_redis_cache::Error> {
//! let config = CacheConfig::new("redis://localhost", "my_service", Duration::from_secs(60));
//! let cache = Cache::connect(&config).await?;
//!
//! cache.set("greeting", &"hello").await?;
//! let greeting: Option<String> = cache.get("greeting").await?;
//!
//! // Falls back to the loader on a miss, and also if Redis is down.
//! let total: Result<u64, std::io::Error> =
//!     cache.get_or_load("total", || async { Ok(42) }).await;
//! # Ok(())
//! # }
//! ```
//!
//! # What this crate promises
//!
//! - **Every entry expires.** There is no way to store a value without a TTL,
//!   because an entry that never expires is data nobody remembers holding.
//! - **A cache failure is not a service failure.** `get_or_load` logs a Redis
//!   error and calls the loader. Every call has a time limit,
//!   [`CacheConfig::timeout`], so a Redis that is down or frozen costs a request
//!   that long at most, never the client's own retries.
//! - **An unreadable entry is a miss.** After a change to a cached type, old
//!   entries are skipped rather than failing every read until they expire.
//!
//! # What to keep out of it
//!
//! Redis keeps values in plain text. Do not cache secrets, session ids, or
//! tokens. Cached records can also outlive a change to them, so caching data
//! subject to masking or erasure needs its own decision: an entry written
//! before an erasure survives it until its TTL ends unless it is deleted too.

use std::{
    collections::HashMap,
    future::Future,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use redis::{AsyncCommands, aio::ConnectionManager};
use serde::{Serialize, de::DeserializeOwned};

/// A cache failure.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Redis failed or could not be reached.
    #[error(transparent)]
    Redis(#[from] redis::RedisError),
    /// A value could not be encoded as JSON.
    #[error(transparent)]
    Encode(#[from] serde_json::Error),
    /// Redis did not answer within [`CacheConfig::timeout`].
    #[error("the cache did not answer in time")]
    Timeout,
    /// A TTL below one millisecond, which would store nothing useful.
    #[error("a cache entry needs a TTL of at least one millisecond")]
    InvalidTtl,
    /// A time to hold an entry that does not fit in an instant.
    #[error("{0}: the time is too large to compute")]
    Overflow(&'static str),
    /// [`Cache::for_tenant`] refused: the tenant is not a tenant id, the cache is
    /// already a tenant's, or it has no prefix to keep tenants' keys apart from the rest.
    #[error("no cache for this tenant: {0}")]
    TenantScope(&'static str),
}

/// Cache settings. Its `Debug` text hides whatever the URL names before `@`, as a
/// Redis URL carries its password there.
#[derive(Clone, PartialEq, Eq)]
pub struct CacheConfig {
    /// Connection string. Use `rediss://` for TLS.
    pub url: String,
    /// Prefix on every key, usually the service name.
    pub prefix: String,
    /// How long entries live unless a call says otherwise.
    pub default_ttl: Duration,
    /// How long one call may wait for Redis.
    pub timeout: Duration,
}

impl std::fmt::Debug for CacheConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CacheConfig")
            .field("url", &without_credentials(&self.url))
            .field("prefix", &self.prefix)
            .field("default_ttl", &self.default_ttl)
            .field("timeout", &self.timeout)
            .finish()
    }
}

/// `url` with its user and password, if it names any, replaced by `REDACTED`, and the
/// value of each part of its query that may be one, as `pass` in a `unix:` URL is.
fn without_credentials(url: &str) -> String {
    let (scheme, rest) = match url.split_once("://") {
        Some((scheme, rest)) => (format!("{scheme}://"), rest),
        None => (String::new(), url),
    };
    let (head, query) = match rest.split_once('?') {
        // An `@` past the `?` is in a pair's value only if a name comes before it, and
        // what comes before the `?` can be an address. If not, the password held a `?`.
        Some((head, query))
            if (!query.contains('@') || is_address_with_path(head))
                && query
                    .split('&')
                    .filter(|pair| pair.contains('@'))
                    .all(|pair| {
                        pair.split_once('=')
                            .is_some_and(|(name, _)| !name.contains('@'))
                    }) =>
        {
            (head, Some(query))
        }
        _ => (rest, None),
    };
    let head = match head.rsplit_once('@') {
        Some((_, host)) => format!("REDACTED@{host}"),
        None => head.to_string(),
    };
    let Some(query) = query else {
        return format!("{scheme}{head}");
    };
    let pairs: Vec<String> = query
        .split('&')
        .map(|pair| match pair.split_once('=') {
            Some((name, _)) if may_be_secret(name) => format!("{name}=REDACTED"),
            _ => pair.to_string(),
        })
        .collect();
    format!("{scheme}{head}?{}", pairs.join("&"))
}

/// Whether `head`, which comes before a `?`, is a path to a socket, or a host, with a
/// port if it names one, and then a path, and so not the start of a password.
fn is_address_with_path(head: &str) -> bool {
    let Some((authority, _)) = head.split_once('/') else {
        return false;
    };
    if authority.is_empty() || authority.ends_with("unix:") {
        return true;
    }
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    host.ends_with(']')
        || host.rsplit_once(':').is_none_or(|(name, port)| {
            !name.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit())
        })
}

/// Whether the part of a query called `name` may hold a secret. One percent-encoded is
/// not decoded, and may.
fn may_be_secret(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    ["pass", "user", "token", "secret", "key", "%"]
        .iter()
        .any(|word| name.contains(word))
}

/// How long one call waits for Redis unless [`CacheConfig::timeout`] says
/// otherwise. A cache is an optimisation, so it gets little of a request's time.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_millis(500);

impl CacheConfig {
    /// Build settings, with [`DEFAULT_TIMEOUT`].
    #[must_use]
    pub fn new(url: impl Into<String>, prefix: impl Into<String>, default_ttl: Duration) -> Self {
        Self {
            url: url.into(),
            prefix: prefix.into(),
            default_ttl,
            timeout: DEFAULT_TIMEOUT,
        }
    }

    /// Safe-to-print `(KEY, VALUE)` summary of these cache settings for `service check`,
    /// redacting any password or credential query parameters in `url`.
    #[must_use]
    pub fn redacted_settings(&self, prefix: &str) -> Vec<(String, String)> {
        vec![
            (
                format!("{prefix}_REDIS_URL"),
                without_credentials(&self.url),
            ),
            (format!("{prefix}_REDIS_PREFIX"), self.prefix.clone()),
            (
                format!("{prefix}_REDIS_DEFAULT_TTL_MS"),
                self.default_ttl.as_millis().to_string(),
            ),
            (
                format!("{prefix}_REDIS_TIMEOUT_MS"),
                self.timeout.as_millis().to_string(),
            ),
        ]
    }
}

/// Whether `id` is a tenant id, as the auth crates' `is_tenant_id` says: lower-case
/// ASCII letters, digits, and hyphens, 1 to 63 characters, not starting or ending with a
/// hyphen.
fn is_tenant_id(id: &str) -> bool {
    (1..=63).contains(&id.len())
        && !id.starts_with('-')
        && !id.ends_with('-')
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// Join a prefix and a key.
fn full_key(prefix: &str, key: &str) -> String {
    if prefix.is_empty() {
        key.to_string()
    } else {
        format!("{prefix}:{key}")
    }
}

/// The longest TTL sent to Redis, about 146 million years. Redis adds the TTL to the
/// time in a signed 64-bit count of milliseconds, and refuses one that does not fit.
const REDIS_MAX_TTL_MILLIS: u64 = 1 << 62;

/// A TTL in whole milliseconds, refusing one that rounds to nothing, and holding one
/// past what Redis takes to the longest it does.
fn ttl_millis(ttl: Duration) -> Result<u64, Error> {
    match u64::try_from(ttl.as_millis()) {
        Ok(0) => Err(Error::InvalidTtl),
        Ok(millis) => Ok(millis.min(REDIS_MAX_TTL_MILLIS)),
        Err(_) => Ok(REDIS_MAX_TTL_MILLIS),
    }
}

/// Decode a stored value, treating anything unreadable as a miss.
fn decode<T: DeserializeOwned>(stored: Option<&str>) -> Option<T> {
    let stored = stored?;
    match serde_json::from_str(stored) {
        Ok(value) => Some(value),
        Err(error) => {
            // The error's text can quote the value, and a key can name a person.
            tracing::warn!(
                line = error.line(),
                "unreadable cache entry treated as a miss"
            );
            None
        }
    }
}

/// The longest an in-process entry lives, for a TTL too large for the clock.
const MEMORY_MAX_TTL: Duration = Duration::from_hours(24 * 365);

/// Budget for keys, values and the cost of keeping each pair.
const ENTRY_OVERHEAD: usize = 256; // Map slots, spare capacity, expiry and allocations.
const MEMORY_LIMIT: usize = 32 * 1024 * 1024;

/// What an entry holds, or `None` when that does not fit a `usize`.
fn size_of(key: &str, value: &str) -> Option<usize> {
    key.len()
        .checked_add(value.len())?
        .checked_add(ENTRY_OVERHEAD)
}

/// Entries in this process, each with the moment it expires.
#[derive(Debug, Default)]
struct Memory {
    entries: HashMap<String, (Instant, String)>,
    bytes: usize,
}

impl Memory {
    fn get(&mut self, key: &str, now: Instant) -> Option<String> {
        let (expires, value) = self.entries.get(key)?;
        if *expires > now {
            return Some(value.clone());
        }
        self.remove(key, now);
        None
    }

    fn remove(&mut self, key: &str, now: Instant) -> bool {
        match self.entries.remove(key) {
            Some((expires, value)) => {
                // A tally that does not add up is not trusted: the cache starts again,
                // as it does when it is full, because a cache may lose anything.
                if let Some(bytes) =
                    size_of(key, &value).and_then(|size| self.bytes.checked_sub(size))
                {
                    self.bytes = bytes;
                } else {
                    self.entries.clear();
                    self.bytes = 0;
                }
                expires > now
            }
            None => false,
        }
    }

    fn insert(&mut self, key: &str, value: String, expires: Instant, now: Instant) {
        self.remove(key, now);
        // An entry whose size does not fit is not kept.
        let Some(size) = size_of(key, &value) else {
            return;
        };
        let full = |bytes: usize| {
            bytes
                .checked_add(size)
                .is_none_or(|total| total > MEMORY_LIMIT)
        };
        if size > MEMORY_LIMIT {
            return;
        }
        if full(self.bytes) {
            let stale: Vec<String> = self
                .entries
                .iter()
                .filter(|(_, (when, _))| *when <= now)
                .map(|(name, _)| name.clone())
                .collect();
            for name in stale {
                self.remove(&name, now);
            }
        }
        // A cache may lose anything, so when live entries fill it, it starts again.
        if full(self.bytes) {
            self.entries.clear();
            self.bytes = 0;
        }
        let Some(bytes) = self.bytes.checked_add(size) else {
            return;
        };
        self.bytes = bytes;
        self.entries.insert(key.to_string(), (expires, value));
    }
}

#[derive(Clone)]
enum Backend {
    Redis(ConnectionManager),
    Memory(Arc<Mutex<Memory>>),
}

impl Backend {
    fn with_memory<T>(memory: &Mutex<Memory>, use_it: impl FnOnce(&mut Memory) -> T) -> T {
        use_it(&mut memory.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// A connection to the cache. Cheap to clone, and it reconnects by itself.
#[derive(Clone)]
pub struct Cache {
    backend: Backend,
    prefix: String,
    /// The tenant every key belongs to, for a cache from [`Cache::for_tenant`].
    tenant: Option<String>,
    default_ttl: Duration,
    timeout: Duration,
}

impl std::fmt::Debug for Cache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Not the connection: its address can carry a password.
        f.debug_struct("Cache")
            .field("prefix", &self.prefix)
            .field("tenant", &self.tenant)
            .field("default_ttl", &self.default_ttl)
            .finish_non_exhaustive()
    }
}

impl Cache {
    /// Connect, without waiting for Redis: a cache is an optimisation, so a Redis that
    /// is down at boot must not stop the service. The first call connects, as does
    /// each after a lost connection, each attempt within [`CacheConfig::timeout`], and
    /// until Redis answers every call fails within that time and [`Cache::ping`] says
    /// so for readiness.
    ///
    /// # Errors
    ///
    /// Fails when the URL is invalid, or when the default TTL is below one millisecond.
    #[expect(
        clippy::unused_async,
        clippy::unused_async_trait_impl,
        reason = "it waited for Redis before, and callers await it"
    )]
    pub async fn connect(config: &CacheConfig) -> Result<Self, Error> {
        ttl_millis(config.default_ttl)?;
        // `redis` takes the process's provider, and would panic on a `rediss://` URL
        // where rustls could not pick one by itself.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let client = redis::Client::open(config.url.as_str())?;
        let manager = redis::aio::ConnectionManagerConfig::new()
            .set_connection_timeout(Some(config.timeout))
            .set_response_timeout(Some(config.timeout));
        Ok(Self {
            backend: Backend::Redis(ConnectionManager::new_lazy_with_config(client, manager)?),
            prefix: config.prefix.clone(),
            tenant: None,
            default_ttl: config.default_ttl,
            timeout: config.timeout,
        })
    }

    /// A cache held in this process, for tests and for development with no
    /// Redis. Replicas do not share it, so it does not belong in production. It
    /// budgets 32 MiB for keys, JSON and 256 bytes per entry for overhead. It
    /// starts again when full. Actual allocator and map capacity costs vary.
    ///
    /// # Errors
    ///
    /// Fails when the default TTL is below one millisecond.
    pub fn memory(prefix: impl Into<String>, default_ttl: Duration) -> Result<Self, Error> {
        ttl_millis(default_ttl)?;
        Ok(Self {
            backend: Backend::Memory(Arc::default()),
            prefix: prefix.into(),
            tenant: None,
            default_ttl,
            timeout: DEFAULT_TIMEOUT,
        })
    }

    /// Run a Redis call under the time limit. The client retries a lost
    /// connection for seconds by itself, which a request must not wait for.
    async fn bounded<T>(
        &self,
        call: impl Future<Output = Result<T, redis::RedisError>>,
    ) -> Result<T, Error> {
        match tokio::time::timeout(self.timeout, call).await {
            Ok(result) => Ok(result?),
            Err(_) => Err(Error::Timeout),
        }
    }

    /// The full key for `key`: `prefix:key`, or `prefix#tenant:key` for a tenant's
    /// cache. The character after the prefix tells them apart, so no key of the
    /// service's own, whatever it holds, is ever a tenant's, and no tenant's is another's.
    fn key(&self, key: &str) -> String {
        match &self.tenant {
            Some(tenant) => format!("{}#{tenant}:{key}", self.prefix),
            None => full_key(&self.prefix, key),
        }
    }

    /// This cache for `tenant` alone: every key it reads, writes, or deletes is that
    /// tenant's, so one tenant's cached answer is never served to another. Make one
    /// per request from the verified tenant, such as `axa::paseto::Tenant`, and pass
    /// only it to code that serves the tenant:
    ///
    /// ```
    /// # async fn example() -> Result<(), axa_redis_cache::Error> {
    /// # use std::time::Duration;
    /// let cache = axa_redis_cache::Cache::memory("svc", Duration::from_mins(5))?;
    /// let acme = cache.for_tenant("acme")?;
    /// acme.set("report", &42).await?;
    /// assert_eq!(cache.for_tenant("globex")?.get::<i32>("report").await?, None);
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// A tenant's cache shares the connection, the default TTL, and the time limit.
    ///
    /// # Errors
    ///
    /// [`Error::TenantScope`] when `tenant` is not a tenant id (lower-case ASCII letters,
    /// digits, and hyphens, 1 to 63 characters, not starting or ending with a hyphen),
    /// when this cache is already a tenant's, or when it has no prefix.
    pub fn for_tenant(&self, tenant: &str) -> Result<Self, Error> {
        if self.tenant.is_some() {
            return Err(Error::TenantScope("this cache is already a tenant's"));
        }
        if self.prefix.is_empty() {
            return Err(Error::TenantScope(
                "a cache with no prefix cannot keep tenants apart",
            ));
        }
        if !is_tenant_id(tenant) {
            return Err(Error::TenantScope("not a tenant id"));
        }
        Ok(Self {
            tenant: Some(tenant.to_string()),
            ..self.clone()
        })
    }

    /// The tenant this cache belongs to, for a cache from [`Cache::for_tenant`].
    #[must_use]
    pub fn tenant(&self) -> Option<&str> {
        self.tenant.as_deref()
    }

    /// Check that Redis answers.
    ///
    /// # Errors
    ///
    /// Fails when it does not.
    pub async fn ping(&self) -> Result<(), Error> {
        if let Backend::Redis(connection) = &self.backend {
            let mut connection = connection.clone();
            let ping = redis::cmd("PING");
            let _: String = self.bounded(ping.query_async(&mut connection)).await?;
        }
        Ok(())
    }

    /// Read a value. A missing, expired, or unreadable entry is `None`.
    ///
    /// # Errors
    ///
    /// Fails when Redis does.
    pub async fn get<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>, Error> {
        let full = self.key(key);
        let stored: Option<String> = match &self.backend {
            Backend::Redis(connection) => {
                let mut connection = connection.clone();
                self.bounded(connection.get(&full)).await?
            }
            Backend::Memory(memory) => {
                Backend::with_memory(memory, |memory| memory.get(&full, Instant::now()))
            }
        };
        Ok(decode(stored.as_deref()))
    }

    /// Store a value for the default TTL.
    ///
    /// # Errors
    ///
    /// Fails when the value cannot be encoded or Redis fails.
    pub async fn set<T: Serialize + Sync>(&self, key: &str, value: &T) -> Result<(), Error> {
        self.set_with_ttl(key, value, self.default_ttl).await
    }

    /// Store a value for `ttl`.
    ///
    /// # Errors
    ///
    /// Fails on a TTL below one millisecond, when the value cannot be encoded,
    /// or when Redis fails.
    pub async fn set_with_ttl<T: Serialize + Sync>(
        &self,
        key: &str,
        value: &T,
        ttl: Duration,
    ) -> Result<(), Error> {
        let millis = ttl_millis(ttl)?;
        let encoded = serde_json::to_string(value)?;
        let full = self.key(key);
        match &self.backend {
            Backend::Redis(connection) => {
                let mut connection = connection.clone();
                let (): () = self
                    .bounded(connection.pset_ex(full, encoded, millis))
                    .await?;
            }
            Backend::Memory(memory) => {
                let now = Instant::now();
                // A time past what an instant holds is held for as long as the cache holds anything.
                let Some(expires) = now
                    .checked_add(ttl)
                    .or_else(|| now.checked_add(MEMORY_MAX_TTL))
                else {
                    return Err(Error::Overflow("a cache entry's expiry"));
                };
                Backend::with_memory(memory, |memory| {
                    memory.insert(&full, encoded, expires, now);
                });
            }
        }
        Ok(())
    }

    /// Remove an entry, returning whether it existed.
    ///
    /// # Errors
    ///
    /// Fails when Redis does.
    pub async fn delete(&self, key: &str) -> Result<bool, Error> {
        let full = self.key(key);
        match &self.backend {
            Backend::Redis(connection) => {
                let mut connection = connection.clone();
                let removed: usize = self.bounded(connection.del(full)).await?;
                Ok(removed > 0)
            }
            Backend::Memory(memory) => Ok(Backend::with_memory(memory, |memory| {
                memory.remove(&full, Instant::now())
            })),
        }
    }

    /// Whether an entry exists.
    ///
    /// # Errors
    ///
    /// Fails when Redis does.
    pub async fn exists(&self, key: &str) -> Result<bool, Error> {
        let full = self.key(key);
        match &self.backend {
            Backend::Redis(connection) => {
                let mut connection = connection.clone();
                self.bounded(connection.exists(full)).await
            }
            Backend::Memory(memory) => Ok(Backend::with_memory(memory, |memory| {
                memory.get(&full, Instant::now()).is_some()
            })),
        }
    }

    /// Read a value, or load and store it on a miss.
    ///
    /// A Redis failure is logged and the value is loaded anyway, so a cache
    /// outage slows a service down rather than breaking it. After a failed read
    /// it does not try to store the value, so an outage costs one time limit,
    /// not two. Only the loader's own error is returned, and a failed load stores
    /// nothing.
    ///
    /// Calls that miss at the same moment each load. Where a load is dear and many may
    /// ask at once, have one task load ahead of the entry's end.
    ///
    /// # Errors
    ///
    /// Returns the loader's error.
    pub async fn get_or_load<T, E, F, Fut>(&self, key: &str, load: F) -> Result<T, E>
    where
        T: Serialize + DeserializeOwned + Sync,
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, E>>,
    {
        match self.get(key).await {
            Ok(Some(value)) => return Ok(value),
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(%error, "cache read failed, loading instead");
                return load().await;
            }
        }
        let value = load().await?;
        if let Err(error) = self.set(key, &value).await {
            tracing::warn!(%error, "cache write failed");
        }
        Ok(value)
    }
}

#[cfg(test)]
#[expect(
    clippy::integer_division,
    reason = "RCA-SCOPE-4: tests may use plain operators"
)]
mod tests {
    use super::*;

    const LIVE: Duration = Duration::from_mins(1);

    #[test]
    fn an_entry_is_sized_by_its_key_and_value() {
        assert_eq!(size_of("ab", "cde"), Some(5 + ENTRY_OVERHEAD));
    }

    fn memory() -> Cache {
        Cache::memory("svc", LIVE).unwrap()
    }

    #[tokio::test]
    async fn the_memory_cache_stores_like_redis() {
        let cache = memory();
        assert_eq!(cache.get::<u32>("a").await.unwrap(), None);
        cache.set("a", &7_u32).await.unwrap();
        assert_eq!(cache.get::<u32>("a").await.unwrap(), Some(7));
        assert!(cache.exists("a").await.unwrap());
        assert!(cache.delete("a").await.unwrap());
        assert!(!cache.delete("a").await.unwrap());
        assert!(!cache.exists("a").await.unwrap());
        cache.ping().await.unwrap();
    }

    #[tokio::test]
    async fn clones_of_a_memory_cache_share_it() {
        let cache = memory();
        cache.clone().set("a", &1_u32).await.unwrap();
        assert_eq!(cache.get::<u32>("a").await.unwrap(), Some(1));
    }

    #[tokio::test]
    async fn the_memory_cache_refuses_a_zero_ttl() {
        assert!(matches!(
            Cache::memory("svc", Duration::ZERO),
            Err(Error::InvalidTtl)
        ));
        assert!(matches!(
            memory().set_with_ttl("a", &1_u32, Duration::ZERO).await,
            Err(Error::InvalidTtl)
        ));
    }

    #[tokio::test]
    async fn the_memory_cache_loads_on_a_miss_only() {
        let cache = memory();
        let first: Result<u32, ()> = cache.get_or_load("a", || async { Ok(1) }).await;
        let second: Result<u32, ()> = cache.get_or_load("a", || async { Ok(2) }).await;
        assert_eq!((first, second), (Ok(1), Ok(1)));
    }

    #[test]
    fn an_expired_entry_is_gone_and_its_bytes_are_returned() {
        let mut memory = Memory::default();
        let now = Instant::now();
        memory.insert("k", "value".to_string(), now + LIVE, now);
        assert_eq!(memory.get("k", now).as_deref(), Some("value"));
        assert_eq!(memory.get("k", now + LIVE), None);
        assert_eq!(memory.bytes, 0);
    }

    #[test]
    fn deleting_an_expired_entry_returns_false_and_reclaims_its_budget() {
        let mut memory = Memory::default();
        let now = Instant::now();
        memory.insert("k", String::new(), now + LIVE, now);
        assert_eq!(memory.bytes, 257);
        assert!(!memory.remove("k", now + LIVE));
        assert_eq!(memory.bytes, 0);
        assert!(memory.entries.is_empty());
    }

    #[test]
    fn replacing_an_entry_counts_only_the_new_one() {
        let mut memory = Memory::default();
        let now = Instant::now();
        memory.insert("k", "long value".to_string(), now + LIVE, now);
        memory.insert("k", "v".to_string(), now + LIVE, now);
        assert_eq!(memory.bytes, 2 + ENTRY_OVERHEAD);
    }

    #[test]
    fn the_memory_cache_never_holds_more_than_its_limit() {
        let mut memory = Memory::default();
        let now = Instant::now();
        let half = "x".repeat(MEMORY_LIMIT / 2);
        for key in ["a", "b", "c", "d"] {
            memory.insert(key, half.clone(), now + LIVE, now);
            assert!(memory.bytes <= MEMORY_LIMIT);
        }
        assert_eq!(memory.get("d", now).as_deref(), Some(half.as_str()));
        memory.insert("big", "x".repeat(MEMORY_LIMIT + 1), now + LIVE, now);
        assert_eq!(memory.get("big", now), None);
    }

    #[test]
    fn stale_entries_go_before_live_ones() {
        let mut memory = Memory::default();
        let now = Instant::now();
        let later = now + Duration::from_secs(5);
        // Two that fit together, so only the third fills the cache.
        let most = "x".repeat(MEMORY_LIMIT / 2 - ENTRY_OVERHEAD - 64);
        memory.insert("stale", most.clone(), later, now);
        memory.insert("live", most, now + LIVE, now);
        assert_eq!(memory.entries.len(), 2, "both fit");
        // At `later` the first has expired, exactly, and goes to make room.
        memory.insert("new", "y".repeat(256), later + LIVE, later);
        assert!(memory.entries.contains_key("live"));
        assert!(memory.entries.contains_key("new"));
        assert!(!memory.entries.contains_key("stale"));
    }

    #[test]
    fn an_entry_of_exactly_the_limit_and_a_cache_filled_to_it_are_kept() {
        let now = Instant::now();
        let mut memory = Memory::default();
        memory.insert(
            "k",
            "x".repeat(MEMORY_LIMIT - ENTRY_OVERHEAD - 1),
            now + LIVE,
            now,
        );
        assert_eq!(memory.bytes, MEMORY_LIMIT);
        assert!(memory.entries.contains_key("k"));

        let mut memory = Memory::default();
        let half = "x".repeat(MEMORY_LIMIT / 2 - ENTRY_OVERHEAD - 1);
        memory.insert("a", half.clone(), now + LIVE, now);
        memory.insert("b", half, now + LIVE, now);
        assert_eq!(memory.bytes, MEMORY_LIMIT);
        assert_eq!(
            memory.entries.len(),
            2,
            "full to the byte, and nothing dropped"
        );
    }

    #[test]
    fn the_limits_are_those_the_spec_names() {
        // RDS-6: at most 32 MB; and a TTL too large for the clock is held a year.
        assert_eq!(MEMORY_LIMIT, 33_554_432);
        assert_eq!(MEMORY_MAX_TTL.as_secs(), 31_536_000);
    }

    #[test]
    fn a_tally_that_does_not_add_up_clears_the_cache() {
        let mut memory = Memory::default();
        let now = Instant::now();
        memory.insert("a", "bb".to_string(), now + LIVE, now);
        memory.insert("c", "dd".to_string(), now + LIVE, now);
        assert_eq!(memory.bytes, 6 + 2 * ENTRY_OVERHEAD);
        // A removal that takes more than the tally holds is a tally gone wrong.
        memory.bytes = 1;
        assert!(memory.remove("a", now));
        assert!(memory.entries.is_empty(), "the cache starts again");
        assert_eq!(memory.bytes, 0);
        assert!(!memory.remove("a", now), "there is nothing left to remove");
    }

    #[tokio::test]
    async fn a_ttl_past_what_an_instant_holds_is_held_for_as_long_as_the_cache_holds_anything() {
        let cache = memory();
        cache
            .set_with_ttl("long", &7_u32, Duration::from_secs(u64::MAX / 2))
            .await
            .unwrap();
        assert_eq!(cache.get::<u32>("long").await.unwrap(), Some(7));
    }

    #[test]
    fn keys_carry_the_prefix() {
        assert_eq!(full_key("svc", "a"), "svc:a");
        assert_eq!(full_key("", "a"), "a");
    }

    #[test]
    fn a_zero_ttl_is_refused() {
        assert!(matches!(ttl_millis(Duration::ZERO), Err(Error::InvalidTtl)));
        assert!(matches!(
            ttl_millis(Duration::from_micros(999)),
            Err(Error::InvalidTtl)
        ));
    }

    #[test]
    fn ttls_are_in_milliseconds() {
        assert_eq!(ttl_millis(Duration::from_secs(2)).unwrap(), 2_000);
    }

    #[test]
    fn a_huge_ttl_is_the_longest_redis_takes() {
        assert_eq!(REDIS_MAX_TTL_MILLIS, 4_611_686_018_427_387_904);
        assert_eq!(ttl_millis(Duration::MAX).unwrap(), REDIS_MAX_TTL_MILLIS);
        let past = Duration::from_millis(REDIS_MAX_TTL_MILLIS + 1);
        assert_eq!(ttl_millis(past).unwrap(), REDIS_MAX_TTL_MILLIS);
        let under = Duration::from_millis(REDIS_MAX_TTL_MILLIS - 1);
        assert_eq!(ttl_millis(under).unwrap(), REDIS_MAX_TTL_MILLIS - 1);
    }

    #[test]
    fn stored_values_decode() {
        assert_eq!(decode::<u32>(Some("7")), Some(7));
    }

    #[test]
    fn a_missing_value_is_a_miss() {
        assert_eq!(decode::<u32>(None), None);
    }

    #[test]
    fn an_unreadable_value_is_a_miss() {
        assert_eq!(decode::<u32>(Some("not json")), None);
    }

    thread_local! {
        /// What this thread has logged, as each event's message and fields.
        static LOGGED: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    /// Record every event from here on into its thread's [`LOGGED`], and forget what
    /// this thread logged before. The recorder is the global default: one set only for
    /// a thread can miss an event, as `tracing` caches whether a call site is wanted
    /// for all threads at once, and another test can ask first.
    fn record_logs() {
        static SET: std::sync::Once = std::sync::Once::new();
        SET.call_once(|| {
            tracing::subscriber::set_global_default(Recorder).expect("no other recorder");
        });
        // A call site first reached before the recorder was set may still be cached as
        // wanted by no one.
        tracing::callsite::rebuild_interest_cache();
        LOGGED.with(|logged| logged.borrow_mut().clear());
    }

    fn logged() -> Vec<String> {
        LOGGED.with(|logged| logged.borrow().clone())
    }

    struct Recorder;

    struct Line<'a>(&'a mut String);

    impl tracing::field::Visit for Line<'_> {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            use std::fmt::Write;
            let _ = write!(self.0, " {}={value:?}", field.name());
        }
    }

    impl tracing::Subscriber for Recorder {
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            let mut line = String::new();
            event.record(&mut Line(&mut line));
            LOGGED.with(|logged| logged.borrow_mut().push(line));
        }
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
    }

    /// A key that names a person, and a value that only its owner should see.
    const PERSON: &str = "person:ana@example.com";
    const SECRET: &str = "s3cret-diagnosis";

    fn assert_named_neither(lines: &[String]) {
        assert!(!lines.is_empty(), "nothing was logged");
        for line in lines {
            assert!(
                !line.contains("ana@example.com"),
                "a key was logged: {line}"
            );
            assert!(!line.contains(SECRET), "a value was logged: {line}");
        }
    }

    #[tokio::test]
    async fn an_unreadable_entry_is_logged_without_its_key_or_value() {
        record_logs();
        let cache = memory();
        let Backend::Memory(held) = &cache.backend else {
            panic!("a memory cache")
        };
        let now = Instant::now();
        Backend::with_memory(held, |held| {
            held.insert(
                &cache.key(PERSON),
                format!("{{\"note\": \"{SECRET}\" unterminated"),
                now + LIVE,
                now,
            );
        });

        assert_eq!(cache.get::<serde_json::Value>(PERSON).await.unwrap(), None);
        let loaded: Result<u32, ()> = cache.get_or_load(PERSON, || async { Ok(1) }).await;
        assert_eq!(loaded, Ok(1));
        assert_named_neither(&logged());
    }

    #[tokio::test]
    async fn a_failed_cache_write_is_logged_without_its_key_or_value() {
        record_logs();
        // JSON has no key that is not text, so this cannot be stored.
        let unstorable = || async {
            Ok::<_, ()>(std::collections::HashMap::from([(
                (1_u8, 2_u8),
                SECRET.to_string(),
            )]))
        };

        let loaded = memory().get_or_load(PERSON, unstorable).await.unwrap();
        assert_eq!(loaded[&(1, 2)], SECRET);
        assert_named_neither(&logged());
    }

    #[tokio::test]
    async fn a_tenants_cache_sees_only_that_tenants_keys() {
        let cache = memory();
        let acme = cache.for_tenant("acme").unwrap();
        let globex = cache.for_tenant("globex").unwrap();
        acme.set("report", &1_i32).await.unwrap();
        globex.set("report", &2_i32).await.unwrap();
        cache.set("report", &3_i32).await.unwrap();
        assert_eq!(acme.get::<i32>("report").await.unwrap(), Some(1_i32));
        assert_eq!(globex.get::<i32>("report").await.unwrap(), Some(2_i32));
        assert_eq!(cache.get::<i32>("report").await.unwrap(), Some(3_i32));
        assert!(acme.delete("report").await.unwrap());
        assert_eq!(globex.get::<i32>("report").await.unwrap(), Some(2_i32));
        assert_eq!(acme.tenant(), Some("acme"));
        assert_eq!(cache.tenant(), None);
    }

    #[test]
    fn no_key_of_the_service_is_ever_a_tenants() {
        let cache = memory();
        let acme = cache.for_tenant("acme").unwrap();
        assert_eq!(acme.key("x"), "svc#acme:x");
        // Whatever an unscoped key holds, it starts `svc:`, and a tenant's `svc#`.
        for key in ["#acme:x", "acme:x", ":x", "svc#acme:x"] {
            assert_ne!(cache.key(key), acme.key("x"), "{key}");
        }
        // Nor is one tenant's key another's, as a tenant id holds no `:`.
        let a = cache.for_tenant("a").unwrap();
        assert_ne!(a.key("b:x"), cache.for_tenant("a-b").unwrap().key("x"));
    }

    #[test]
    fn a_tenants_cache_needs_a_tenant_id_a_prefix_and_no_tenant_yet() {
        let cache = memory();
        for tenant in [
            "",
            "Acme",
            "-acme",
            "acme-",
            "acme:x",
            "acme#x",
            &"a".repeat(64),
        ] {
            assert!(
                matches!(cache.for_tenant(tenant), Err(Error::TenantScope(_))),
                "{tenant}"
            );
        }
        let acme = cache.for_tenant("acme").unwrap();
        assert!(matches!(
            acme.for_tenant("globex"),
            Err(Error::TenantScope(_))
        ));
        let bare = Cache::memory("", LIVE).unwrap();
        assert!(matches!(
            bare.for_tenant("acme"),
            Err(Error::TenantScope(_))
        ));
    }

    #[test]
    fn settings_never_show_the_password_in_their_url() {
        for (url, shown) in [
            (
                "redis://:hunter2@cache:6379/0",
                "redis://REDACTED@cache:6379/0",
            ),
            (
                "rediss://app:hunter2@cache.example.org",
                "rediss://REDACTED@cache.example.org",
            ),
            ("redis://cache:6379", "redis://cache:6379"),
            ("redis://cache/0?name=a@b", "redis://cache/0?name=a@b"),
            ("not a url", "not a url"),
            (
                "unix:///run/redis.sock?db=1&pass=hunter2",
                "unix:///run/redis.sock?db=1&pass=REDACTED",
            ),
            (
                "unix:/run/redis.sock?user=app&pass=hunter2@",
                "unix:/run/redis.sock?user=REDACTED&pass=REDACTED",
            ),
            (
                "unix:///run/redis.sock?p%61ss=hunter2",
                "unix:///run/redis.sock?p%61ss=REDACTED",
            ),
            // A password that was not percent-encoded.
            ("redis://:hunter2/x@cache", "redis://REDACTED@cache"),
            ("redis://:hunter2?x@cache", "redis://REDACTED@cache"),
            ("redis://:hunter2#x@cache", "redis://REDACTED@cache"),
            (":hunter2@cache:6379", "REDACTED@cache:6379"),
            // A password holding a `?` before what reads as a query's pair.
            ("redis://:hunter2?a=hunter2@cache", "redis://REDACTED@cache"),
            (
                "redis://app:hunter2?a=hunter2@cache:6379/0",
                "redis://REDACTED@cache:6379/0",
            ),
            (":hunter2?a=hunter2@cache", "REDACTED@cache"),
        ] {
            let config = CacheConfig::new(url, "svc", LIVE);
            let text = format!("{config:?}");
            assert!(text.contains(&format!("url: {shown:?}")), "{text}");
            assert!(!text.contains("hunter2"), "{text}");
        }
        let config = CacheConfig::new("rediss://:hunter2@cache.example:6379", "svc", LIVE);
        let summary = config.redacted_settings("APP");
        assert!(summary.contains(&(
            "APP_REDIS_URL".to_string(),
            "rediss://REDACTED@cache.example:6379".to_string()
        )));
        assert!(summary.contains(&("APP_REDIS_PREFIX".to_string(), "svc".to_string())));
        for (_, v) in &summary {
            assert!(!v.contains("hunter2"), "{v}");
        }
    }

    #[test]
    fn a_cache_shows_its_prefix_tenant_and_ttl_and_nothing_of_its_connection() {
        let cache = memory().for_tenant("acme").unwrap();
        let text = format!("{cache:?}");
        assert!(
            text.starts_with(r#"Cache { prefix: "svc", tenant: Some("acme"), default_ttl: 60s"#),
            "{text}"
        );
        assert!(!text.contains("Memory"), "{text}");
    }

    #[test]
    fn memory_cache_skips_oversized_entries_and_resets_when_full_of_live_entries() {
        let mut mem = Memory::default();
        let now = Instant::now();
        let expires = now + LIVE;

        // An entry larger than MEMORY_LIMIT is silently ignored rather than stored.
        let oversized = "x".repeat(MEMORY_LIMIT + 1);
        mem.insert("too-big", oversized, expires, now);
        assert_eq!(mem.get("too-big", now), None);

        // Filling with live entries past MEMORY_LIMIT clears the table and keeps the newest entry.
        let chunk = "a".repeat(MEMORY_LIMIT / 2);
        mem.insert("first", chunk.clone(), expires, now);
        mem.insert("second", chunk.clone(), expires, now);
        assert_eq!(mem.get("first", now), None);
        assert_eq!(mem.get("second", now).as_deref(), Some(chunk.as_str()));
    }
}
