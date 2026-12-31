//! Diesel pooling, migrations, and test resets, with no C client library.
//!
//! This uses `diesel-async`, so there is no `libpq` to link. It holds the operations every service repeats, and a service
//! writes its own queries with Diesel as usual.
//!
//! ```ignore
//! use axa_postgres_diesel::{PoolConfig, connect, migrate};
//! use diesel_migrations::{EmbeddedMigrations, embed_migrations};
//!
//! const MIGRATIONS: EmbeddedMigrations = embed_migrations!();
//!
//! let pool = connect(&PoolConfig::new("postgres://localhost/app")).await?;
//! migrate(&pool, MIGRATIONS).await?;
//! ```
//!
//! # TLS
//!
//! Connections negotiate TLS with `Rustls`, trusting the standard web roots.
//! The connection string's `sslmode` decides how strict that is, and in
//! production it should say `sslmode=require`, because the `prefer` default
//! falls back to plain text when a server offers no TLS. Every TLS connection has
//! its certificate's chain and host name checked, so `verify-ca` and `verify-full`
//! are taken, and do the same as `require`.
//!
//! A database behind a private certificate authority needs a custom connection
//! setup, which [`pool_with_tls`] accepts.

use std::{
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use deadpool::Runtime;
pub use diesel;
use diesel::{
    ConnectionError, ConnectionResult, QueryableByName,
    migration::MigrationSource,
    pg::Pg,
    result::{DatabaseErrorKind, Error as QueryError},
    sql_types::{Bool, Text},
};
pub use diesel_async;
use diesel_async::{
    AsyncConnection, AsyncMigrationHarness, AsyncPgConnection, RunQueryDsl, TransactionManager,
    pooled_connection::{
        AsyncDieselConnectionManager, ManagerConfig,
        deadpool::{BuildError, Hook, HookError, Object, Pool as DeadPool, PoolError},
    },
};
pub use diesel_migrations;
use diesel_migrations::MigrationHarness;
use tokio_postgres_rustls::MakeRustlsConnect;

/// A connection pool.
pub type Pool = DeadPool<AsyncPgConnection>;

/// A pooled connection.
pub type Connection = Object<AsyncPgConnection>;

/// A failure in this crate.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The pool could not be built.
    #[error(transparent)]
    Build(#[from] BuildError),
    /// No connection could be had.
    #[error(transparent)]
    Pool(#[from] PoolError),
    /// A query failed.
    #[error(transparent)]
    Query(#[from] QueryError),
    /// A migration failed.
    #[error("migration failed: {0}")]
    Migration(String),
    /// A table or type name was refused by [`quote_identifier`].
    #[error("invalid identifier: {0}")]
    InvalidIdentifier(String),
}

/// Pool settings. The connection string is left out of the `Debug` text, as it may
/// hold a password.
#[derive(Clone, PartialEq, Eq)]
pub struct PoolConfig {
    /// Connection string.
    pub uri: String,
    /// Largest number of connections.
    pub max_connections: usize,
    /// How long a caller waits for a connection, whether a free one or a new one,
    /// before it gets an error.
    pub wait_timeout: Duration,
    /// Postgres's `statement_timeout` on every connection, in milliseconds. `0` sets
    /// none.
    pub statement_timeout_ms: u64,
    /// Postgres's `application_name` on every connection, so `pg_stat_activity` says
    /// which service a query came from. Empty sets none.
    pub application_name: String,
    /// Open every transaction read-only, as for a read replica or a reporting
    /// service, so that a write is refused by the database.
    pub read_only: bool,
}

impl std::fmt::Debug for PoolConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PoolConfig")
            .field("max_connections", &self.max_connections)
            .field("wait_timeout", &self.wait_timeout)
            .field("statement_timeout_ms", &self.statement_timeout_ms)
            .field("application_name", &self.application_name)
            .field("read_only", &self.read_only)
            .finish_non_exhaustive()
    }
}

impl PoolConfig {
    /// Settings for `uri` with a small pool.
    #[must_use]
    pub fn new(uri: impl Into<String>) -> Self {
        Self {
            uri: uri.into(),
            max_connections: 10,
            wait_timeout: Duration::from_secs(5),
            statement_timeout_ms: 0,
            application_name: String::new(),
            read_only: false,
        }
    }
}

/// TLS settings trusting the standard web roots, as [`connect`] uses. Pass them to
/// [`pool_with_tls`] to build a pool that connects only when first used. They run on
/// aws-lc-rs, and with the `post-quantum-cryptography` feature offer the hybrid
/// `X25519MLKEM768` first.
///
/// # Errors
///
/// Fails when `rustls` refuses the protocol versions, which it does not for its own
/// defaults.
pub fn web_tls() -> Result<rustls::ClientConfig, rustls::Error> {
    let roots = rustls::RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let provider = rustls::crypto::aws_lc_rs::default_provider();
    Ok(
        rustls::ClientConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_no_client_auth(),
    )
}

/// `uri` with an `sslmode` of `verify-ca` or `verify-full` as `require`, the strictest
/// that `tokio-postgres` reads. Nothing is lost by it: `tls` decides what is checked, and
/// [`web_tls`] checks the certificate's chain and its host name for every connection.
fn driver_uri(uri: &str) -> String {
    let (base, fragment) = uri
        .split_once('#')
        .map_or((uri, None), |(base, fragment)| (base, Some(fragment)));
    let Some((address, query)) = base.split_once('?') else {
        return uri.to_string();
    };
    let query: Vec<&str> = query
        .split('&')
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            let strict = decode_param_name(name).as_deref() == Some("sslmode")
                && matches!(
                    decode_param_name(value).as_deref(),
                    Some("verify-ca" | "verify-full")
                );
            if strict { "sslmode=require" } else { pair }
        })
        .collect();
    let fragment = fragment.map_or(String::new(), |fragment| format!("#{fragment}"));
    format!("{address}?{}{fragment}", query.join("&"))
}

