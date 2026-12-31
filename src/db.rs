//! Database connections from configuration, for whichever database feature is on.
//!
//! Each database crate has the same shape: a `Pool`, a `PoolConfig`, `connect`,
//! `ping`, `migrate`, `pending`, `truncate`, `dangerously_recreate`,
//! `is_unique_violation`, and `quote_identifier`, and `revert` where its migrations
//! have down steps. Here, each `PoolConfig` is built from the
//! [database settings](crate::config::Database), and `connect` opens the handle
//! [`crate::AppContext`] holds.

#[cfg(all(feature = "mysql-seaorm", not(feature = "postgres-seaorm")))]
pub use axa_mysql_seaorm::truncate_table;
#[cfg(feature = "postgres-seaorm")]
pub use axa_postgres_seaorm::truncate_table;
#[cfg(all(
    feature = "sqlite-seaorm",
    not(any(feature = "postgres-seaorm", feature = "mysql-seaorm"))
))]
pub use axa_sqlite_seaorm::truncate_table;

#[cfg(not(axa_db = "none"))]
use crate::Result;
#[cfg(any(
    feature = "postgres-sqlx",
    feature = "postgres-seaorm",
    feature = "postgres-diesel",
    feature = "postgres-toasty",
    feature = "mysql-sqlx",
    feature = "mysql-seaorm",
    feature = "mysql-diesel",
    feature = "mysql-toasty",
    feature = "sqlite-sqlx",
    feature = "sqlite-seaorm",
    feature = "sqlite-diesel"
))]
use crate::config::Database;

/// The pool settings in the configuration.
#[cfg(feature = "postgres-sqlx")]
impl From<&Database> for axa_postgres_sqlx::PoolConfig {
    fn from(config: &Database) -> Self {
        Self {
            uri: config.uri.clone(),
            min_connections: config.min_connections,
            max_connections: config.max_connections,
            connect_timeout_ms: config.connect_timeout,
            idle_timeout_ms: config.idle_timeout,
            statement_timeout_ms: config.statement_timeout_ms,
            application_name: config.application_name.clone(),
            read_only: config.read_only,
        }
    }
}

/// The pool settings in the configuration.
#[cfg(feature = "postgres-seaorm")]
impl From<&Database> for axa_postgres_seaorm::PoolConfig {
    fn from(config: &Database) -> Self {
        Self {
            uri: config.uri.clone(),
            min_connections: config.min_connections,
            max_connections: config.max_connections,
            connect_timeout_ms: config.connect_timeout,
            idle_timeout_ms: config.idle_timeout,
            enable_logging: config.enable_logging,
            statement_timeout_ms: config.statement_timeout_ms,
            application_name: config.application_name.clone(),
            read_only: config.read_only,
        }
    }
}

/// The pool settings in the configuration. Diesel's pool keeps no minimum, and
/// closes no idle connection, so it reads the most connections and the wait.
#[cfg(feature = "postgres-diesel")]
impl From<&Database> for axa_postgres_diesel::PoolConfig {
    fn from(config: &Database) -> Self {
        Self {
            uri: config.uri.clone(),
            max_connections: usize::try_from(config.max_connections).unwrap_or(usize::MAX), // ARI-12
            wait_timeout: std::time::Duration::from_millis(config.connect_timeout),
            statement_timeout_ms: config.statement_timeout_ms,
            application_name: config.application_name.clone(),
            read_only: config.read_only,
        }
    }
}

/// The pool settings in the configuration. Toasty's pool keeps no minimum.
#[cfg(feature = "postgres-toasty")]
impl From<&Database> for axa_postgres_toasty::PoolConfig {
    fn from(config: &Database) -> Self {
        Self {
            uri: config.uri.clone(),
            max_connections: config.max_connections,
            connect_timeout_ms: config.connect_timeout,
            idle_timeout_ms: config.idle_timeout,
            statement_timeout_ms: config.statement_timeout_ms,
            application_name: config.application_name.clone(),
            read_only: config.read_only,
        }
    }
}

