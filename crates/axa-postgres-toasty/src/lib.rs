//! Toasty connections, migrations, and test resets for Axum services, on
//! PostgreSQL.
//!
//! This crate has the same shape as `axa-postgres-sqlx`, `axa-postgres-seaorm`, and `axa-postgres-diesel`: a
//! [`Pool`], a [`PoolConfig`], [`connect`], [`ping`], [`migrate`], [`pending`],
//! [`truncate`], [`dangerously_recreate`], [`is_unique_violation`], and
//! [`quote_identifier`]. `axa`'s `postgres-toasty` feature re-exports it as `axa::postgres_toasty`, and
//! makes [`Pool`] the service's `AppContext::db` when no other database feature is on.
//!
//! ```no_run
//! # async fn example() -> toasty::Result<()> {
//! #[derive(Debug, toasty::Model)]
//! struct User {
//!     #[key]
//!     #[auto]
//!     id: u64,
//!     name: String,
//! }
//!
//! let config = axa_postgres_toasty::PoolConfig::new("postgresql://localhost/app");
//! let db = axa_postgres_toasty::connect(&config, toasty::models!(User)).await?;
//! axa_postgres_toasty::ping(&db).await?;
//! # Ok(())
//! # }
//! ```
//!
//! Toasty migrations go forward only: a [`MigrationSet`] has no down steps, so there
//! is no `revert`. Generate migrations with `toasty-cli`, embed them with
//! [`toasty::embed_migrations!`], and apply them with [`migrate`].

use std::{
    borrow::Cow,
    future::Future,
    pin::Pin,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

pub use toasty;
use toasty::db::{Capability, ConnectContext, Driver};
use toasty::{Db, ModelSet, Transaction, migration::MigrationSet};
use toasty_core::{
    driver::{
        Connection, ExecResponse, Operation,
        operation::{RawSql, RawSqlRet},
    },
    schema::{
        Schema,
        db::{AppliedMigration, Migration},
    },
    stmt::{Type, Value},
};

/// The handle a service holds: Toasty's [`Db`], which owns a connection pool.
pub type Pool = Db;

/// What this crate's functions return on failure.
pub type Error = toasty::Error;

/// The pool's settings. The URL is left out of its `Debug` text, as it may hold a
/// password.
#[derive(Clone, PartialEq, Eq)]
pub struct PoolConfig {
    /// The connection URL, such as `postgresql://user:password@host/database`.
    pub uri: String,
    /// The most connections the pool opens.
    pub max_connections: u32,
    /// How long to wait to open a connection, or for a free one, in milliseconds.
    pub connect_timeout_ms: u64,
    /// How long a connection may sit unused before it is closed, in milliseconds.
    pub idle_timeout_ms: u64,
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
            .field("connect_timeout_ms", &self.connect_timeout_ms)
            .field("idle_timeout_ms", &self.idle_timeout_ms)
            .field("statement_timeout_ms", &self.statement_timeout_ms)
            .field("application_name", &self.application_name)
            .field("read_only", &self.read_only)
            .finish_non_exhaustive()
    }
}

impl PoolConfig {
    /// Settings for `uri`, with the same defaults as `axa-postgres-sqlx`: ten connections, a
    /// five-second wait, and ten minutes idle.
    #[must_use]
    pub fn new(uri: impl Into<String>) -> Self {
        Self {
            uri: uri.into(),
            max_connections: 10,
            connect_timeout_ms: 5_000,
            idle_timeout_ms: 600_000,
            statement_timeout_ms: 0,
            application_name: String::new(),
            read_only: false,
        }
    }