/// Open one connection using `tls`.
async fn establish(uri: String, tls: rustls::ClientConfig) -> ConnectionResult<AsyncPgConnection> {
    let (client, connection) =
        tokio_postgres::connect(&driver_uri(&uri), MakeRustlsConnect::new(tls))
            .await
            .map_err(|error| ConnectionError::BadConnection(error.to_string()))?;
    AsyncPgConnection::try_from_client_and_connection(client, connection).await
}

impl PoolConfig {
    /// The connection string with the session settings added, as every connection
    /// [`connect`] opens uses.
    ///
    /// # Errors
    ///
    /// When the URL sets `options` already and a statement timeout or read-only mode
    /// is set here too, or when the application name is not one Postgres keeps as it
    /// is.
    pub fn connection_uri(&self) -> Result<String, Error> {
        session_uri(
            &self.uri,
            self.statement_timeout_ms,
            &self.application_name,
            self.read_only,
        )
        .map_err(|problem| Error::Query(QueryError::QueryBuilderError(problem.into())))
    }
}

/// `uri` with each session setting added as a libpq connection parameter, so that
/// every connection the pool opens starts with them, at no extra round trip:
/// `statement_timeout` and `default_transaction_read_only` in `options`, and
/// `application_name`.
///
/// An `application_name` the URL already names is kept. `options` the URL already
/// names, with a setting here to add, is refused, rather than either one silently
/// replacing the other.
fn session_uri(
    uri: &str,
    statement_timeout_ms: u64,
    application_name: &str,
    read_only: bool,
) -> Result<String, String> {
    let mut options = Vec::new();
    if statement_timeout_ms > 0 {
        options.push(format!("-c statement_timeout={statement_timeout_ms}"));
    }
    if read_only {
        options.push("-c default_transaction_read_only=on".to_string());
    }
    let mut params = Vec::new();
    if !options.is_empty() {
        if has_param(uri, "options") {
            return Err(
                "the connection URL sets options already: set the statement timeout and \
                 read-only mode there, or here, not both"
                    .to_string(),
            );
        }
        params.push(("options", options.join(" ")));
    }
    if !application_name.is_empty() && !has_param(uri, "application_name") {
        if !is_application_name(application_name) {
            return Err(
                "an application name is ASCII letters, digits, `_`, `.`, and `-`, at most 63"
                    .to_string(),
            );
        }
        params.push(("application_name", application_name.to_string()));
    }
    if params.is_empty() {
        return Ok(uri.to_string());
    }
    let (base, fragment) = uri
        .split_once('#')
        .map_or((uri, None), |(b, f)| (b, Some(f)));
    let separator = if base.contains('?') { '&' } else { '?' };
    let query: Vec<String> = params
        .iter()
        .map(|(name, value)| format!("{name}={}", percent_encode(value)))
        .collect();
    match fragment {
        Some(fragment) => Ok(format!("{base}{separator}{}#{fragment}", query.join("&"))),
        None => Ok(format!("{base}{separator}{}", query.join("&"))),
    }
}