/// The pool settings in the configuration.
#[cfg(feature = "mysql-sqlx")]
impl From<&Database> for axa_mysql_sqlx::PoolConfig {
    fn from(config: &Database) -> Self {
        Self {
            uri: config.uri.clone(),
            min_connections: config.min_connections,
            max_connections: config.max_connections,
            connect_timeout_ms: config.connect_timeout,
            idle_timeout_ms: config.idle_timeout,
            statement_timeout_ms: config.statement_timeout_ms,
            read_only: config.read_only,
        }
    }
}

/// The pool settings in the configuration.
#[cfg(feature = "mysql-seaorm")]
impl From<&Database> for axa_mysql_seaorm::PoolConfig {
    fn from(config: &Database) -> Self {
        Self {
            uri: config.uri.clone(),
            min_connections: config.min_connections,
            max_connections: config.max_connections,
            connect_timeout_ms: config.connect_timeout,
            idle_timeout_ms: config.idle_timeout,
            enable_logging: config.enable_logging,
            statement_timeout_ms: config.statement_timeout_ms,
            read_only: config.read_only,
        }
    }
}

/// The pool settings in the configuration. Diesel's pool keeps no minimum, and
/// closes no idle connection, so it reads the most connections and the wait.
#[cfg(feature = "mysql-diesel")]
impl From<&Database> for axa_mysql_diesel::PoolConfig {
    fn from(config: &Database) -> Self {
        Self {
            uri: config.uri.clone(),
            max_connections: usize::try_from(config.max_connections).unwrap_or(usize::MAX), // ARI-12
            wait_timeout: std::time::Duration::from_millis(config.connect_timeout),
            statement_timeout_ms: config.statement_timeout_ms,
            read_only: config.read_only,
        }
    }
}

/// The pool settings in the configuration. Toasty's pool keeps no minimum.
#[cfg(feature = "mysql-toasty")]
impl From<&Database> for axa_mysql_toasty::PoolConfig {
    fn from(config: &Database) -> Self {
        Self {
            uri: config.uri.clone(),
            max_connections: config.max_connections,
            connect_timeout_ms: config.connect_timeout,
            idle_timeout_ms: config.idle_timeout,
            statement_timeout_ms: config.statement_timeout_ms,
            read_only: config.read_only,
        }
    }
}

/// The pool settings in the configuration.
#[cfg(feature = "sqlite-sqlx")]
impl From<&Database> for axa_sqlite_sqlx::PoolConfig {
    fn from(config: &Database) -> Self {
        Self {
            uri: config.uri.clone(),
            min_connections: config.min_connections,
            max_connections: config.max_connections,
            connect_timeout_ms: config.connect_timeout,
            idle_timeout_ms: config.idle_timeout,
            ..axa_sqlite_sqlx::PoolConfig::new(String::new())
        }
    }
}

/// The pool settings in the configuration.
#[cfg(feature = "sqlite-seaorm")]
impl From<&Database> for axa_sqlite_seaorm::PoolConfig {
    fn from(config: &Database) -> Self {
        Self {
            uri: config.uri.clone(),
            min_connections: config.min_connections,
            max_connections: config.max_connections,
            connect_timeout_ms: config.connect_timeout,
            idle_timeout_ms: config.idle_timeout,
            enable_logging: config.enable_logging,
            ..axa_sqlite_seaorm::PoolConfig::new(String::new())
        }
    }
}

/// The pool settings in the configuration. Diesel's pool keeps no minimum, and
/// closes no idle connection, so it reads the most connections and the wait.
#[cfg(feature = "sqlite-diesel")]
impl From<&Database> for axa_sqlite_diesel::PoolConfig {
    fn from(config: &Database) -> Self {
        Self {
            uri: config.uri.clone(),
            max_connections: usize::try_from(config.max_connections).unwrap_or(usize::MAX), // ARI-12
            wait_timeout: std::time::Duration::from_millis(config.connect_timeout),
            ..axa_sqlite_diesel::PoolConfig::new(String::new())
        }
    }
}