    /// A Toasty builder with these settings and `models`, ready to connect.
    ///
    /// # Errors
    ///
    /// Fails when `max_connections` does not fit the pool's size.
    pub fn builder(&self, models: ModelSet) -> Result<toasty::db::Builder, Error> {
        let size = usize::try_from(self.max_connections).map_err(|_| {
            Error::invalid_driver_configuration("max_connections does not fit the pool's size")
        })?;
        let wait = Some(Duration::from_millis(self.connect_timeout_ms));
        let mut builder = Db::builder();
        builder
            .models(models)
            .max_pool_size(size)
            .pool_wait_timeout(wait)
            .pool_create_timeout(wait)
            .pool_max_connection_idle_time(Some(Duration::from_millis(self.idle_timeout_ms)));
        Ok(builder)
    }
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
        .map_err(Error::invalid_connection_url)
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

/// Decode percent-escapes in a parameter name, failing closed (`None`) on invalid `%`.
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

/// Connect to the database for `models`, and check that it answers.
///
/// # Errors
///
/// Fails when the URL is not one Toasty reads, or the database cannot be reached.
pub async fn connect(config: &PoolConfig, models: ModelSet) -> Result<Pool, Error> {
    // The driver takes the process's rustls provider, and ring with none installed.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let driver = Retiring(toasty::db::Connect::new(&config.connection_uri()?).await?);
    let db = config.builder(models)?.build(driver).await?;
    ping(&db).await?;
    Ok(db)
}

/// A future a driver returns, as `async_trait` writes it.
type Boxed<'a, T> = Pin<Box<dyn Future<Output = toasty::Result<T>> + Send + 'a>>;

/// Toasty's driver, with each connection retired once a stale plan is seen on it, or
/// when it was opened at or before the last stale plan.
#[derive(Debug)]
struct Retiring(toasty::db::Connect);

/// A connection, and when it was opened.
#[derive(Debug)]
struct RetiringConnection {
    inner: Box<dyn Connection>,
    opened: Instant,
}

impl Driver for Retiring {
    fn url(&self) -> Cow<'_, str> {
        self.0.url()
    }

    fn capability(&self) -> &'static Capability {
        self.0.capability()
    }

    fn connect<'a, 'b, 'c>(&'a self, cx: &'b ConnectContext) -> Boxed<'c, Box<dyn Connection>>
    where
        'a: 'c,
        'b: 'c,
        Self: 'c,
    {
        Box::pin(async move {
            let inner = self.0.connect(cx).await?;
            let connection: Box<dyn Connection> = Box::new(RetiringConnection {
                inner,
                opened: Instant::now(),
            });
            Ok(connection)
        })
    }

    fn max_connections(&self) -> Option<usize> {
        self.0.max_connections()
    }

    fn reset_db<'a, 'c>(&'a self) -> Boxed<'c, ()>
    where
        'a: 'c,
        Self: 'c,
    {
        self.0.reset_db()
    }
}

