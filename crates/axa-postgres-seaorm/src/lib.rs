//! `SeaORM` connections, migrations, schema helpers, and test resets.
//!
//! This crate has the same shape as `axa-postgres-sqlx`, `axa-postgres-diesel`, and `axa-postgres-toasty`: a
//! [`Pool`], a [`PoolConfig`], [`connect`], [`ping`], [`migrate`], [`revert`],
//! [`pending`], [`truncate`], [`dangerously_recreate`], [`is_unique_violation`], and
//! [`quote_identifier`]. The migration functions take the service's `Migrator` as a
//! type, as `sea-orm-migration` does.
//!
//! It also makes leaving Loco easy. A project keeps `SeaORM` and most of its code,
//! because the helpers Loco provided keep their names and behaviour:
//!
//! | Loco | Here |
//! |---|---|
//! | `loco_rs::model::{ModelError, ModelResult}` | `axa::model`, for every database |
//! | `loco_rs::model::query::condition()` | [`query::condition`] |
//! | `loco_rs::schema` | [`schema`] |
//! | `loco_rs::validation::Validatable` | `axa::validation`, for every database |
//! | `loco_rs::db::truncate_table` | [`truncate_table`] |
//!
//! ```no_run
//! use axa_postgres_seaorm::{PoolConfig, connect};
//!
//! # async fn run() -> Result<(), axa_postgres_seaorm::sea_orm::DbErr> {
//! let db = connect(&PoolConfig::new("postgres://localhost/app")).await?;
//! # Ok(())
//! # }
//! ```

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub use sea_orm;
use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DatabaseTransaction, DbBackend,
    DbErr, EntityTrait, SqlErr, Statement, TransactionTrait,
};
pub use sea_orm_migration;
use sea_orm_migration::MigratorTrait;

pub mod query;
pub mod schema;

/// The handle a service holds: `SeaORM`'s connection, which owns a pool.
pub type Pool = DatabaseConnection;

/// What this crate's functions return on failure.
pub type Error = DbErr;