/// Open the handle [`crate::AppContext`] holds, from configuration.
///
/// # Errors
///
/// Fails when the database cannot be reached.
#[cfg(any(
    axa_db = "postgres_sqlx",
    axa_db = "postgres_seaorm",
    axa_db = "postgres_diesel",
    axa_db = "mysql_sqlx",
    axa_db = "mysql_seaorm",
    axa_db = "mysql_diesel",
    axa_db = "sqlite_sqlx",
    axa_db = "sqlite_seaorm",
    axa_db = "sqlite_diesel"
))]
pub async fn connect(config: &Database) -> Result<crate::context::Db> {
    crate::tls::install_provider();
    #[cfg(axa_db = "postgres_sqlx")]
    return axa_postgres_sqlx::connect(&config.into())
        .await
        .map_err(Into::into);
    #[cfg(axa_db = "postgres_seaorm")]
    return axa_postgres_seaorm::connect(&config.into())
        .await
        .map_err(Into::into);
    #[cfg(axa_db = "postgres_diesel")]
    return axa_postgres_diesel::connect(&config.into())
        .await
        .map_err(Into::into);
    #[cfg(axa_db = "mysql_sqlx")]
    return axa_mysql_sqlx::connect(&config.into())
        .await
        .map_err(Into::into);
    #[cfg(axa_db = "mysql_seaorm")]
    return axa_mysql_seaorm::connect(&config.into())
        .await
        .map_err(Into::into);
    #[cfg(axa_db = "mysql_diesel")]
    return axa_mysql_diesel::connect(&config.into())
        .await
        .map_err(Into::into);
    #[cfg(axa_db = "sqlite_sqlx")]
    return axa_sqlite_sqlx::connect(&config.into())
        .await
        .map_err(Into::into);
    #[cfg(axa_db = "sqlite_seaorm")]
    return axa_sqlite_seaorm::connect(&config.into())
        .await
        .map_err(Into::into);
    #[cfg(axa_db = "sqlite_diesel")]
    return axa_sqlite_diesel::connect(&config.into())
        .await
        .map_err(Into::into);
}

/// Open the handle [`crate::AppContext`] holds, from configuration, for the models
/// Toasty is to know, such as `toasty::models!(User, Post)`.
///
/// # Errors
///
/// Fails when the database cannot be reached.
#[cfg(any(axa_db = "postgres_toasty", axa_db = "mysql_toasty"))]
pub async fn connect(
    config: &Database,
    models: toasty_models::ModelSet,
) -> Result<crate::context::Db> {
    crate::tls::install_provider();
    #[cfg(axa_db = "postgres_toasty")]
    let db = axa_postgres_toasty::connect(&config.into(), models).await?;
    #[cfg(axa_db = "mysql_toasty")]
    let db = axa_mysql_toasty::connect(&config.into(), models).await?;
    Ok(db)
}

#[cfg(axa_db = "mysql_toasty")]
use axa_mysql_toasty::toasty as toasty_models;
/// The `toasty` crate, from whichever Toasty crate is on.
#[cfg(axa_db = "postgres_toasty")]
use axa_postgres_toasty::toasty as toasty_models;