impl Connection for RetiringConnection {
    fn exec<'a, 'b, 'c>(
        &'a mut self,
        schema: &'b Arc<Schema>,
        plan: Operation,
    ) -> Boxed<'c, ExecResponse>
    where
        'a: 'c,
        'b: 'c,
        Self: 'c,
    {
        Box::pin(async move {
            let response = self.inner.exec(schema, plan).await;
            // The pool asks `is_valid` after every operation, so this one goes now.
            if let Err(error) = &response {
                note_stale_plan(error);
            }
            response
        })
    }

    fn is_valid(&self) -> bool {
        self.inner.is_valid() && !opened_before_last_stale_plan(self.opened)
    }

    fn ping<'a, 'c>(&'a mut self) -> Boxed<'c, ()>
    where
        'a: 'c,
        Self: 'c,
    {
        if opened_before_last_stale_plan(self.opened) {
            return Box::pin(async {
                Err(toasty::Error::connection_lost(std::io::Error::other(
                    "opened before a stale plan",
                )))
            });
        }
        self.inner.ping()
    }

    fn push_schema<'a, 'b, 'c>(&'a mut self, schema: &'b Schema) -> Boxed<'c, ()>
    where
        'a: 'c,
        'b: 'c,
        Self: 'c,
    {
        self.inner.push_schema(schema)
    }

    fn applied_migrations<'a, 'c>(&'a mut self) -> Boxed<'c, Vec<AppliedMigration>>
    where
        'a: 'c,
        Self: 'c,
    {
        self.inner.applied_migrations()
    }

    fn apply_migration<'a, 'b, 'm, 'c>(
        &'a mut self,
        id: u64,
        name: &'b str,
        migration: &'m Migration,
    ) -> Boxed<'c, ()>
    where
        'a: 'c,
        'b: 'c,
        'm: 'c,
        Self: 'c,
    {
        self.inner.apply_migration(id, name, migration)
    }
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
/// migration changed what it returns: SQLSTATE `0A000` from `RevalidateCachedQuery`
/// (in English: "cached plan must not change result type"). Each pooled connection that
/// cached the statement fails so once, and a fresh connection does not.
#[must_use]
pub fn is_stale_plan(error: &Error) -> bool {
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(current) = source {
        if let Some(postgres) = current.downcast_ref::<tokio_postgres::Error>() {
            return postgres.as_db_error().is_some_and(|error| {
                error.code().code() == "0A000"
                    && (error.routine() == Some("RevalidateCachedQuery")
                        || error
                            .message()
                            .contains("cached plan must not change result type"))
            });
        }
        source = current.source();
    }
    false
}

/// Record `error` if it is a stale plan, so that every connection opened before now is
/// retired, from every pool [`connect`] opened in this process. Returns whether it
/// was. A pool from [`connect`] records each error itself, so a service needs nothing
/// more: the connection that failed goes at once, and each other one opened before
/// it goes when it is next pinged, or after its next operation.
pub fn note_stale_plan(error: &Error) -> bool {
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

/// Whether a connection opened at `opened` was opened at or before the last stale
/// plan.
fn opened_before_last_stale_plan(opened: Instant) -> bool {
    opened_before(
        LAST_STALE_PLAN.load(Ordering::SeqCst),
        opened.checked_duration_since(epoch()),
    )
}

/// Whether a connection opened at `opened` since [`EPOCH`] was opened at or before
/// `last`, as [`LAST_STALE_PLAN`] holds it. One opened before the epoch, which has no
/// time since it, was opened before any stale plan.
fn opened_before(last: u64, opened: Option<Duration>) -> bool {
    if last == 0 {
        return false;
    }
    opened.is_none_or(|opened| opened < Duration::from_nanos(last))
}

/// Check the database connection.
///
/// # Errors
///
/// Fails when the database does not answer.
pub async fn ping(pool: &Pool) -> Result<(), Error> {
    let mut db = pool.clone();
    toasty::sql::query("SELECT 1").exec(&mut db).await?;
    Ok(())
}

/// Held while migrations are applied or reverted, so that processes booting together take
/// turns. It spells `axa_migr`.
const MIGRATION_LOCK: i64 = 0x6178_615f_6d69_6772;

/// Apply every migration in `migrations` not yet applied, in order, returning how
/// many were applied. Processes that call this together take turns, under a lock held on a
/// connection beside the pool's.
///
/// # Errors
///
/// Fails on a database error, and then no later migration is tried.
pub async fn migrate(pool: &Pool, migrations: &MigrationSet) -> Result<usize, Error> {
    let mut lock = pool.driver().connect(&ConnectContext::default()).await?;
    // Release the snapshot before sleeping so a concurrent index in
    // the first replica can finish while this one waits.
    loop {
        let attempt = RawSql {
            sql: format!("SELECT pg_try_advisory_lock({MIGRATION_LOCK})::int::bigint"),
            params: Vec::new(),
            ret: RawSqlRet::Types(vec![Type::I64]),
        };
        let rows = lock
            .exec(pool.schema(), attempt.into())
            .await?
            .values
            .into_value_stream()
            .collect()
            .await?;
        match first_i64(&rows) {
            Some(1) => break,
            Some(0) => tokio::time::sleep(Duration::from_millis(50)).await,
            _ => return Err(Error::invalid_result("no migration lock result")),
        }
    }
    let applied = migrations.apply(pool).await;
    // Closing the connection lets the lock go too, but not before the server notices.
    let _ = lock
        .exec(
            pool.schema(),
            RawSql {
                sql: format!("SELECT pg_advisory_unlock({MIGRATION_LOCK})"),
                params: Vec::new(),
                ret: RawSqlRet::None,
            }
            .into(),
        )
        .await;
    Ok(applied?.applied())
}

/// The ids Toasty has recorded as applied, from its `__toasty_migrations` table.
async fn applied_ids(pool: &Pool) -> Result<Vec<u64>, Error> {
    let mut db = pool.clone();
    let found = toasty::sql::query(
        "SELECT count(*) FROM pg_tables
         WHERE schemaname = current_schema() AND tablename = '__toasty_migrations'",
    )
    .column_types([Type::I64])
    .exec(&mut db)
    .await?;
    let tables = first_i64(&found)
        .ok_or_else(|| Error::invalid_result("the migrations table check returned no count"))?;
    if tables == 0 {
        return Ok(Vec::new());
    }
    let rows = toasty::sql::query("SELECT id FROM __toasty_migrations")
        .column_types([Type::I64])
        .exec(&mut db)
        .await?;
    migration_ids(&rows)
}

/// The text in the first column of each row, or an error for a row that has none.
fn first_strings(rows: &[Value]) -> Result<Vec<String>, Error> {
    rows.iter()
        .map(|row| match row {
            Value::Record(record) => match record.fields.first() {
                Some(Value::String(name)) => Ok(name.clone()),
                _ => Err(Error::invalid_result("a table name is not text")),
            },
            _ => Err(Error::invalid_result("a table row is not a record")),
        })
        .collect()
}

/// The migration id in the first column of each row, or an error for a row that has none.
fn migration_ids(rows: &[Value]) -> Result<Vec<u64>, Error> {
    rows.iter()
        .map(|row| {
            first_i64(std::slice::from_ref(row))
                .and_then(|id| u64::try_from(id).ok())
                .ok_or_else(|| Error::invalid_result("a recorded migration id is not a number"))
        })
        .collect()
}

/// The first column of the first row, as an integer.
fn first_i64(rows: &[Value]) -> Option<i64> {
    match rows.first()? {
        Value::Record(record) => match record.fields.first()? {
            Value::I64(value) => Some(*value),
            _ => None,
        },
        _ => None,
    }
}

/// The names of the migrations in `migrations` not yet applied, in order.
///
/// # Errors
///
/// Fails on a database error.
pub async fn pending(pool: &Pool, migrations: &MigrationSet) -> Result<Vec<String>, Error> {
    let applied = applied_ids(pool).await?;
    Ok(migrations
        .migrations()
        .iter()
        .filter(|migration| !applied.contains(&migration.id()))
        .map(|migration| migration.name().to_string())
        .collect())
}

/// The `SQLSTATE` code Postgres answered with, such as `23505` for a unique
/// violation, when `error` came from the database. Toasty names only a few kinds of
/// database error itself, so the code is read from the driver's error.
#[must_use]
pub fn sql_state(error: &Error) -> Option<&str> {
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(current) = source {
        if let Some(postgres) = current.downcast_ref::<tokio_postgres::Error>() {
            return postgres.code().map(tokio_postgres::error::SqlState::code);
        }
        source = current.source();
    }
    None
}

/// Whether `error` is the database refusing a duplicate under a unique constraint.
#[must_use]
pub fn is_unique_violation(error: &Error) -> bool {
    sql_state(error) == Some("23505")
}

/// `name` in double quotes, when it is a plain lower-case identifier: a letter or
/// `_`, then letters, digits, and `_`. Anything else is refused, so it cannot carry
/// SQL.
#[must_use]
pub fn quote_identifier(name: &str) -> Option<String> {
    let mut chars = name.chars();
    let first = chars.next()?;
    let valid = (first.is_ascii_lowercase() || first == '_')
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    valid.then(|| format!("\"{name}\""))
}

fn quote_all<S: AsRef<str>>(names: &[S]) -> Result<Vec<String>, Error> {
    names
        .iter()
        .map(|name| {
            quote_identifier(name.as_ref()).ok_or_else(|| {
                toasty::Error::invalid_statement(format!("invalid identifier: {}", name.as_ref()))
            })
        })
        .collect()
}

/// Whether `name` is a custom setting a service may set for row-level security: two or
/// more parts of lower-case ASCII letters, digits, and underscores, joined by dots, such
/// as `app.tenant`. A name with no dot is Postgres's own, such as `role` or
/// `search_path`, which this never sets.
///
/// ```
/// assert!(axa_postgres_toasty::is_custom_setting("app.tenant"));
/// assert!(!axa_postgres_toasty::is_custom_setting("search_path"));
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

/// Open a transaction with each `(name, value)` set for its length only, such as
/// `("app.tenant", tenant.as_str())` for a row-level security policy that reads
/// `current_setting('app.tenant', true)`.
///
/// Each pair is set with `set_config($1, $2, true)`: bound, never formatted into the
/// SQL, and gone when the transaction commits or rolls back, so a pooled connection
/// never carries one request's tenant into the next. A Toasty transaction holds one
/// connection, so run every query that needs the setting on the transaction this
/// returns. Clone the `Db` first if a second handle is needed meanwhile.
///
/// A policy sees nothing unless the role the service connects as is subject to it: not
/// a superuser, without `BYPASSRLS`, and, if it owns the table, with
/// `FORCE ROW LEVEL SECURITY` on it. [`row_security`] checks.
///
/// # Errors
///
/// An invalid-statement error for a name [`is_custom_setting`] refuses, before
/// anything is sent, and any error from beginning the transaction or setting a value.
pub async fn begin_with<'a>(
    db: &'a mut Db,
    settings: &[(&str, &str)],
) -> Result<Transaction<'a>, Error> {
    if let Some((name, _)) = settings.iter().find(|(name, _)| !is_custom_setting(name)) {
        return Err(Error::invalid_statement(format!(
            "not a custom setting: {name}"
        )));
    }
    let mut tx = db.transaction().await?;
    for (name, value) in settings {
        toasty::sql::query("SELECT set_config($1, $2, true)")
            .bind(*name)
            .bind(*value)
            .exec(&mut tx)
            .await?;
    }
    Ok(tx)
}

/// Quote a Postgres role name for `SET LOCAL ROLE`, refusing anything longer than 63
/// bytes or not accepted by [`quote_identifier`].
fn quote_role(role: &str) -> Option<String> {
    (role.len() <= 63).then(|| quote_identifier(role)).flatten()
}

/// Open a transaction switched to `role` with `SET LOCAL ROLE` and each `(name, value)`
/// set via `set_config($1, $2, true)`, all scoped to the transaction alone.
///
/// Use this when the pool connects as a table owner or privileged role and drops to a
/// non-bypassing application role per request so forced row-level security applies.
/// Call [`row_security_for_role`] at boot to verify `role`.
///
/// # Errors
///
/// An invalid-statement error when `role` is not a plain lower-case identifier up to 63
/// bytes or any setting name is refused by [`is_custom_setting`], before anything is
/// sent, and any error from beginning the transaction, switching roles, or setting a
/// value.
pub async fn begin_with_role<'a>(
    db: &'a mut Db,
    role: &str,
    settings: &[(&str, &str)],
) -> Result<Transaction<'a>, Error> {
    let quoted = quote_role(role)
        .ok_or_else(|| Error::invalid_statement(format!("invalid role name: {role}")))?;
    if let Some((name, _)) = settings.iter().find(|(name, _)| !is_custom_setting(name)) {
        return Err(Error::invalid_statement(format!(
            "not a custom setting: {name}"
        )));
    }
    let mut tx = db.transaction().await?;
    toasty::sql::statement(format!("SET LOCAL ROLE {quoted}"))
        .exec(&mut tx)
        .await?;
    for (name, value) in settings {
        toasty::sql::query("SELECT set_config($1, $2, true)")
            .bind(*name)
            .bind(*value)
            .exec(&mut tx)
            .await?;
    }
    Ok(tx)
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