/// Pool settings.
#[derive(Clone, PartialEq, Eq)]
pub struct PoolConfig {
    /// Connection string.
    pub uri: String,
    /// Connections kept open.
    pub min_connections: u32,
    /// Largest number of connections.
    pub max_connections: u32,
    /// How long to wait for a connection, in milliseconds.
    pub connect_timeout_ms: u64,
    /// How long an idle connection stays open, in milliseconds.
    pub idle_timeout_ms: u64,
    /// Log every statement.
    pub enable_logging: bool,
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
    /// Leaves the connection string out, because it can carry a password.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PoolConfig")
            .field("min_connections", &self.min_connections)
            .field("max_connections", &self.max_connections)
            .field("connect_timeout_ms", &self.connect_timeout_ms)
            .field("idle_timeout_ms", &self.idle_timeout_ms)
            .field("enable_logging", &self.enable_logging)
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
            min_connections: 1,
            max_connections: 10,
            connect_timeout_ms: 5_000,
            idle_timeout_ms: 600_000,
            enable_logging: false,
            statement_timeout_ms: 0,
            application_name: String::new(),
            read_only: false,
        }
    }

    /// The `SeaORM` options these settings describe, including session settings when valid.
    #[must_use]
    pub fn options(&self) -> ConnectOptions {
        let uri = self.connection_uri().unwrap_or_else(|_| self.uri.clone());
        self.options_for(uri)
    }

    /// These settings, connecting to `uri`.
    fn options_for(&self, uri: String) -> ConnectOptions {
        let mut options = ConnectOptions::new(uri);
        options
            .min_connections(self.min_connections)
            .max_connections(self.max_connections)
            .connect_timeout(Duration::from_millis(self.connect_timeout_ms))
            .idle_timeout(Duration::from_millis(self.idle_timeout_ms))
            .sqlx_logging(self.enable_logging)
            // Retire a connection whose cached statements a migration has made stale.
            .map_sqlx_postgres_before_acquire(|_connection, meta| {
                Box::pin(async move { Ok(!opened_before_last_stale_plan(meta.age)) })
            });
        options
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

/// The sqlx error under a `SeaORM` error, when there is one.
fn sqlx_error(error: &DbErr) -> Option<&sea_orm::sqlx::Error> {
    use sea_orm::RuntimeErr;
    match error {
        DbErr::Exec(RuntimeErr::SqlxError(error)) | DbErr::Query(RuntimeErr::SqlxError(error)) => {
            Some(error.as_ref())
        }
        _ => None,
    }
}

/// Whether `error` is Postgres refusing a statement this connection prepared before a
/// migration changed what it returns: SQLSTATE `0A000` from `RevalidateCachedQuery`
/// (in English: "cached plan must not change result type"). Each pooled connection that
/// cached the statement fails so once, and a fresh connection does not.
#[must_use]
pub fn is_stale_plan(error: &DbErr) -> bool {
    sqlx_error(error)
        .and_then(sea_orm::sqlx::Error::as_database_error)
        .is_some_and(|error| {
            error.code().as_deref() == Some("0A000")
                && (error
                    .try_downcast_ref::<sea_orm::sqlx::postgres::PgDatabaseError>()
                    .and_then(sea_orm::sqlx::postgres::PgDatabaseError::routine)
                    == Some("RevalidateCachedQuery")
                    || error
                        .message()
                        .contains("cached plan must not change result type"))
        })
}

/// Record `error` if it is a stale plan, so that every connection opened before now is
/// retired when next acquired, from every pool [`connect`] opened in this process, and
/// the next attempt runs on a fresh one. Returns whether it was. `axa::Error` calls
/// this for every `SeaORM` error it answers, so a service that turns `SeaORM` errors
/// into it needs nothing more.
pub fn note_stale_plan(error: &DbErr) -> bool {
    if !is_stale_plan(error) {
        return false;
    }
    let since = u64::try_from(epoch().elapsed().as_nanos()).unwrap_or(u64::MAX - 1);
    LAST_STALE_PLAN.fetch_max(since.checked_add(1).unwrap_or(u64::MAX), Ordering::SeqCst);
    true
}

/// Whether a connection `age` old was opened at or before the last stale plan.
fn opened_before_last_stale_plan(age: Duration) -> bool {
    opened_before(
        LAST_STALE_PLAN.load(Ordering::SeqCst),
        epoch().elapsed(),
        age,
    )
}

/// Whether a connection `age` old at `now`, both since [`EPOCH`], was opened at or
/// before `last`, as [`LAST_STALE_PLAN`] holds it.
fn opened_before(last: u64, now: Duration, age: Duration) -> bool {
    if last == 0 {
        return false;
    }
    now.checked_sub(age).unwrap_or(Duration::ZERO)
        <= Duration::from_nanos(last.checked_sub(1).unwrap_or(0))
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
    pub fn connection_uri(&self) -> Result<String, DbErr> {
        session_uri(
            &self.uri,
            self.statement_timeout_ms,
            &self.application_name,
            self.read_only,
        )
        .map_err(DbErr::Custom)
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

/// Decode percent-escapes in a parameter's name, failing closed (`None`) on invalid `%`.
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

/// Open a pool.
///
/// # Errors
///
/// Fails when the database cannot be reached.
pub async fn connect(config: &PoolConfig) -> Result<DatabaseConnection, DbErr> {
    Database::connect(config.options_for(config.connection_uri()?)).await
}

/// Delete every row of one entity's table. Rows in other tables are left
/// alone, so a test that needs a truly empty database should use
/// `Migrator::fresh` instead.
///
/// # Errors
///
/// Propagates the database error.
pub async fn truncate_table<T: EntityTrait>(
    db: &DatabaseConnection,
    _entity: T,
) -> Result<(), DbErr> {
    T::delete_many().exec(db).await?;
    Ok(())
}

/// Check the database connection.
///
/// # Errors
///
/// Fails when the database does not answer.
pub async fn ping(pool: &Pool) -> Result<(), DbErr> {
    pool.ping().await
}

/// Held while migrations are applied or reverted, so that processes booting together take
/// turns. It spells `axa_migr`.
const MIGRATION_LOCK: i64 = 0x6178_615f_6d69_6772;

/// A connection of its own that holds [`MIGRATION_LOCK`] until it is dropped.
async fn migration_lock(pool: &Pool) -> Result<sqlx::PgConnection, DbErr> {
    let error = |error| DbErr::Conn(sea_orm::RuntimeErr::SqlxError(std::sync::Arc::new(error)));
    if pool.get_database_backend() != sea_orm::DbBackend::Postgres {
        return Err(DbErr::Custom(
            "pool is not a Postgres connection".to_string(),
        ));
    }
    let mut connection = pool
        .get_postgres_connection_pool()
        .acquire()
        .await
        .map_err(error)?
        .detach();
    // Only the lock lives on this connection. Each failed try ends its
    // snapshot so a concurrent index in the first replica can finish.
    loop {
        let held: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
            .bind(MIGRATION_LOCK)
            .fetch_one(&mut connection)
            .await
            .map_err(error)?;
        if held {
            return Ok(connection);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Apply every pending migration of `M`. Processes that call this together take turns,
/// under a lock held on a connection beside the pool's.
///
/// # Errors
///
/// Fails on a database error, and then no later migration is tried.
pub async fn migrate<M: MigratorTrait>(pool: &Pool) -> Result<(), DbErr> {
    let lock = migration_lock(pool).await?;
    let outcome = M::up(pool, None).await;
    drop(lock);
    outcome
}

/// Revert the last `steps` applied migrations of `M`, newest first.
///
/// # Errors
///
/// Fails on a database error.
pub async fn revert<M: MigratorTrait>(pool: &Pool, steps: u32) -> Result<(), DbErr> {
    let lock = migration_lock(pool).await?;
    let outcome = M::down(pool, Some(steps)).await;
    drop(lock);
    outcome
}

/// The names of the migrations of `M` not yet applied, in order. This only reads
/// the database, even before the history table exists.
///
/// # Errors
///
/// Fails on a database error.
pub async fn pending<M: MigratorTrait>(pool: &Pool) -> Result<Vec<String>, DbErr> {
    Ok(M::get_pending_migrations_read_only(pool)
        .await?
        .iter()
        .map(|migration| migration.name().to_string())
        .collect())
}

/// Drop every table, then apply every migration of `M` from the start, as
/// `Migrator::fresh` does. This destroys data: `axa::cli` allows it only in
/// development and test, and only when confirmed.
///
/// What goes is `Migrator::fresh`'s choice: tables, the views on them, and enum types. A
/// view on no table makes it fail, as SeaORM tries to drop the view's type and not the
/// view: drop such a view first.
///
/// # Errors
///
/// Fails on a database error.
pub async fn dangerously_recreate<M: MigratorTrait>(pool: &Pool) -> Result<(), DbErr> {
    M::fresh(pool).await
}

/// Whether `error` is the database refusing a duplicate under a unique constraint.
#[must_use]
pub fn is_unique_violation(error: &DbErr) -> bool {
    matches!(error.sql_err(), Some(SqlErr::UniqueConstraintViolation(_)))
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

/// Whether `name` is a custom setting a service may set for row-level security: two or
/// more parts of lower-case ASCII letters, digits, and underscores, joined by dots, such
/// as `app.tenant`. A name with no dot is Postgres's own, such as `role` or
/// `search_path`, which this never sets.
///
/// ```
/// assert!(axa_postgres_seaorm::is_custom_setting("app.tenant"));
/// assert!(!axa_postgres_seaorm::is_custom_setting("search_path"));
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
/// never carries one request's tenant into the next. Run every query that needs the
/// setting on the transaction this returns.
///
/// A policy sees nothing unless the role the service connects as is subject to it: not
/// a superuser, without `BYPASSRLS`, and, if it owns the table, with
/// `FORCE ROW LEVEL SECURITY` on it. [`row_security`] checks.
///
/// # Errors
///
/// [`DbErr::Custom`] for a name [`is_custom_setting`] refuses, before anything is
/// sent, and any error from beginning the transaction or setting a value.
pub async fn begin_with(
    pool: &Pool,
    settings: &[(&str, &str)],
) -> Result<DatabaseTransaction, DbErr> {
    if let Some((name, _)) = settings.iter().find(|(name, _)| !is_custom_setting(name)) {
        return Err(DbErr::Custom(format!("not a custom setting: {name}")));
    }
    let tx = pool.begin().await?;
    for (name, value) in settings {
        tx.execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT set_config($1, $2, true)",
            [(*name).into(), (*value).into()],
        ))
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
/// Both the role and every custom setting reset automatically when the transaction
/// commits or rolls back. Call [`row_security_for_role`] at boot to verify `role`.
///
/// # Errors
///
/// [`DbErr::Custom`] when `role` is not a plain lower-case identifier up to 63 bytes or
/// any setting name is refused by [`is_custom_setting`], before anything is sent, and
/// any error from beginning the transaction, switching roles, or setting a value.
pub async fn begin_with_role(
    pool: &Pool,
    role: &str,
    settings: &[(&str, &str)],
) -> Result<DatabaseTransaction, DbErr> {
    let quoted =
        quote_role(role).ok_or_else(|| DbErr::Custom(format!("invalid role name: {role}")))?;
    if let Some((name, _)) = settings.iter().find(|(name, _)| !is_custom_setting(name)) {
        return Err(DbErr::Custom(format!("not a custom setting: {name}")));
    }
    let tx = pool.begin().await?;
    tx.execute_raw(Statement::from_string(
        DbBackend::Postgres,
        format!("SET LOCAL ROLE {quoted}"),
    ))
    .await?;
    for (name, value) in settings {
        tx.execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT set_config($1, $2, true)",
            [(*name).into(), (*value).into()],
        ))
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
/// [`DbErr::Custom`] when a transaction-local canary disappears between statements or
/// leaks past rollback, or any database error from the probe queries.
pub async fn verify_transaction_locals(pool: &Pool) -> Result<(), DbErr> {
    static NEXT_CANARY: AtomicU64 = AtomicU64::new(1);
    let canary = format!("axa-tx-{}", NEXT_CANARY.fetch_add(1, Ordering::Relaxed));
    let tx = pool.begin().await?;
    tx.execute_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT set_config('axa.tx_canary', $1, true)",
        [canary.clone().into()],
    ))
    .await?;
    let observed = tx
        .query_one_raw(Statement::from_string(
            DbBackend::Postgres,
            "SELECT COALESCE(current_setting('axa.tx_canary', true), '') AS v",
        ))
        .await?
        .map(|row| row.try_get::<String>("", "v"))
        .transpose()?
        .unwrap_or_else(String::new);
    tx.rollback().await?;
    if observed != canary {
        return Err(DbErr::Custom(
            "transaction-local settings did not persist across statements; \
             check for a connection pooler in statement mode"
                .to_string(),
        ));
    }
    let after = pool
        .query_one_raw(Statement::from_string(
            DbBackend::Postgres,
            "SELECT COALESCE(current_setting('axa.tx_canary', true), '') AS v",
        ))
        .await?
        .map(|row| row.try_get::<String>("", "v"))
        .transpose()?
        .unwrap_or_else(String::new);
    if after == canary {
        return Err(DbErr::Custom(
            "transaction-local settings persisted after rollback; \
             connection state is not transaction-scoped"
                .to_string(),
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
/// [`DbErr::Custom`] when transaction-local settings do not persist across statements,
/// or any error from the queries.
pub async fn row_security<S: AsRef<str>>(pool: &Pool, tables: &[S]) -> Result<RowSecurity, DbErr> {
    verify_transaction_locals(pool).await?;
    let role = pool
        .query_one_raw(Statement::from_string(
            DbBackend::Postgres,
            "SELECT current_user::text AS role, rolsuper OR rolbypassrls AS bypasses
             FROM pg_roles WHERE rolname = current_user",
        ))
        .await?
        .ok_or_else(|| DbErr::Custom("no row for the current role".to_string()))?;
    let mut unprotected = Vec::new();
    for table in tables {
        let table = table.as_ref();
        let forced = pool
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT relrowsecurity AND relforcerowsecurity AS forced FROM pg_class
                 WHERE oid = to_regclass($1)",
                [table.into()],
            ))
            .await?
            .map(|row| row.try_get::<bool>("", "forced"))
            .transpose()?;
        if forced != Some(true) {
            unprotected.push(table.to_string());
        }
    }
    Ok(RowSecurity {
        role: role.try_get("", "role")?,
        bypasses: role.try_get("", "bypasses")?,
        unprotected,
    })
}

/// Ask Postgres whether row-level security applies to `role` (assumed per transaction
/// via [`begin_with_role`]), whether the pool's login role may `SET LOCAL ROLE` to it,
/// and whether each of `tables` has row-level security enabled and forced.
///
/// # Errors
///
/// [`DbErr::Custom`] when `role` is invalid, does not exist, or cannot be assumed by
/// the pool's login role, or any database error from the queries.
pub async fn row_security_for_role<S: AsRef<str>>(
    pool: &Pool,
    role: &str,
    tables: &[S],
) -> Result<RowSecurity, DbErr> {
    if quote_role(role).is_none() {
        return Err(DbErr::Custom(format!("invalid role name: {role}")));
    }
    verify_transaction_locals(pool).await?;
    let Some(found) = pool
        .query_one_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT rolname::text AS role,
                    rolsuper OR rolbypassrls AS bypasses,
                    CASE WHEN current_setting('server_version_num')::int >= 160000
                         THEN pg_has_role(current_user, oid, 'SET')
                         ELSE pg_has_role(current_user, oid, 'MEMBER')
                    END AS can_set
             FROM pg_roles WHERE rolname = $1",
            [role.into()],
        ))
        .await?
    else {
        return Err(DbErr::Custom(format!("role does not exist: {role}")));
    };
    let can_set: bool = found.try_get("", "can_set")?;
    if !can_set {
        return Err(DbErr::Custom(format!(
            "current role cannot SET ROLE to {role}"
        )));
    }
    let mut unprotected = Vec::new();
    for table in tables {
        let table = table.as_ref();
        let forced = pool
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT relrowsecurity AND relforcerowsecurity AS forced FROM pg_class
                 WHERE oid = to_regclass($1)",
                [table.into()],
            ))
            .await?
            .map(|row| row.try_get::<bool>("", "forced"))
            .transpose()?;
        if forced != Some(true) {
            unprotected.push(table.to_string());
        }
    }
    Ok(RowSecurity {
        role: found.try_get("", "role")?,
        bypasses: found.try_get("", "bypasses")?,
        unprotected,
    })
}

/// Empty `tables` and restart their identities, for a test. Every name must be a
/// plain lower-case identifier. [`truncate_table`] empties one entity's table.
///
/// # Errors
///
/// Fails on a database error, or a name that is not a plain identifier, before
/// anything is emptied.
pub async fn truncate<S: AsRef<str>>(pool: &Pool, tables: &[S]) -> Result<(), DbErr> {
    if tables.is_empty() {
        return Ok(());
    }
    let tables = tables
        .iter()
        .map(|name| {
            quote_identifier(name.as_ref())
                .ok_or_else(|| DbErr::Custom(format!("invalid identifier: {}", name.as_ref())))
        })
        .collect::<Result<Vec<_>, _>>()?
        .join(", ");
    pool.execute_unprepared(&format!("TRUNCATE {tables} RESTART IDENTITY CASCADE"))
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(!opened_before(0, 10 * second, 9 * second));
        // A stale plan at 5s: a connection opened at 1s or 5s goes, one at 6s stays.
        let at_five = 5_000_000_000 + 1;
        assert!(opened_before(at_five, 10 * second, 9 * second));
        assert!(opened_before(at_five, 10 * second, 5 * second));
        assert!(!opened_before(at_five, 10 * second, 4 * second));
        // An age past the epoch is opened before anything.
        assert!(opened_before(at_five, second, 9 * second));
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
    fn identifiers_are_quoted_and_unsafe_ones_refused() {
        assert_eq!(quote_identifier("users").as_deref(), Some("\"users\""));
        for name in ["", "1users", "Users", "a b", "a\"b", "a;b", "a.b"] {
            assert_eq!(quote_identifier(name), None, "{name:?}");
        }
    }

    #[test]
    fn errors_that_are_not_from_the_database_are_not_unique_violations() {
        assert!(!is_unique_violation(&DbErr::Custom("nothing".to_string())));
    }

    #[test]
    fn debug_text_leaves_out_the_connection_string() {
        let text = format!("{:?}", PoolConfig::new("postgres://me:hunter2@db/app"));
        assert!(!text.contains("hunter2"), "{text}");
        assert!(text.contains("max_connections"), "{text}");
    }

    #[test]
    fn the_default_timeouts_suit_a_real_database() {
        let config = PoolConfig::new("postgres://x");
        assert_eq!(config.connect_timeout_ms, 5_000);
        assert_eq!(config.idle_timeout_ms, 600_000);
    }

    #[test]
    fn pool_settings_reach_the_options() {
        let config = PoolConfig {
            min_connections: 2,
            max_connections: 7,
            connect_timeout_ms: 1_500,
            idle_timeout_ms: 9_500,
            ..PoolConfig::new("postgres://x")
        };
        let options = config.options();
        assert_eq!(options.get_min_connections(), Some(2));
        assert_eq!(options.get_max_connections(), Some(7));
        assert_eq!(
            options.get_connect_timeout(),
            Some(Duration::from_millis(1_500))
        );
        assert_eq!(
            options.get_idle_timeout(),
            Some(Some(Duration::from_millis(9_500)))
        );
    }
}