/// Live snapshot of the database pool's total, idle, and maximum connections, for
/// Prometheus or operational diagnostics without wrapping the pool handle.
#[cfg(all(
    feature = "prometheus",
    any(
        axa_db = "postgres_sqlx",
        axa_db = "mysql_sqlx",
        axa_db = "sqlite_sqlx",
        axa_db = "postgres_seaorm",
        axa_db = "mysql_seaorm",
        axa_db = "sqlite_seaorm",
        axa_db = "postgres_diesel",
        axa_db = "mysql_diesel",
        axa_db = "sqlite_diesel"
    )
))]
#[must_use]
pub fn pool_snapshot(pool: &crate::context::Db) -> axa_prometheus_metrics::PoolSnapshot {
    #[cfg(any(
        axa_db = "postgres_sqlx",
        axa_db = "mysql_sqlx",
        axa_db = "sqlite_sqlx"
    ))]
    {
        axa_prometheus_metrics::PoolSnapshot {
            size: usize::try_from(pool.size()).unwrap_or(usize::MAX), // ARI-12
            idle: pool.num_idle(),
            max: Some(usize::try_from(pool.options().get_max_connections()).unwrap_or(usize::MAX)), // ARI-12
        }
    }
    #[cfg(axa_db = "postgres_seaorm")]
    {
        let inner = pool.get_postgres_connection_pool();
        axa_prometheus_metrics::PoolSnapshot {
            size: usize::try_from(inner.size()).unwrap_or(usize::MAX), // ARI-12
            idle: inner.num_idle(),
            max: Some(usize::try_from(inner.options().get_max_connections()).unwrap_or(usize::MAX)), // ARI-12
        }
    }
    #[cfg(axa_db = "mysql_seaorm")]
    {
        let inner = pool.get_mysql_connection_pool();
        axa_prometheus_metrics::PoolSnapshot {
            size: usize::try_from(inner.size()).unwrap_or(usize::MAX), // ARI-12
            idle: inner.num_idle(),
            max: Some(usize::try_from(inner.options().get_max_connections()).unwrap_or(usize::MAX)), // ARI-12
        }
    }
    #[cfg(axa_db = "sqlite_seaorm")]
    {
        let inner = pool.get_sqlite_connection_pool();
        axa_prometheus_metrics::PoolSnapshot {
            size: usize::try_from(inner.size()).unwrap_or(usize::MAX), // ARI-12
            idle: inner.num_idle(),
            max: Some(usize::try_from(inner.options().get_max_connections()).unwrap_or(usize::MAX)), // ARI-12
        }
    }
    #[cfg(any(
        axa_db = "postgres_diesel",
        axa_db = "mysql_diesel",
        axa_db = "sqlite_diesel"
    ))]
    {
        let status = pool.status();
        axa_prometheus_metrics::PoolSnapshot {
            size: status.size,
            idle: status.available,
            max: Some(status.max_size),
        }
    }
}

/// Register live database pool saturation gauges (`axa_db_pool_connections` and
/// `axa_db_pool_max_connections`) on `registry`, sampled on every scrape without
/// wrapping `pool`. `name` is the `pool` label, such as `primary` or `replica`, so that
/// each pool of a service has its own.
///
/// # Errors
///
/// Fails when `registry` already holds the metrics of a pool of this name.
#[cfg(all(
    feature = "prometheus",
    any(
        axa_db = "postgres_sqlx",
        axa_db = "mysql_sqlx",
        axa_db = "sqlite_sqlx",
        axa_db = "postgres_seaorm",
        axa_db = "mysql_seaorm",
        axa_db = "sqlite_seaorm",
        axa_db = "postgres_diesel",
        axa_db = "mysql_diesel",
        axa_db = "sqlite_diesel"
    )
))]
pub fn register_prometheus_metrics(
    registry: &axa_prometheus_metrics::Registry,
    name: &str,
    pool: crate::context::Db,
) -> Result<axa_prometheus_metrics::PoolMetrics> {
    axa_prometheus_metrics::PoolMetrics::register(registry, name, move || pool_snapshot(&pool))
        .map_err(crate::Error::wrap)
}