/// The fields of the first row a query returned.
fn first_record(rows: &[Value]) -> Option<&[Value]> {
    match rows.first()? {
        Value::Record(record) => Some(&record.fields),
        _ => None,
    }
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
/// An invalid-statement error when a transaction-local canary disappears between
/// statements or leaks past rollback, or any database error from the probe queries.
pub async fn verify_transaction_locals(pool: &Pool) -> Result<(), Error> {
    static NEXT_CANARY: AtomicU64 = AtomicU64::new(1);
    let canary = format!("axa-tx-{}", NEXT_CANARY.fetch_add(1, Ordering::Relaxed));
    let mut db = pool.clone();
    let mut tx = db.transaction().await?;
    toasty::sql::query("SELECT set_config('axa.tx_canary', $1, true)")
        .bind(canary.as_str())
        .exec(&mut tx)
        .await?;
    let rows = toasty::sql::query("SELECT COALESCE(current_setting('axa.tx_canary', true), '')")
        .column_types([Type::String])
        .exec(&mut tx)
        .await?;
    let observed = match first_record(&rows) {
        Some([Value::String(value)]) => value.clone(),
        _ => String::new(),
    };
    tx.rollback().await?;
    if observed != canary {
        return Err(Error::invalid_statement(
            "transaction-local settings did not persist across statements; \
             check for a connection pooler in statement mode",
        ));
    }
    let rows = toasty::sql::query("SELECT COALESCE(current_setting('axa.tx_canary', true), '')")
        .column_types([Type::String])
        .exec(&mut db)
        .await?;
    if matches!(first_record(&rows), Some([Value::String(after)]) if after == &canary) {
        return Err(Error::invalid_statement(
            "transaction-local settings persisted after rollback; \
             connection state is not transaction-scoped",
        ));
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
/// An invalid-statement error when transaction-local settings do not persist across
/// statements, or any error from the queries.
pub async fn row_security<S: AsRef<str>>(pool: &Pool, tables: &[S]) -> Result<RowSecurity, Error> {
    verify_transaction_locals(pool).await?;
    let mut db = pool.clone();
    let rows = toasty::sql::query(
        "SELECT current_user::text AS role, rolsuper OR rolbypassrls AS bypasses
         FROM pg_roles WHERE rolname = current_user",
    )
    .column_types([Type::String, Type::Bool])
    .exec(&mut db)
    .await?;
    let (role, bypasses) = match first_record(&rows) {
        Some([Value::String(role), Value::Bool(bypasses)]) => (role.clone(), *bypasses),
        _ => return Err(Error::invalid_result("no row for the current role")),
    };
    let mut unprotected = Vec::new();
    for table in tables {
        let table = table.as_ref();
        let rows = toasty::sql::query(
            "SELECT relrowsecurity AND relforcerowsecurity AS forced FROM pg_class
             WHERE oid = to_regclass($1)",
        )
        .bind(table)
        .column_types([Type::Bool])
        .exec(&mut db)
        .await?;
        if !matches!(first_record(&rows), Some([Value::Bool(true)])) {
            unprotected.push(table.to_string());
        }
    }
    Ok(RowSecurity {
        role,
        bypasses,
        unprotected,
    })
}

/// Ask Postgres whether row-level security applies to `role` (assumed per transaction
/// via [`begin_with_role`]), whether the pool's login role may `SET LOCAL ROLE` to it,
/// and whether each of `tables` has row-level security enabled and forced.
///
/// # Errors
///
/// An invalid-statement error when `role` is invalid, missing, or cannot be assumed by
/// the pool's login role, or any database error from the queries.
pub async fn row_security_for_role<S: AsRef<str>>(
    pool: &Pool,
    role: &str,
    tables: &[S],
) -> Result<RowSecurity, Error> {
    if quote_role(role).is_none() {
        return Err(Error::invalid_statement(format!(
            "invalid role name: {role}"
        )));
    }
    verify_transaction_locals(pool).await?;
    let mut db = pool.clone();
    let rows = toasty::sql::query(
        "SELECT rolname::text AS role,
                rolsuper OR rolbypassrls AS bypasses,
                CASE WHEN current_setting('server_version_num')::int >= 160000
                     THEN pg_has_role(current_user, oid, 'SET')
                     ELSE pg_has_role(current_user, oid, 'MEMBER')
                END AS can_set
         FROM pg_roles WHERE rolname = $1",
    )
    .bind(role)
    .column_types([Type::String, Type::Bool, Type::Bool])
    .exec(&mut db)
    .await?;
    let (role, bypasses, can_set) = match first_record(&rows) {
        Some(
            [
                Value::String(role),
                Value::Bool(bypasses),
                Value::Bool(can_set),
            ],
        ) => (role.clone(), *bypasses, *can_set),
        None => {
            return Err(Error::invalid_statement(format!(
                "role does not exist: {role}"
            )));
        }
        _ => return Err(Error::invalid_result("unexpected role security row")),
    };
    if !can_set {
        return Err(Error::invalid_statement(format!(
            "current role cannot SET ROLE to {role}"
        )));
    }
    let mut unprotected = Vec::new();
    for table in tables {
        let table = table.as_ref();
        let rows = toasty::sql::query(
            "SELECT relrowsecurity AND relforcerowsecurity AS forced FROM pg_class
             WHERE oid = to_regclass($1)",
        )
        .bind(table)
        .column_types([Type::Bool])
        .exec(&mut db)
        .await?;
        if !matches!(first_record(&rows), Some([Value::Bool(true)])) {
            unprotected.push(table.to_string());
        }
    }
    Ok(RowSecurity {
        role,
        bypasses,
        unprotected,
    })
}

/// Empty `tables` and restart their identities, for a test. Every name must be a
/// plain lower-case identifier.
///
/// # Errors
///
/// Fails on a database error, or a name that is not a plain identifier, before
/// anything is emptied.
pub async fn truncate<S: AsRef<str>>(pool: &Pool, tables: &[S]) -> Result<(), Error> {
    if tables.is_empty() {
        return Ok(());
    }
    let tables = quote_all(tables)?.join(", ");
    let mut db = pool.clone();
    toasty::sql::statement(format!("TRUNCATE {tables} RESTART IDENTITY CASCADE"))
        .exec(&mut db)
        .await?;
    Ok(())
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

/// Drop every table, view, and enum type in the `public` schema, but those an extension
/// owns, Toasty's record of migrations among them, then apply `migrations` from the start. This destroys data: `axa::cli`
/// allows it only in development and test, and only when confirmed.
///
/// # Errors
///
/// Fails on a database error.
pub async fn dangerously_recreate(pool: &Pool, migrations: &MigrationSet) -> Result<(), Error> {
    let mut db = pool.clone();
    let rows = toasty::sql::query(
        "SELECT c.relname::text AS name, c.relkind::text AS kind FROM pg_class c
         JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE c.relkind IN ('r', 'p', 'v', 'm') AND n.nspname = 'public'
           AND NOT EXISTS (
               SELECT 1 FROM pg_depend d
               WHERE d.classid = 'pg_class'::regclass AND d.objid = c.oid AND d.deptype = 'e'
           )
         ORDER BY c.relname",
    )
    .column_types([Type::String, Type::String])
    .exec(&mut db)
    .await?;
    let names = quote_all(&first_strings(&rows)?)?;
    let kinds = rows.iter().map(|row| match row {
        Value::Record(record) => match record.fields.get(1) {
            Some(Value::String(kind)) => Ok(kind.clone()),
            _ => Err(Error::invalid_result("a relation's kind is not text")),
        },
        _ => Err(Error::invalid_result("a relation is not a row")),
    });
    let kinds = kinds.collect::<Result<Vec<_>, Error>>()?;
    let relations: Vec<(String, String)> = names.into_iter().zip(kinds).collect();
    let rows = toasty::sql::query(
        "SELECT t.typname::text AS name FROM pg_type t
         JOIN pg_namespace n ON n.oid = t.typnamespace
         WHERE t.typtype = 'e' AND n.nspname = 'public'
           AND NOT EXISTS (
               SELECT 1 FROM pg_depend d WHERE d.objid = t.oid AND d.deptype = 'e'
           )",
    )
    .column_types([Type::String])
    .exec(&mut db)
    .await?;
    let types = quote_all(&first_strings(&rows)?)?;
    let types = types.iter().map(|name| format!("DROP TYPE {name} CASCADE"));
    for sql in drop_statements(&relations).into_iter().chain(types) {
        toasty::sql::statement(sql).exec(&mut db).await?;
    }
    migrate(pool, migrations).await?;
    Ok(())
}

#[expect(
    clippy::arithmetic_side_effects,
    reason = "RCA-SCOPE-4: tests may use plain operators"
)]
#[cfg(test)]
mod tests {
    use super::*;

    fn row(fields: Vec<Value>) -> Value {
        Value::Record(toasty_core::stmt::ValueRecord::from_vec(fields))
    }

    #[test]
    fn rows_of_the_wrong_shape_are_errors_and_not_skipped() {
        let names = [
            row(vec![Value::String("a".into())]),
            row(vec![Value::String("b".into())]),
        ];
        assert_eq!(first_strings(&names).unwrap(), ["a", "b"]);
        assert!(first_strings(&[row(vec![Value::I64(1)])]).is_err());
        assert!(first_strings(&[row(vec![])]).is_err());
        assert!(first_strings(&[Value::I64(1)]).is_err());
        let ids = [row(vec![Value::I64(1)]), row(vec![Value::I64(7)])];
        assert_eq!(migration_ids(&ids).unwrap(), [1, 7]);
        assert!(migration_ids(&[row(vec![Value::I64(-1)])]).is_err());
        assert!(migration_ids(&[row(vec![Value::String("1".into())])]).is_err());
        assert!(migration_ids(&[row(vec![Value::I64(1)]), Value::Null]).is_err());
        assert_eq!(first_i64(&[row(vec![Value::I64(3)])]), Some(3));
        assert_eq!(first_i64(&[]), None);
        assert_eq!(first_record(&[Value::I64(1)]), None);
        assert!(!note_stale_plan(&Error::invalid_result("not stale")));
    }

    /// This connection's backend process id.
    async fn backend(db: &mut Db) -> i32 {
        let rows = toasty::sql::query("SELECT pg_backend_pid()")
            .exec(db)
            .await
            .unwrap();
        match rows.first() {
            Some(toasty::stmt::Value::Record(record)) => match record.fields.first() {
                Some(toasty::stmt::Value::I32(pid)) => *pid,
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        }
    }

    /// A one-connection pool, as `connect` builds it, swept every `sweep`.
    async fn one_connection(sweep: Option<Duration>) -> Db {
        let uri = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
        let mut config = PoolConfig::new(uri);
        config.max_connections = 1;
        let driver = Retiring(
            toasty::db::Connect::new(&config.connection_uri().unwrap())
                .await
                .unwrap(),
        );
        let mut builder = config.builder(toasty::models!()).unwrap();
        builder.pool_health_check_interval(sweep);
        builder.build(driver).await.unwrap()
    }

    /// As if another connection had just met a stale plan.
    fn a_stale_plan_now() {
        let since = u64::try_from(epoch().elapsed().as_nanos()).unwrap();
        LAST_STALE_PLAN.fetch_max(since + 1, Ordering::SeqCst);
    }

    #[tokio::test]
    #[ignore = "needs AXA_TEST_DB_URL"]
    async fn an_idle_connection_from_before_a_stale_plan_is_retired_when_pinged() {
        // Without a sweep, the pool hands the old connection out again, and only its
        // next operation retires it.
        let mut unswept = one_connection(None).await;
        let old = backend(&mut unswept).await;
        a_stale_plan_now();
        assert_eq!(backend(&mut unswept).await, old, "its next operation");
        assert_ne!(backend(&mut unswept).await, old, "then it is gone");

        // A sweep pings the idle connection, which answers that it is lost, so the
        // next operation already runs on a new one.
        let mut swept = one_connection(Some(Duration::from_millis(50))).await;
        let old = backend(&mut swept).await;
        a_stale_plan_now();
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_ne!(
            backend(&mut swept).await,
            old,
            "retired by the sweep's ping"
        );
    }

    #[test]
    fn a_connection_is_retired_only_if_opened_by_the_last_stale_plan() {
        let second = Duration::from_secs(1);
        // Never a stale plan: nothing is retired.
        assert!(!opened_before(0, Some(second)));
        // A stale plan at 5s: a connection opened at 0s, 1s, or 5s goes, one at 6s
        // stays.
        let at_five = 5_000_000_000 + 1;
        assert!(opened_before(at_five, None));
        assert!(opened_before(at_five, Some(Duration::ZERO)));
        assert!(opened_before(at_five, Some(second)));
        assert!(opened_before(at_five, Some(5 * second)));
        assert!(!opened_before(at_five, Some(6 * second)));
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
        let text = format!("{:?}", PoolConfig::new("postgresql://me:hunter2@db/app"));
        assert!(!text.contains("hunter2"), "{text}");
        assert!(text.contains("max_connections"), "{text}");
    }

    #[test]
    fn identifiers_are_quoted() {
        assert_eq!(quote_identifier("users").as_deref(), Some("\"users\""));
        assert_eq!(quote_identifier("_a1").as_deref(), Some("\"_a1\""));
    }

    #[test]
    fn unsafe_identifiers_are_refused() {
        for name in [
            "", "1users", "Users", "a b", "a\"b", "a;b", "a.b", "users--", "é",
        ] {
            assert_eq!(quote_identifier(name), None, "{name:?}");
        }
        assert!(quote_all(&["good", "bad name"]).is_err());
    }

    #[test]
    fn errors_that_are_not_from_the_database_are_not_unique_violations() {
        assert!(!is_unique_violation(&toasty::Error::record_not_found(
            "nothing"
        )));
    }

    #[test]
    fn opened_before_boundary_and_row_security_holds_are_exact() {
        assert!(!opened_before(10, Some(Duration::from_nanos(10))));
        assert!(opened_before(10, Some(Duration::from_nanos(9))));
        assert!(opened_before(10, None));

        assert!(
            RowSecurity {
                role: "app".to_string(),
                bypasses: false,
                unprotected: Vec::new(),
            }
            .holds()
        );
        assert!(
            !RowSecurity {
                role: "app".to_string(),
                bypasses: true,
                unprotected: Vec::new(),
            }
            .holds()
        );
        assert!(
            !RowSecurity {
                role: "app".to_string(),
                bypasses: false,
                unprotected: vec!["items".to_string()],
            }
            .holds()
        );
        assert!(
            !RowSecurity {
                role: "app".to_string(),
                bypasses: true,
                unprotected: vec!["items".to_string()],
            }
            .holds()
        );
    }
}