/// Decode percent-escapes in a parameter's name or value, failing closed (`None`) on invalid `%`.
fn decode_param_name(raw: &str) -> Option<String> {
    if !raw.contains('%') {
        return Some(raw.to_string());
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0_usize;
    while let Some(&byte) = bytes.get(index) {
        if byte == b'%' {
            let hi = bytes.get(index.checked_add(1)?).copied()?;
            let lo = bytes.get(index.checked_add(2)?).copied()?;
            if !(hi.is_ascii_hexdigit() && lo.is_ascii_hexdigit()) {
                return None;
            }
            let hex = [hi, lo];
            let decoded = std::str::from_utf8(&hex)
                .ok()
                .and_then(|s| u8::from_str_radix(s, 16).ok())?;
            out.push(decoded);
            index = index.checked_add(3)?;
        } else {
            out.push(byte);
            index = index.checked_add(1)?;
        }
    }
    String::from_utf8(out).ok()
}

/// Whether the query of `uri` names `name`, treating percent-encoded keys equivalently and
/// failing closed on malformed `%` escapes.
fn has_param(uri: &str, name: &str) -> bool {
    let base = uri.split_once('#').map_or(uri, |(before, _)| before);
    base.split_once('?').is_some_and(|(_, query)| {
        query.split('&').any(|pair| {
            let raw_key = pair.split('=').next().unwrap_or("");
            decode_param_name(raw_key).is_none_or(|key| key == name)
        })
    })
}

/// Whether `name` is an application name Postgres keeps as it is: ASCII letters,
/// digits, `_`, `.`, and `-`, from 1 to 63 bytes.
fn is_application_name(name: &str) -> bool {
    (1..=63).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
}

/// `value` with every byte but the unreserved ones percent-encoded.
fn percent_encode(value: &str) -> String {
    use std::fmt::Write as _;
    let mut encoded = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

/// Build a pool using `tls`, without connecting yet.
///
/// # Errors
///
/// Fails when the pool's settings are invalid.
pub fn pool_with_tls(config: &PoolConfig, tls: rustls::ClientConfig) -> Result<Pool, Error> {
    let mut setup = ManagerConfig::default();
    setup.custom_setup = Box::new(move |uri| {
        let uri = uri.to_string();
        let tls = tls.clone();
        Box::pin(establish(uri, tls))
    });
    let manager = AsyncDieselConnectionManager::new_with_config(config.connection_uri()?, setup);
    // With no limit, a caller waits for ever behind a pool that is all in use.
    Ok(Pool::builder(manager)
        .max_size(config.max_connections)
        .wait_timeout(Some(config.wait_timeout))
        .create_timeout(Some(config.wait_timeout))
        .runtime(Runtime::Tokio1)
        // Retire a connection whose cached statements a migration has made stale.
        .pre_recycle(Hook::sync_fn(|_connection, metrics| {
            if opened_before_last_stale_plan(metrics.created) {
                Err(HookError::message("opened before a stale plan"))
            } else {
                Ok(())
            }
        }))
        .build()?)
}

/// When this process first needed a clock for stale plans.
static EPOCH: OnceLock<Instant> = OnceLock::new();

/// Nanoseconds after [`EPOCH`] that a stale plan was last seen, plus one, or `0` for
/// never.
static LAST_STALE_PLAN: AtomicU64 = AtomicU64::new(0);

fn epoch() -> Instant {
    *EPOCH.get_or_init(Instant::now)
}

/// Whether `error` is Postgres refusing a statement this connection prepared before a
/// migration changed what it returns: "cached plan must not change result type",
/// under SQLSTATE `0A000`, which Diesel does not pass on. Each pooled connection that
/// cached the statement fails so once, and a fresh connection does not.
#[must_use]
pub fn is_stale_plan(error: &QueryError) -> bool {
    matches!(
        error,
        QueryError::DatabaseError(DatabaseErrorKind::Unknown, info)
            if info.message().contains("cached plan must not change result type")
    )
}

/// Record `error` if it is a stale plan, so that every connection opened before now is
/// retired when next taken from the pool, from every pool [`connect`] or
/// [`pool_with_tls`] built in this process, and the next attempt runs on a fresh one.
/// Returns whether it was. `axa::Error` calls this for every Diesel error it answers,
/// so a service that turns Diesel errors into it needs nothing more.
pub fn note_stale_plan(error: &QueryError) -> bool {
    if !is_stale_plan(error) {
        return false;
    }
    // A time that does not fit a `u64` of nanoseconds is not recorded.
    if let Some(mark) = u64::try_from(epoch().elapsed().as_nanos())
        .ok()
        .and_then(|since| since.checked_add(1))
    {
        LAST_STALE_PLAN.fetch_max(mark, Ordering::SeqCst);
    }
    true
}

/// Whether a connection opened at `created` was opened at or before the last stale
/// plan.
fn opened_before_last_stale_plan(created: Instant) -> bool {
    opened_before(
        AtomicU64::load(&LAST_STALE_PLAN, Ordering::SeqCst),
        created
            .checked_duration_since(epoch())
            .unwrap_or(Duration::ZERO),
    )
}

/// Whether a connection opened at `opened` since [`EPOCH`] was opened at or before
/// `last`, as [`LAST_STALE_PLAN`] holds it. One opened before the epoch counts as
/// opened at it.
fn opened_before(last: u64, opened: Duration) -> bool {
    if last == 0 {
        return false;
    }
    opened <= Duration::from_nanos(last.checked_sub(1).unwrap_or(0))
}

/// Open a pool and prove it works with one connection.
///
/// # Errors
///
/// Fails when the database cannot be reached.
pub async fn connect(config: &PoolConfig) -> Result<Pool, Error> {
    let tls =
        web_tls().map_err(|error| Error::Query(QueryError::QueryBuilderError(Box::new(error))))?;
    let pool = pool_with_tls(config, tls)?;
    ping(&pool).await?;
    Ok(pool)
}

/// Check that the database answers.
///
/// # Errors
///
/// Fails when it does not.
pub async fn ping(pool: &Pool) -> Result<(), Error> {
    let mut connection = pool.get().await?;
    diesel::sql_query("SELECT 1")
        .execute(&mut connection)
        .await?;
    Ok(())
}

/// Whether an error is a violated unique constraint, which a service usually
/// reports as `409` rather than `500`.
#[must_use]
pub fn is_unique_violation(error: &QueryError) -> bool {
    matches!(
        error,
        QueryError::DatabaseError(DatabaseErrorKind::UniqueViolation, _)
    )
}

/// Quote a table or type name for use in SQL.
///
/// Identifiers cannot be bound as parameters, so this is the one place names
/// reach SQL as text. Only lowercase ASCII letters, digits, and underscores
/// are accepted, starting with a letter or underscore.
///
/// ```
/// assert_eq!(axa_postgres_diesel::quote_identifier("users").as_deref(), Some("\"users\""));
/// assert_eq!(axa_postgres_diesel::quote_identifier("users; DROP TABLE x"), None);
/// ```
#[must_use]
pub fn quote_identifier(name: &str) -> Option<String> {
    let mut chars = name.chars();
    let first = chars.next()?;
    let valid = (first.is_ascii_lowercase() || first == '_')
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    valid.then(|| format!("\"{name}\""))
}

/// Quote every name, failing on the first one [`quote_identifier`] refuses.
fn quote_all<S: AsRef<str>>(names: &[S]) -> Result<Vec<String>, Error> {
    names
        .iter()
        .map(|name| {
            quote_identifier(name.as_ref())
                .ok_or_else(|| Error::InvalidIdentifier(name.as_ref().to_string()))
        })
        .collect()
}

/// Held while migrations are applied or reverted, so that processes booting together take
/// turns. It spells `axa_migr`.
const MIGRATION_LOCK: i64 = 0x6178_615f_6d69_6772;

/// Run the migration harness on a connection that holds [`MIGRATION_LOCK`]. It is taken
/// out of the pool, so it closes, and lets the lock go, however this ends.
async fn with_locked_harness<T, F>(pool: &Pool, work: F) -> Result<T, Error>
where
    T: Send + 'static,
    F: FnOnce(&mut AsyncMigrationHarness<AsyncPgConnection>) -> Result<T, String> + Send + 'static,
{
    // A blocking SELECT would hold a snapshot needed by the concurrent
    // index builder. Wait between attempts outside the database.
    #[derive(QueryableByName)]
    struct Attempt {
        #[diesel(sql_type = Bool)]
        held: bool,
    }
    let mut connection = Object::take(pool.get().await?);
    loop {
        let attempt: Attempt = diesel::sql_query(format!(
            "SELECT pg_try_advisory_lock({MIGRATION_LOCK}) AS held"
        ))
        .get_result(&mut connection)
        .await?;
        if attempt.held {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::task::spawn_blocking(move || work(&mut AsyncMigrationHarness::new(connection)))
        .await
        .map_err(|error| Error::Migration(error.to_string()))?
        .map_err(Error::Migration)
}

/// Apply pending migrations, returning how many ran.
///
/// Processes that call this together take turns, on a connection beside the pool's.
///
/// # Errors
///
/// Fails when a migration fails.
pub async fn migrate<M>(pool: &Pool, migrations: M) -> Result<usize, Error>
where
    M: MigrationSource<Pg> + Send + 'static,
{
    with_locked_harness(pool, move |harness| {
        harness
            .run_pending_migrations(migrations)
            .map(|applied| applied.len())
            .map_err(|error| error.to_string())
    })
    .await
}

/// Revert the newest `steps` migrations, returning how many were reverted.
///
/// # Errors
///
/// Fails when a down migration fails.
pub async fn revert<M>(pool: &Pool, migrations: M, steps: usize) -> Result<usize, Error>
where
    M: MigrationSource<Pg> + Clone + Send + 'static,
{
    with_locked_harness(pool, move |harness| {
        for reverted in 0..steps {
            let applied = harness
                .applied_migrations()
                .map_err(|error| error.to_string())?;
            if applied.is_empty() {
                return Ok(reverted);
            }
            harness
                .revert_last_migration(migrations.clone())
                .map_err(|error| error.to_string())?;
        }
        Ok(steps)
    })
    .await
}

/// The names of migrations that have not run. This leaves a missing history table absent.
///
/// # Errors
///
/// Fails on a database error.
pub async fn pending<M>(pool: &Pool, migrations: M) -> Result<Vec<String>, Error>
where
    M: MigrationSource<Pg> + Send + 'static,
{
    // Diesel's harness installs its history table even for a pending check.
    // Read versions directly so readiness works before the first migration.
    let mut connection = pool.get().await?;
    let history = diesel::sql_query(
        "SELECT 'history'::text AS name
         WHERE to_regclass('__diesel_schema_migrations') IS NOT NULL",
    )
    .load::<Name>(&mut connection)
    .await?;
    let applied = if history.is_empty() {
        Vec::new()
    } else {
        diesel::sql_query("SELECT version AS name FROM __diesel_schema_migrations")
            .load::<Name>(&mut connection)
            .await?
    };
    drop(connection);

    // A file-based source can do blocking I/O.
    tokio::task::spawn_blocking(move || {
        let files = migrations
            .migrations()
            .map_err(|error| Error::Migration(error.to_string()))?;
        // Match the harness's version ordering and its last-file-wins rule.
        let mut pending = std::collections::BTreeMap::new();
        for file in files {
            pending.insert(file.name().version().to_string(), file.name().to_string());
        }
        for version in applied {
            pending.remove(&version.name);
        }
        Ok(pending.into_values().collect())
    })
    .await
    .map_err(|error| Error::Migration(error.to_string()))?
}

/// Empty `tables`, restarting their sequences. Each name goes through
/// [`quote_identifier`].
///
/// # Errors
///
/// Fails on an invalid name or a database error.
pub async fn truncate<S: AsRef<str>>(pool: &Pool, tables: &[S]) -> Result<(), Error> {
    if tables.is_empty() {
        return Ok(());
    }
    let tables = quote_all(tables)?.join(", ");
    let mut connection = pool.get().await?;
    diesel::sql_query(format!("TRUNCATE {tables} RESTART IDENTITY CASCADE"))
        .execute(&mut connection)
        .await?;
    Ok(())
}

/// Whether `name` is a custom setting a service may set for row-level security: two or
/// more parts of lower-case ASCII letters, digits, and underscores, joined by dots, such
/// as `app.tenant`. A name with no dot is Postgres's own, such as `role` or
/// `search_path`, which this never sets.
///
/// ```
/// assert!(axa_postgres_diesel::is_custom_setting("app.tenant"));
/// assert!(!axa_postgres_diesel::is_custom_setting("search_path"));
/// ```
#[must_use]
pub fn is_custom_setting(name: &str) -> bool {
    let parts: Vec<&str> = name.split('.').collect();
    name.len() <= 63
        && parts.len() >= 2
        && parts.iter().all(|part| {
            part.chars()
                .next()
                .is_some_and(|first| first.is_ascii_lowercase() || first == '_')
                && part
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        })
}

/// Set each `(name, value)` for the rest of the open transaction only, such as
/// `("app.tenant", tenant.as_str())` for a row-level security policy that reads
/// `current_setting('app.tenant', true)`. Call it first inside the service's own
/// transaction, so every query after it on `connection` sees the setting:
///
/// ```no_run
/// # use axa_postgres_diesel::diesel_async::{AsyncConnection, AsyncPgConnection};
/// # async fn example(connection: &mut AsyncPgConnection) -> Result<(), diesel::result::Error> {
/// connection
///     .transaction(async |connection| {
///         axa_postgres_diesel::set_local(connection, &[("app.tenant", "acme")]).await?;
///         // The tenant's queries, on `connection`.
///         Ok::<_, diesel::result::Error>(())
///     })
///     .await
/// # }
/// ```
///
/// Each pair is set with `set_config($1, $2, true)`: bound, never formatted into the
/// SQL, and gone when the transaction commits or rolls back, so a pooled connection
/// never carries one request's tenant into the next.
///
/// A policy sees nothing unless the role the service connects as is subject to it: not
/// a superuser, without `BYPASSRLS`, and, if it owns the table, with
/// `FORCE ROW LEVEL SECURITY` on it. [`row_security`] checks.
///
/// # Errors
///
/// [`QueryError::NotInTransaction`] with no transaction open, as the setting would then
/// last for one statement only. [`QueryError::QueryBuilderError`] for a name
/// [`is_custom_setting`] refuses. Both come before anything is sent. Then any error from
/// setting a value.
pub async fn set_local(
    connection: &mut AsyncPgConnection,
    settings: &[(&str, &str)],
) -> Result<(), QueryError> {
    let depth =
        <AsyncPgConnection as AsyncConnection>::TransactionManager::transaction_manager_status_mut(
            connection,
        )
        .transaction_depth()?;
    if depth.is_none() {
        return Err(QueryError::NotInTransaction);
    }
    if let Some((name, _)) = settings.iter().find(|(name, _)| !is_custom_setting(name)) {
        return Err(QueryError::QueryBuilderError(
            format!("not a custom setting: {name}").into(),
        ));
    }
    for (name, value) in settings {
        diesel::sql_query("SELECT set_config($1, $2, true)")
            .bind::<Text, _>(*name)
            .bind::<Text, _>(*value)
            .execute(connection)
            .await?;
    }
    Ok(())
}

/// Quote a Postgres role name for `SET LOCAL ROLE`, refusing anything longer than 63
/// bytes or not accepted by [`quote_identifier`].
fn quote_role(role: &str) -> Option<String> {
    (role.len() <= 63).then(|| quote_identifier(role)).flatten()
}

/// Switch to `role` with `SET LOCAL ROLE` and set each `(name, value)` via
/// `set_config($1, $2, true)` for the rest of the open transaction only.
///
/// Call this first inside `connection.transaction(...)` when the pool connects as a
/// privileged role and drops to a non-bypassing application role per request. Both the
/// role and every custom setting reset automatically on commit or rollback. Call
/// [`row_security_for_role`] at boot to verify `role`.
///
/// # Errors
///
/// [`QueryError::NotInTransaction`] with no transaction open, or
/// [`QueryError::QueryBuilderError`] when `role` is not a plain lower-case identifier
/// up to 63 bytes or any setting name is refused by [`is_custom_setting`], both before
/// anything is sent. Then any error from switching roles or setting a value.
pub async fn set_local_with_role(
    connection: &mut AsyncPgConnection,
    role: &str,
    settings: &[(&str, &str)],
) -> Result<(), QueryError> {
    let depth =
        <AsyncPgConnection as AsyncConnection>::TransactionManager::transaction_manager_status_mut(
            connection,
        )
        .transaction_depth()?;
    if depth.is_none() {
        return Err(QueryError::NotInTransaction);
    }
    let quoted = quote_role(role).ok_or_else(|| {
        QueryError::QueryBuilderError(format!("invalid role name: {role}").into())
    })?;
    if let Some((name, _)) = settings.iter().find(|(name, _)| !is_custom_setting(name)) {
        return Err(QueryError::QueryBuilderError(
            format!("not a custom setting: {name}").into(),
        ));
    }
    diesel::sql_query(format!("SET LOCAL ROLE {quoted}"))
        .execute(connection)
        .await?;
    for (name, value) in settings {
        diesel::sql_query("SELECT set_config($1, $2, true)")
            .bind::<Text, _>(*name)
            .bind::<Text, _>(*value)
            .execute(connection)
            .await?;
    }
    Ok(())
}

/// Whether row-level security can keep rows apart for the role a pool connects as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowSecurity {
    /// The role the pool connects as.
    pub role: String,
    /// Whether that role skips every policy: a superuser, or a role with `BYPASSRLS`.
    pub bypasses: bool,
    /// The tables asked about that do not exist, have no row-level security, or lack
    /// `FORCE ROW LEVEL SECURITY`, so that their owner skips the policies.
    pub unprotected: Vec<String>,
}

impl RowSecurity {
    /// Whether the policies on every table asked about apply to the role.
    #[must_use]
    pub fn holds(&self) -> bool {
        !self.bypasses && self.unprotected.is_empty()
    }
}

/// The current role, and whether it skips every policy.
#[derive(QueryableByName)]
struct Role {
    #[diesel(sql_type = Text)]
    role: String,
    #[diesel(sql_type = Bool)]
    bypasses: bool,
}

/// Whether a table has row-level security enabled and forced.
#[derive(QueryableByName)]
struct Forced {
    #[diesel(sql_type = Bool)]
    forced: bool,
}

/// A single text value from a probe query.
#[derive(QueryableByName)]
struct Canary {
    #[diesel(sql_type = Text)]
    value: String,
}

/// Verify that transaction-local settings (`set_config(..., true)`) persist across
/// separate statements in a transaction and reset when the transaction ends.
///
/// A connection pooler in statement mode (`pool_mode = statement` in `PgBouncer` or
/// `Odyssey`) dispatches consecutive statements to different backend connections or
/// resets session state between statements, silently breaking Postgres row-level
/// security policies that read `current_setting('app.tenant', true)`. [`row_security`]
/// and [`row_security_for_role`] run this check automatically so multi-tenant services
/// refuse to boot behind a statement-mode pooler.
///
/// # Errors
///
/// [`Error::Query`] when a transaction-local canary disappears between statements or
/// leaks past commit, or any pool/database error from the probe queries.
pub async fn verify_transaction_locals(pool: &Pool) -> Result<(), Error> {
    static NEXT_CANARY: AtomicU64 = AtomicU64::new(1);
    let canary = format!("axa-tx-{}", NEXT_CANARY.fetch_add(1, Ordering::Relaxed));
    let mut connection = pool.get().await?;
    let expected = canary.clone();
    let observed = connection
        .transaction(async move |connection| {
            diesel::sql_query("SELECT set_config('axa.tx_canary', $1, true)")
                .bind::<Text, _>(expected)
                .execute(connection)
                .await?;
            let row: Canary = diesel::sql_query(
                "SELECT COALESCE(current_setting('axa.tx_canary', true), '') AS value",
            )
            .get_result(connection)
            .await?;
            Ok::<_, QueryError>(row.value)
        })
        .await?;
    if observed != canary {
        return Err(Error::Query(QueryError::QueryBuilderError(
            "transaction-local settings did not persist across statements; \
             check for a connection pooler in statement mode"
                .into(),
        )));
    }
    let after: Canary =
        diesel::sql_query("SELECT COALESCE(current_setting('axa.tx_canary', true), '') AS value")
            .get_result(&mut connection)
            .await?;
    if after.value == canary {
        return Err(Error::Query(QueryError::QueryBuilderError(
            "transaction-local settings persisted after commit; \
             connection state is not transaction-scoped"
                .into(),
        )));
    }
    Ok(())
}

/// Ask Postgres whether row-level security can apply to `pool`'s role, whether
/// transaction-local settings persist across statements (catching statement-mode
/// connection poolers), and whether each of `tables`, such as `todos` or `app.todos`,
/// has it enabled and forced. Call it at boot, after migrating, and refuse to serve
/// when it does not hold.
///
/// # Errors
///
/// Any error from getting a connection, verifying transaction-local settings, or from
/// the queries.
pub async fn row_security<S: AsRef<str>>(pool: &Pool, tables: &[S]) -> Result<RowSecurity, Error> {
    verify_transaction_locals(pool).await?;
    let mut connection = pool.get().await?;
    let role: Role = diesel::sql_query(
        "SELECT current_user::text AS role, rolsuper OR rolbypassrls AS bypasses
         FROM pg_roles WHERE rolname = current_user",
    )
    .get_result(&mut connection)
    .await?;
    let mut unprotected = Vec::new();
    for table in tables {
        let table = table.as_ref();
        let forced: Vec<Forced> = diesel::sql_query(
            "SELECT relrowsecurity AND relforcerowsecurity AS forced FROM pg_class
             WHERE oid = to_regclass($1)",
        )
        .bind::<Text, _>(table)
        .load(&mut connection)
        .await?;
        if !<[Forced]>::first(&forced).is_some_and(|row| row.forced) {
            unprotected.push(table.to_string());
        }
    }
    Ok(RowSecurity {
        role: role.role,
        bypasses: role.bypasses,
        unprotected,
    })
}

/// A named target role, whether it bypasses RLS, and whether `current_user` can assume it.
#[derive(QueryableByName)]
struct TargetRole {
    #[diesel(sql_type = Text)]
    role: String,
    #[diesel(sql_type = Bool)]
    bypasses: bool,
    #[diesel(sql_type = Bool)]
    can_set: bool,
}

/// Ask Postgres whether row-level security applies to `role` (assumed per transaction
/// via [`set_local_with_role`]), whether the pool's login role may `SET LOCAL ROLE` to
/// it, and whether each of `tables` has row-level security enabled and forced.
///
/// # Errors
///
/// [`Error::InvalidIdentifier`] when `role` is invalid, [`Error::Query`] when `role`
/// does not exist or cannot be assumed by the pool's login role, or any database error.
pub async fn row_security_for_role<S: AsRef<str>>(
    pool: &Pool,
    role: &str,
    tables: &[S],
) -> Result<RowSecurity, Error> {
    if quote_role(role).is_none() {
        return Err(Error::InvalidIdentifier(role.to_string()));
    }
    verify_transaction_locals(pool).await?;
    let mut connection = pool.get().await?;
    let found: Vec<TargetRole> = diesel::sql_query(
        "SELECT rolname::text AS role,
                rolsuper OR rolbypassrls AS bypasses,
                CASE WHEN current_setting('server_version_num')::int >= 160000
                     THEN pg_has_role(current_user, oid, 'SET')
                     ELSE pg_has_role(current_user, oid, 'MEMBER')
                END AS can_set
         FROM pg_roles WHERE rolname = $1",
    )
    .bind::<Text, _>(role)
    .load(&mut connection)
    .await?;
    let Some(found) = found.into_iter().next() else {
        return Err(Error::Query(QueryError::QueryBuilderError(
            format!("role does not exist: {role}").into(),
        )));
    };
    if !found.can_set {
        return Err(Error::Query(QueryError::QueryBuilderError(
            format!("current role cannot SET ROLE to {role}").into(),
        )));
    }
    let mut unprotected = Vec::new();
    for table in tables {
        let table = table.as_ref();
        let forced: Vec<Forced> = diesel::sql_query(
            "SELECT relrowsecurity AND relforcerowsecurity AS forced FROM pg_class
             WHERE oid = to_regclass($1)",
        )
        .bind::<Text, _>(table)
        .load(&mut connection)
        .await?;
        if !<[Forced]>::first(&forced).is_some_and(|row| row.forced) {
            unprotected.push(table.to_string());
        }
    }
    Ok(RowSecurity {
        role: found.role,
        bypasses: found.bypasses,
        unprotected,
    })
}

/// One name from a catalog query.
#[derive(QueryableByName)]
struct Name {
    #[diesel(sql_type = Text)]
    name: String,
}

/// One table or view from the catalog, and its kind.
#[derive(QueryableByName)]
struct Relation {
    #[diesel(sql_type = Text)]
    name: String,
    #[diesel(sql_type = Text)]
    kind: String,
}

/// The statements that drop `relations`, each a quoted name and its kind in `pg_class`:
/// views first, then tables. `IF EXISTS`, as one view may go with another.
fn drop_statements(relations: &[(String, String)]) -> Vec<String> {
    [
        ("VIEW", &["v"][..]),
        ("MATERIALIZED VIEW", &["m"]),
        ("TABLE", &["r", "p"]),
    ]
    .into_iter()
    .filter_map(|(what, kinds)| {
        let names: Vec<&str> = relations
            .iter()
            .filter(|(_, kind)| kinds.contains(&kind.as_str()))
            .map(|(name, _)| name.as_str())
            .collect();
        (!names.is_empty()).then(|| format!("DROP {what} IF EXISTS {} CASCADE", names.join(", ")))
    })
    .collect()
}

/// Drop every table, view, and enum type in `public`, then migrate from nothing.
/// This gives each test an empty schema, whatever tables it touched.
///
/// **This destroys all data.** It exists for tests, and a service must never
/// reach it outside the `test` environment.
///
/// It drops tables, views, and enum types by name rather than dropping the schema, which
/// would also remove extensions such as `citext`.
///
/// # Errors
///
/// Fails on a database error, a failed migration, or a name
/// [`quote_identifier`] refuses.
pub async fn dangerously_recreate<M>(pool: &Pool, migrations: M) -> Result<(), Error>
where
    M: MigrationSource<Pg> + Send + 'static,
{
    let mut connection = pool.get().await?;
    // What an extension owns (`deptype = 'e'`) belongs to that extension.
    let found: Vec<Relation> = diesel::sql_query(
        "SELECT c.relname::text AS name, c.relkind::text AS kind FROM pg_class c
         JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE c.relkind IN ('r', 'p', 'v', 'm') AND n.nspname = 'public'
           AND NOT EXISTS (
               SELECT 1 FROM pg_depend d
               WHERE d.classid = 'pg_class'::regclass AND d.objid = c.oid AND d.deptype = 'e'
           )
         ORDER BY c.relname",
    )
    .load(&mut connection)
    .await?;
    let types: Vec<Name> = diesel::sql_query(
        "SELECT t.typname::text AS name FROM pg_type t
         JOIN pg_namespace n ON n.oid = t.typnamespace
         WHERE t.typtype = 'e' AND n.nspname = 'public'
           AND NOT EXISTS (
               SELECT 1 FROM pg_depend d WHERE d.objid = t.oid AND d.deptype = 'e'
           )",
    )
    .load(&mut connection)
    .await?;
    let names: Vec<&str> = found
        .iter()
        .map(|relation| relation.name.as_str())
        .collect();
    let kinds = found.iter().map(|relation| relation.kind.clone());
    let relations: Vec<(String, String)> = quote_all(&names)?.into_iter().zip(kinds).collect();
    for sql in drop_statements(&relations) {
        diesel::sql_query(sql).execute(&mut connection).await?;
    }
    let type_names: Vec<&str> = types.iter().map(|name| name.name.as_str()).collect();
    for name in quote_all(&type_names)? {
        diesel::sql_query(format!("DROP TYPE {name} CASCADE"))
            .execute(&mut connection)
            .await?;
    }
    drop(connection);
    migrate(pool, migrations).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_strict_sslmode_reaches_the_driver_as_the_strictest_it_reads() {
        for (uri, want) in [
            ("postgres://h/d", "postgres://h/d"),
            (
                "postgres://h/d?sslmode=prefer",
                "postgres://h/d?sslmode=prefer",
            ),
            (
                "postgres://h/d?sslmode=verify-full",
                "postgres://h/d?sslmode=require",
            ),
            (
                "postgres://h/d?a=b&ssl%6Dode=verify%2Dca&application_name=verify-full#f",
                "postgres://h/d?a=b&sslmode=require&application_name=verify-full#f",
            ),
        ] {
            assert_eq!(driver_uri(uri), want);
        }
        assert!(
            driver_uri("postgres://h/d?sslmode=verify-full")
                .parse::<tokio_postgres::Config>()
                .is_ok()
        );
    }

    #[test]
    fn session_settings_become_connection_parameters() {
        let base = "postgres://app@db/app";
        assert_eq!(session_uri(base, 0, "", false).unwrap(), base);
        assert_eq!(
            session_uri(base, 5000, "orders", true).unwrap(),
            "postgres://app@db/app?options=-c%20statement_timeout%3D5000%20-c%20\
             default_transaction_read_only%3Don&application_name=orders"
        );
        assert_eq!(
            session_uri("postgres://db/app?sslmode=require", 0, "orders", false).unwrap(),
            "postgres://db/app?sslmode=require&application_name=orders"
        );
    }

    #[test]
    fn a_connection_is_retired_only_if_opened_by_the_last_stale_plan() {
        let second = Duration::from_secs(1);
        // Never a stale plan: nothing is retired.
        assert!(!opened_before(0, second));
        // A stale plan at 5s: a connection opened at 0s, 1s, or 5s goes, one at 6s
        // stays.
        let at_five = 5_000_000_000 + 1;
        assert!(opened_before(at_five, Duration::ZERO));
        assert!(opened_before(at_five, second));
        assert!(opened_before(at_five, 5 * second));
        assert!(!opened_before(at_five, 6 * second));
    }

    /// A name that cannot be decoded is taken for the one asked about, and any other is told
    /// apart from it, however it is written.
    #[test]
    fn a_parameter_name_is_compared_once_decoded() {
        for (query, named) in [
            ("options=x", true),
            ("%6fptions=x", true),
            ("%6Fption%73=x", true),
            ("a=b&option%73", true),
            ("%6frder=x", false),
            ("a%2Bb=x&c=options", false),
            ("option=x", false),
            ("%=x", true),
            ("a%6=x", true),
            ("%6gptions=x", true),
            ("%g6ptions=x", true),
            // Rust's own parser would read this one as 15.
            ("%+foo=x", true),
            ("%ff=x", true),
        ] {
            let uri = format!("postgres://db/app?{query}");
            assert_eq!(has_param(&uri, "options"), named, "{query}");
        }
        assert!(!has_param("postgres://db/app", "options"));
        assert!(!has_param("postgres://db/app#?options=x", "options"));
    }

    #[test]
    fn a_url_that_sets_them_already_is_kept_or_refused() {
        // Its own application name wins.
        let named = "postgres://db/app?application_name=mine";
        assert_eq!(session_uri(named, 0, "orders", false).unwrap(), named);
        // Its own options and a setting here would replace one another, so neither does.
        let with_options = "postgres://db/app?options=-c%20work_mem%3D64MB";
        assert!(session_uri(with_options, 5000, "", false).is_err());
        assert!(session_uri(with_options, 0, "", true).is_err());
        assert_eq!(
            session_uri(with_options, 0, "", false).unwrap(),
            with_options
        );
        // Percent-encoded names must be recognised too, and malformed escapes fail closed.
        assert!(
            session_uri(
                "postgres://db/app?%6fptions=-c%20work_mem%3D64MB",
                5000,
                "",
                false
            )
            .is_err()
        );
        assert_eq!(
            session_uri(
                "postgres://db/app?application%5fname=mine",
                0,
                "orders",
                false
            )
            .unwrap(),
            "postgres://db/app?application%5fname=mine"
        );
        for name in ["has space", "a&b=c", "é", &"a".repeat(64)] {
            assert!(
                session_uri("postgres://db/app", 0, name, false).is_err(),
                "{name}"
            );
        }
    }

    #[test]
    fn debug_text_leaves_out_the_connection_string() {
        let text = format!("{:?}", PoolConfig::new("postgres://me:hunter2@db/app"));
        assert!(!text.contains("hunter2"), "{text}");
        assert!(text.contains("max_connections"), "{text}");
    }

    #[test]
    fn identifiers_are_quoted() {
        assert_eq!(quote_identifier("users").as_deref(), Some("\"users\""));
    }

    #[test]
    fn unsafe_identifiers_are_refused() {
        for name in [
            "", "1users", "Users", "a b", "a\"b", "a;b", "a.b", "users--",
        ] {
            assert_eq!(quote_identifier(name), None, "{name:?}");
        }
    }

    #[test]
    fn quote_all_fails_on_any_bad_name() {
        assert!(quote_all(&["good"]).is_ok());
        assert!(matches!(
            quote_all(&["good", "bad name"]),
            Err(Error::InvalidIdentifier(name)) if name == "bad name"
        ));
    }

    #[test]
    fn errors_that_are_not_from_the_database_are_not_unique_violations() {
        assert!(!is_unique_violation(&QueryError::NotFound));
    }

    #[test]
    fn tls_settings_build() {
        assert!(web_tls().is_ok());
    }
}