/// Verify that Postgres transaction-local settings (`set_config(..., true)`) persist
/// across statements in a transaction and clear once it ends, catching statement-mode
/// connection poolers (`PgBouncer` / `Odyssey` with `pool_mode = statement`).
///
/// [`require_row_security`] and [`require_row_security_for_role`] run this probe
/// automatically; call it directly when a service relies on transaction-local settings
/// outside row-level security.
///
/// # Errors
///
/// Fails when transaction-local settings disappear between statements, persist past
/// rollback, or the database cannot be queried.
#[cfg(any(
    axa_db = "postgres_sqlx",
    axa_db = "postgres_seaorm",
    axa_db = "postgres_diesel",
    axa_db = "postgres_toasty"
))]
pub async fn verify_transaction_locals(pool: &crate::context::Db) -> Result<()> {
    #[cfg(axa_db = "postgres_sqlx")]
    return axa_postgres_sqlx::verify_transaction_locals(pool)
        .await
        .map_err(Into::into);
    #[cfg(axa_db = "postgres_seaorm")]
    return axa_postgres_seaorm::verify_transaction_locals(pool)
        .await
        .map_err(Into::into);
    #[cfg(axa_db = "postgres_diesel")]
    return axa_postgres_diesel::verify_transaction_locals(pool)
        .await
        .map_err(Into::into);
    #[cfg(axa_db = "postgres_toasty")]
    return axa_postgres_toasty::verify_transaction_locals(pool)
        .await
        .map_err(Into::into);
}

/// Refuse to serve where Postgres row-level security cannot keep tenants apart: the
/// pool's role is a superuser or has `BYPASSRLS`, a statement-mode connection pooler
/// drops transaction-local settings between statements, or one of `tables` lacks
/// row-level security or `FORCE ROW LEVEL SECURITY`. Call it at boot, after migrating,
/// naming each table a policy guards. It works with whichever Postgres crate
/// [`crate::AppContext::db`] holds.
///
/// A production-like environment fails, so a misconfigured deployment never serves
/// every tenant's rows. Development and test warn and go on, so a local superuser still
/// works, but a test that proves the policies has to connect as a role they apply to.
///
/// ```ignore
/// axa::db::require_row_security(&ctx.db, &["todos"], &ctx.environment).await?;
/// ```
///
/// # Errors
///
/// In a production-like environment, when row-level security does not hold, naming the
/// role and the tables. In any environment, when the database cannot be asked.
#[cfg(any(
    axa_db = "postgres_sqlx",
    axa_db = "postgres_seaorm",
    axa_db = "postgres_diesel",
    axa_db = "postgres_toasty"
))]
pub async fn require_row_security<S: AsRef<str>>(
    pool: &crate::context::Db,
    tables: &[S],
    environment: &crate::Environment,
) -> Result<()> {
    #[cfg(axa_db = "postgres_sqlx")]
    let found = axa_postgres_sqlx::row_security(pool, tables).await?;
    #[cfg(axa_db = "postgres_seaorm")]
    let found = axa_postgres_seaorm::row_security(pool, tables).await?;
    #[cfg(axa_db = "postgres_diesel")]
    let found = axa_postgres_diesel::row_security(pool, tables).await?;
    #[cfg(axa_db = "postgres_toasty")]
    let found = axa_postgres_toasty::row_security(pool, tables).await?;
    if found.holds() {
        return Ok(());
    }
    enforce_row_security(&found.role, found.bypasses, &found.unprotected, environment)
}

/// Like [`require_row_security`], but checks a target `role` that requests assume per
/// transaction via `SET LOCAL ROLE` (`begin_with_role` / `set_local_with_role`).
///
/// Refuses to serve when `role` is invalid, missing, cannot be assumed by the pool's
/// login role, is a superuser or has `BYPASSRLS`, or when any table in `tables` lacks
/// row-level security or `FORCE ROW LEVEL SECURITY`. In development and test, bypass
/// and unprotected-table findings warn and continue, while an invalid, missing, or
/// unassumable role always returns an error.
///
/// # Errors
///
/// In a production-like environment, when row-level security does not hold for `role`.
/// In any environment, when `role` is invalid, missing, cannot be assumed by the pool's
/// login role, or when the database cannot be asked.
#[cfg(any(
    axa_db = "postgres_sqlx",
    axa_db = "postgres_seaorm",
    axa_db = "postgres_diesel",
    axa_db = "postgres_toasty"
))]
pub async fn require_row_security_for_role<S: AsRef<str>>(
    pool: &crate::context::Db,
    role: &str,
    tables: &[S],
    environment: &crate::Environment,
) -> Result<()> {
    #[cfg(axa_db = "postgres_sqlx")]
    let found = axa_postgres_sqlx::row_security_for_role(pool, role, tables).await?;
    #[cfg(axa_db = "postgres_seaorm")]
    let found = axa_postgres_seaorm::row_security_for_role(pool, role, tables).await?;
    #[cfg(axa_db = "postgres_diesel")]
    let found = axa_postgres_diesel::row_security_for_role(pool, role, tables).await?;
    #[cfg(axa_db = "postgres_toasty")]
    let found = axa_postgres_toasty::row_security_for_role(pool, role, tables).await?;
    if found.holds() {
        return Ok(());
    }
    enforce_row_security(&found.role, found.bypasses, &found.unprotected, environment)
}

#[cfg(any(
    axa_db = "postgres_sqlx",
    axa_db = "postgres_seaorm",
    axa_db = "postgres_diesel",
    axa_db = "postgres_toasty"
))]
fn enforce_row_security(
    role: &str,
    bypasses: bool,
    unprotected: &[String],
    environment: &crate::Environment,
) -> Result<()> {
    let problem = row_security_problem(role, bypasses, unprotected);
    if environment.is_production_like() {
        return Err(crate::Error::string(&problem));
    }
    tracing::warn!(problem = %problem, "row_security_does_not_hold");
    Ok(())
}

/// What is wrong, for an operator: the role and the table names, which come from the
/// database and the service's own code, and nothing a caller sent.
#[cfg(any(
    axa_db = "postgres_sqlx",
    axa_db = "postgres_seaorm",
    axa_db = "postgres_diesel",
    axa_db = "postgres_toasty"
))]
fn row_security_problem(role: &str, bypasses: bool, unprotected: &[String]) -> String {
    let mut parts = Vec::new();
    if bypasses {
        parts.push(format!(
            "role {role} is a superuser or has BYPASSRLS, so it skips every policy"
        ));
    }
    if !unprotected.is_empty() {
        parts.push(format!(
            "these tables are missing, or lack ROW LEVEL SECURITY or FORCE ROW LEVEL SECURITY: {}",
            unprotected.join(", ")
        ));
    }
    format!("row-level security does not hold: {}", parts.join("; "))
}

#[cfg(all(test, feature = "postgres-sqlx"))]
mod debug_tests {
    #[tokio::test]
    async fn a_pools_debug_text_holds_no_password() {
        let pool = sqlx::PgPool::connect_lazy("postgres://me:hunter2@db.internal/app").unwrap();
        let printed = format!("{pool:?}");
        assert!(!printed.contains("hunter2"), "{printed}");
    }

    #[test]
    fn the_row_security_problem_names_the_role_and_each_table() {
        let tables = ["todos".to_string(), "notes".to_string()];
        let text = super::row_security_problem("app", true, &tables);
        assert!(
            text.contains("role app is a superuser or has BYPASSRLS"),
            "{text}"
        );
        assert!(text.contains("todos, notes"), "{text}");
        let text = super::row_security_problem("app", false, &tables);
        assert!(!text.contains("role app"), "{text}");
        assert!(text.contains("todos, notes"), "{text}");
        let only_role = super::row_security_problem("app", true, &[]);
        assert!(only_role.contains("role app"), "{only_role}");
        assert!(!only_role.contains("these tables"), "{only_role}");

        #[cfg(axa_db = "postgres_sqlx")]
        {
            assert!(
                super::enforce_row_security("app", true, &tables, &crate::Environment::Production)
                    .is_err()
            );
            assert!(
                super::enforce_row_security("app", true, &tables, &crate::Environment::Development)
                    .is_ok()
            );
        }
    }

    #[cfg(axa_db = "postgres_sqlx")]
    #[tokio::test]
    async fn connect_and_require_row_security_surface_driver_errors() {
        let bad = crate::config::Database {
            uri: "not-a-postgres-uri".to_string(),
            min_connections: 1,
            max_connections: 1,
            connect_timeout: 50,
            idle_timeout: 50,
            enable_logging: false,
            auto_migrate: false,
            dangerously_truncate: false,
            statement_timeout_ms: 0,
            application_name: String::new(),
            read_only: false,
        };
        assert!(super::connect(&bad).await.is_err());

        let pool = sqlx::PgPool::connect_lazy("postgres://axa:axa@127.0.0.1:1/axa").unwrap();
        pool.close().await;
        assert!(
            super::require_row_security(&pool, &["todos"], &crate::Environment::Production)
                .await
                .is_err()
        );
        assert!(
            super::require_row_security_for_role(
                &pool,
                "BadRole",
                &["todos"],
                &crate::Environment::Development,
            )
            .await
            .is_err()
        );
        assert!(
            super::require_row_security_for_role(
                &pool,
                "app_role",
                &["todos"],
                &crate::Environment::Production,
            )
            .await
            .is_err()
        );
    }
}

/// Each driver's pool reads every setting it has from the configuration, and no setting
/// lands in another's place: each value below differs from the rest.
#[cfg(all(
    test,
    any(
        feature = "postgres-sqlx",
        feature = "postgres-seaorm",
        feature = "postgres-diesel",
        feature = "postgres-toasty",
        feature = "mysql-sqlx",
        feature = "mysql-seaorm",
        feature = "mysql-diesel",
        feature = "mysql-toasty",
        feature = "sqlite-sqlx",
        feature = "sqlite-seaorm",
        feature = "sqlite-diesel"
    )
))]
mod pool_config_tests {
    fn config() -> crate::config::Database {
        crate::config::Database {
            uri: "db://configured".to_string(),
            min_connections: 3,
            max_connections: 17,
            connect_timeout: 1_101,
            idle_timeout: 2_202,
            enable_logging: true,
            auto_migrate: false,
            dangerously_truncate: false,
            statement_timeout_ms: 3_303,
            application_name: "configured-app".to_string(),
            read_only: true,
        }
    }

    #[cfg(feature = "postgres-sqlx")]
    #[test]
    fn postgres_sqlx() {
        let pool = axa_postgres_sqlx::PoolConfig::from(&config());
        assert_eq!(pool.uri, "db://configured");
        assert_eq!((pool.min_connections, pool.max_connections), (3, 17));
        assert_eq!(
            (pool.connect_timeout_ms, pool.idle_timeout_ms),
            (1_101, 2_202)
        );
        assert_eq!(pool.statement_timeout_ms, 3_303);
        assert_eq!(pool.application_name, "configured-app");
        assert!(pool.read_only);
    }

    #[cfg(feature = "postgres-seaorm")]
    #[test]
    fn postgres_seaorm() {
        let pool = axa_postgres_seaorm::PoolConfig::from(&config());
        assert_eq!(pool.uri, "db://configured");
        assert_eq!((pool.min_connections, pool.max_connections), (3, 17));
        assert_eq!(
            (pool.connect_timeout_ms, pool.idle_timeout_ms),
            (1_101, 2_202)
        );
        assert!(pool.enable_logging);
        assert_eq!(pool.statement_timeout_ms, 3_303);
        assert_eq!(pool.application_name, "configured-app");
        assert!(pool.read_only);
    }

    #[cfg(feature = "postgres-diesel")]
    #[test]
    fn postgres_diesel() {
        let pool = axa_postgres_diesel::PoolConfig::from(&config());
        assert_eq!(pool.uri, "db://configured");
        assert_eq!(pool.max_connections, 17);
        assert_eq!(pool.wait_timeout, std::time::Duration::from_millis(1_101));
        assert_eq!(pool.statement_timeout_ms, 3_303);
        assert_eq!(pool.application_name, "configured-app");
        assert!(pool.read_only);
    }

    #[cfg(feature = "postgres-toasty")]
    #[test]
    fn postgres_toasty() {
        let pool = axa_postgres_toasty::PoolConfig::from(&config());
        assert_eq!(pool.uri, "db://configured");
        assert_eq!(pool.max_connections, 17);
        assert_eq!(
            (pool.connect_timeout_ms, pool.idle_timeout_ms),
            (1_101, 2_202)
        );
        assert_eq!(pool.statement_timeout_ms, 3_303);
        assert_eq!(pool.application_name, "configured-app");
        assert!(pool.read_only);
    }

    #[cfg(feature = "mysql-sqlx")]
    #[test]
    fn mysql_sqlx() {
        let pool = axa_mysql_sqlx::PoolConfig::from(&config());
        assert_eq!(pool.uri, "db://configured");
        assert_eq!((pool.min_connections, pool.max_connections), (3, 17));
        assert_eq!(
            (pool.connect_timeout_ms, pool.idle_timeout_ms),
            (1_101, 2_202)
        );
        assert_eq!(pool.statement_timeout_ms, 3_303);
        assert!(pool.read_only);
    }

    #[cfg(feature = "mysql-seaorm")]
    #[test]
    fn mysql_seaorm() {
        let pool = axa_mysql_seaorm::PoolConfig::from(&config());
        assert_eq!(pool.uri, "db://configured");
        assert_eq!((pool.min_connections, pool.max_connections), (3, 17));
        assert_eq!(
            (pool.connect_timeout_ms, pool.idle_timeout_ms),
            (1_101, 2_202)
        );
        assert!(pool.enable_logging);
        assert_eq!(pool.statement_timeout_ms, 3_303);
        assert!(pool.read_only);
    }

    #[cfg(feature = "mysql-diesel")]
    #[test]
    fn mysql_diesel() {
        let pool = axa_mysql_diesel::PoolConfig::from(&config());
        assert_eq!(pool.uri, "db://configured");
        assert_eq!(pool.max_connections, 17);
        assert_eq!(pool.wait_timeout, std::time::Duration::from_millis(1_101));
        assert_eq!(pool.statement_timeout_ms, 3_303);
        assert!(pool.read_only);
    }

    #[cfg(feature = "mysql-toasty")]
    #[test]
    fn mysql_toasty() {
        let pool = axa_mysql_toasty::PoolConfig::from(&config());
        assert_eq!(pool.uri, "db://configured");
        assert_eq!(pool.max_connections, 17);
        assert_eq!(
            (pool.connect_timeout_ms, pool.idle_timeout_ms),
            (1_101, 2_202)
        );
        assert_eq!(pool.statement_timeout_ms, 3_303);
        assert!(pool.read_only);
    }

    #[cfg(feature = "sqlite-sqlx")]
    #[test]
    fn sqlite_sqlx() {
        let pool = axa_sqlite_sqlx::PoolConfig::from(&config());
        assert_eq!(pool.uri, "db://configured");
        assert_eq!((pool.min_connections, pool.max_connections), (3, 17));
        assert_eq!(
            (pool.connect_timeout_ms, pool.idle_timeout_ms),
            (1_101, 2_202)
        );
    }

    #[cfg(feature = "sqlite-seaorm")]
    #[test]
    fn sqlite_seaorm() {
        let pool = axa_sqlite_seaorm::PoolConfig::from(&config());
        assert_eq!(pool.uri, "db://configured");
        assert_eq!((pool.min_connections, pool.max_connections), (3, 17));
        assert_eq!(
            (pool.connect_timeout_ms, pool.idle_timeout_ms),
            (1_101, 2_202)
        );
        assert!(pool.enable_logging);
    }

    #[cfg(feature = "sqlite-diesel")]
    #[test]
    fn sqlite_diesel() {
        let pool = axa_sqlite_diesel::PoolConfig::from(&config());
        assert_eq!(pool.uri, "db://configured");
        assert_eq!(pool.max_connections, 17);
        assert_eq!(pool.wait_timeout, std::time::Duration::from_millis(1_101));
    }
}
