#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "RCA-SCOPE-4: tests may unwrap"
)]
//! Behaviour against a real Postgres. Ignored by default, because these drop
//! every table in the database they are given. Run them with:
//!
//! ```sh
//! AXA_TEST_DB_URL=postgres://... cargo test -p axa-postgres-diesel -- --ignored --test-threads=1
//! ```

mod statement_proxy;

use std::{path::Path, time::Duration};

use axa_postgres_diesel::{
    Error, Pool, PoolConfig, connect, dangerously_recreate,
    diesel::{self, QueryableByName, sql_types::BigInt},
    diesel_async::RunQueryDsl,
    diesel_migrations::FileBasedMigrations,
    is_unique_violation, migrate, pending, ping, revert, truncate,
};

#[derive(QueryableByName)]
struct Count {
    #[diesel(sql_type = BigInt)]
    n: i64,
}

async fn pool() -> Pool {
    let uri = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    connect(&PoolConfig::new(uri)).await.expect("connect")
}

fn migrations() -> FileBasedMigrations {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/migrations");
    FileBasedMigrations::from_path(path).expect("load migrations")
}

async fn count(pool: &Pool, sql: &str) -> i64 {
    let mut connection = pool.get().await.unwrap();
    let row: Count = diesel::sql_query(sql)
        .get_result(&mut connection)
        .await
        .unwrap();
    row.n
}

async fn table_exists(pool: &Pool, name: &str) -> bool {
    let sql = format!("SELECT count(*) AS n FROM pg_tables WHERE tablename = '{name}'");
    count(pool, &sql).await == 1
}

async fn insert_item(pool: &Pool, name: &str) -> Result<usize, diesel::result::Error> {
    let mut connection = pool.get().await.unwrap();
    diesel::sql_query(format!("INSERT INTO items (name) VALUES ('{name}')"))
        .execute(&mut connection)
        .await
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL and drops every table in it"]
async fn pooling_and_migrations_against_postgres() {
    let pool = pool().await;
    ping(&pool).await.unwrap();

    // Recreating from anything leaves exactly the migrated schema.
    dangerously_recreate(&pool, migrations()).await.unwrap();
    assert!(table_exists(&pool, "items").await);
    assert!(table_exists(&pool, "notes").await);
    assert_eq!(
        pending(&pool, migrations()).await.unwrap(),
        Vec::<String>::new()
    );

    // Migrating again changes nothing.
    assert_eq!(migrate(&pool, migrations()).await.unwrap(), 0);

    // A violated unique constraint is recognised.
    insert_item(&pool, "one").await.unwrap();
    let error = insert_item(&pool, "one").await.unwrap_err();
    assert!(is_unique_violation(&error));

    // Truncating empties the table, even though another table references it.
    truncate(&pool, &["items"]).await.unwrap();
    assert_eq!(count(&pool, "SELECT count(*) AS n FROM items").await, 0);

    // A bad name is refused before any SQL runs.
    insert_item(&pool, "two").await.unwrap();
    assert!(matches!(
        truncate(&pool, &["items; DROP TABLE items"]).await,
        Err(Error::InvalidIdentifier(_))
    ));
    assert_eq!(count(&pool, "SELECT count(*) AS n FROM items").await, 1);

    // No tables is not an error.
    truncate::<&str>(&pool, &[]).await.unwrap();

    // Reverting one step removes only the newest migration.
    assert_eq!(revert(&pool, migrations(), 1).await.unwrap(), 1);
    assert!(table_exists(&pool, "items").await);
    assert!(!table_exists(&pool, "notes").await);
    assert_eq!(pending(&pool, migrations()).await.unwrap().len(), 1);

    // Reverting past the start stops at the start, and migrating restores it.
    assert_eq!(revert(&pool, migrations(), 5).await.unwrap(), 1);
    assert!(!table_exists(&pool, "items").await);
    assert_eq!(migrate(&pool, migrations()).await.unwrap(), 2);

    // Recreating clears data and enum types, then works a second time.
    insert_item(&pool, "three").await.unwrap();
    dangerously_recreate(&pool, migrations()).await.unwrap();
    assert_eq!(count(&pool, "SELECT count(*) AS n FROM items").await, 0);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL and drops every table in it"]
async fn recreating_keeps_extensions() {
    let pool = pool().await;
    {
        let mut connection = pool.get().await.unwrap();
        diesel::sql_query("CREATE EXTENSION IF NOT EXISTS citext")
            .execute(&mut connection)
            .await
            .unwrap();
    }
    dangerously_recreate(&pool, migrations()).await.unwrap();
    let found = count(
        &pool,
        "SELECT count(*) AS n FROM pg_extension WHERE extname = 'citext'",
    )
    .await;
    assert_eq!(found, 1);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_pool_that_is_all_in_use_answers_with_an_error_in_time() {
    let uri = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    let config = PoolConfig {
        max_connections: 1,
        // It bounds opening the first connection too, which is slow on a busy machine.
        wait_timeout: Duration::from_secs(2),
        ..PoolConfig::new(uri)
    };
    let pool = connect(&config).await.unwrap();
    let held = pool.get().await.unwrap();
    let started = std::time::Instant::now();
    let waited = tokio::time::timeout(Duration::from_secs(10), pool.get()).await;
    let elapsed = started.elapsed();
    assert!(
        (Duration::from_millis(1900)..Duration::from_secs(4)).contains(&elapsed),
        "{elapsed:?}"
    );
    assert!(waited.expect("the pool's own limit comes first").is_err());
    drop(held);
    assert!(pool.get().await.is_ok());
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn an_unreachable_database_is_an_error() {
    let config = PoolConfig::new("postgres://nobody:nothing@127.0.0.1:1/none");
    assert!(connect(&config).await.is_err());
}

#[derive(QueryableByName)]
struct Tenant {
    #[diesel(sql_type = diesel::sql_types::Text)]
    tenant: String,
}

const READ_TENANT: &str = "SELECT coalesce(current_setting('app.tenant', true), '') AS tenant";

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL as a superuser, and changes its schema"]
async fn settings_last_for_their_transaction_and_row_security_is_checked() {
    use axa_postgres_diesel::{
        diesel::result::Error as QueryError, diesel_async::AsyncConnection, row_security, set_local,
    };
    let uri = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    let mut config = PoolConfig::new(uri);
    // One connection, so a leak, or SET ROLE, reaches the next query.
    config.max_connections = 1;
    let pool = connect(&config).await.unwrap();
    {
        let mut connection = pool.get().await.unwrap();
        // Outside a transaction, the setting would last one statement, so it is refused.
        let error = set_local(&mut connection, &[("app.tenant", "acme")])
            .await
            .unwrap_err();
        assert!(matches!(error, QueryError::NotInTransaction), "{error:?}");

        let seen = connection
            .transaction(async |connection| {
                set_local(connection, &[("app.tenant", "acme")]).await?;
                let row: Tenant = diesel::sql_query(READ_TENANT)
                    .get_result(connection)
                    .await?;
                Ok::<_, QueryError>(row.tenant)
            })
            .await
            .unwrap();
        assert_eq!(seen, "acme");
        let after: Tenant = diesel::sql_query(READ_TENANT)
            .get_result(&mut connection)
            .await
            .unwrap();
        assert_eq!(after.tenant, "", "a committed setting leaked");

        let refused = connection
            .transaction(async |connection| {
                set_local(connection, &[("search_path", "evil")]).await?;
                Ok::<_, QueryError>(())
            })
            .await
            .unwrap_err();
        assert!(
            refused.to_string().contains("not a custom setting"),
            "{refused}"
        );

        for statement in [
            "DROP TABLE IF EXISTS diesel_rls_plain, diesel_rls_forced",
            "CREATE TABLE diesel_rls_plain (tenant_id TEXT)",
            "CREATE TABLE diesel_rls_forced (tenant_id TEXT)",
            "ALTER TABLE diesel_rls_forced ENABLE ROW LEVEL SECURITY",
            "ALTER TABLE diesel_rls_forced FORCE ROW LEVEL SECURITY",
            "DROP ROLE IF EXISTS axa_diesel_rls_app",
            "CREATE ROLE axa_diesel_rls_app NOLOGIN",
        ] {
            diesel::sql_query(statement)
                .execute(&mut connection)
                .await
                .unwrap();
        }
    }
    let found = row_security(
        &pool,
        &[
            "diesel_rls_plain",
            "diesel_rls_forced",
            "diesel_rls_missing",
        ],
    )
    .await
    .unwrap();
    assert!(found.bypasses);
    assert_eq!(
        found.unprotected,
        ["diesel_rls_plain", "diesel_rls_missing"]
    );
    let run = async |sql: &str| {
        let mut connection = pool.get().await.unwrap();
        diesel::sql_query(sql)
            .execute(&mut connection)
            .await
            .unwrap();
    };
    run("SET ROLE axa_diesel_rls_app").await;
    let found = row_security(&pool, &["diesel_rls_forced"]).await.unwrap();
    assert_eq!(found.role, "axa_diesel_rls_app");
    assert!(found.holds(), "{found:?}");
    run("RESET ROLE").await;
    run("DROP TABLE diesel_rls_plain, diesel_rls_forced").await;
    run("DROP ROLE axa_diesel_rls_app").await;
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL as a superuser, and changes its schema"]
async fn set_local_with_role_switches_role_and_settings_locally_and_row_security_for_role_checks_it()
 {
    use axa_postgres_diesel::{
        diesel::result::Error as QueryError, diesel_async::AsyncConnection, row_security_for_role,
        set_local_with_role,
    };
    let uri = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    let mut config = PoolConfig::new(uri);
    config.max_connections = 1;
    let pool = connect(&config).await.unwrap();
    {
        let mut connection = pool.get().await.unwrap();
        let outside = set_local_with_role(
            &mut connection,
            "axa_diesel_role_app",
            &[("app.tenant", "acme")],
        )
        .await
        .unwrap_err();
        assert!(matches!(outside, QueryError::NotInTransaction));

        let bad_role = connection
            .transaction(async |connection| {
                set_local_with_role(connection, "BadRole", &[("app.tenant", "acme")]).await
            })
            .await
            .unwrap_err();
        assert!(bad_role.to_string().contains("invalid role name"));

        for statement in [
            "DROP TABLE IF EXISTS diesel_role_items",
            "CREATE TABLE diesel_role_items (tenant_id TEXT NOT NULL)",
            "ALTER TABLE diesel_role_items ENABLE ROW LEVEL SECURITY",
            "ALTER TABLE diesel_role_items FORCE ROW LEVEL SECURITY",
            "DROP ROLE IF EXISTS axa_diesel_role_app",
            "CREATE ROLE axa_diesel_role_app NOLOGIN",
        ] {
            diesel::sql_query(statement)
                .execute(&mut connection)
                .await
                .unwrap();
        }

        let (role, tenant) = connection
            .transaction(async |connection| {
                set_local_with_role(connection, "axa_diesel_role_app", &[("app.tenant", "acme")])
                    .await?;
                let role: Tenant = diesel::sql_query("SELECT current_user::text AS tenant")
                    .get_result(connection)
                    .await?;
                let tenant: Tenant = diesel::sql_query(READ_TENANT)
                    .get_result(connection)
                    .await?;
                Ok::<_, QueryError>((role.tenant, tenant.tenant))
            })
            .await
            .unwrap();
        assert_eq!(role, "axa_diesel_role_app");
        assert_eq!(tenant, "acme");
        let after: Tenant = diesel::sql_query(READ_TENANT)
            .get_result(&mut connection)
            .await
            .unwrap();
        assert_eq!(after.tenant, "");
    }
    assert!(
        row_security_for_role(&pool, "BadRole", &["diesel_role_items"])
            .await
            .is_err()
    );
    assert!(
        row_security_for_role(&pool, "no_such_diesel_role", &["diesel_role_items"])
            .await
            .is_err()
    );
    let check = row_security_for_role(&pool, "axa_diesel_role_app", &["diesel_role_items"])
        .await
        .unwrap();
    assert_eq!(check.role, "axa_diesel_role_app");
    assert!(check.holds(), "{check:?}");

    let mut connection = pool.get().await.unwrap();
    for statement in [
        "DROP TABLE diesel_role_items",
        "DROP ROLE axa_diesel_role_app",
    ] {
        diesel::sql_query(statement)
            .execute(&mut connection)
            .await
            .unwrap();
    }
}

#[test]
fn only_custom_settings_can_be_set() {
    use axa_postgres_diesel::is_custom_setting;
    for name in ["app.tenant", "app.user_id", "a.b.c", "_x.y"] {
        assert!(is_custom_setting(name), "{name}");
    }
    for name in [
        "role",
        "search_path",
        "session_authorization",
        "app.",
        ".tenant",
        "app..tenant",
        "App.Tenant",
        "app.tenant; RESET ROLE",
        "app.2fa",
        "",
    ] {
        assert!(!is_custom_setting(name), "{name}");
    }
}

#[derive(QueryableByName)]
struct Setting {
    #[diesel(sql_type = diesel::sql_types::Text)]
    value: String,
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn every_connection_starts_with_the_session_settings() {
    let uri = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    let mut config = PoolConfig::new(uri);
    config.statement_timeout_ms = 1234;
    config.application_name = "axa-session-test".to_string();
    config.read_only = true;
    let pool = connect(&config).await.unwrap();
    let mut connection = pool.get().await.unwrap();
    let mut show = async |name: &str| -> String {
        diesel::sql_query("SELECT current_setting($1) AS value")
            .bind::<diesel::sql_types::Text, _>(name)
            .get_result::<Setting>(&mut connection)
            .await
            .unwrap()
            .value
    };
    assert_eq!(show("statement_timeout").await, "1234ms");
    assert_eq!(show("application_name").await, "axa-session-test");
    assert_eq!(show("default_transaction_read_only").await, "on");
    let refused = diesel::sql_query("CREATE TABLE axa_read_only_refused (x INT)")
        .execute(&mut connection)
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("read-only"), "{refused}");
}

/// The table a stale plan test reads.
mod stale {
    diesel::table! {
        /// One text column, first a `VARCHAR`.
        diesel_stale_plan (x) {
            /// The value.
            x -> Text,
        }
    }
}
use stale::diesel_stale_plan;

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_stale_plan_retires_the_connection_and_the_next_attempt_works() {
    use axa_postgres_diesel::{is_stale_plan, note_stale_plan};
    use diesel::QueryDsl;
    let uri = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    // One connection, so the statement cached on it is the one that goes stale.
    let mut config = PoolConfig::new(uri);
    config.max_connections = 1;
    let pool = connect(&config).await.unwrap();
    // Diesel caches the prepared statement of a query it builds.
    let select = || diesel_stale_plan::table.select(diesel_stale_plan::x);
    {
        let mut connection = pool.get().await.unwrap();
        for statement in [
            "DROP TABLE IF EXISTS diesel_stale_plan",
            "CREATE TABLE diesel_stale_plan (x VARCHAR(10))",
            "INSERT INTO diesel_stale_plan VALUES ('1')",
        ] {
            diesel::sql_query(statement)
                .execute(&mut connection)
                .await
                .unwrap();
        }
        select().load::<String>(&mut connection).await.unwrap();
        // Diesel reads either type as text, but Postgres refuses the cached plan.
        diesel::sql_query("ALTER TABLE diesel_stale_plan ALTER COLUMN x TYPE TEXT")
            .execute(&mut connection)
            .await
            .unwrap();
        let error = select().load::<String>(&mut connection).await.unwrap_err();
        assert!(is_stale_plan(&error), "{error:?}");
        assert!(note_stale_plan(&error));
    }

    // The pool hands out a fresh connection, where the statement is prepared again.
    let mut connection = pool.get().await.unwrap();
    let rows = select().load::<String>(&mut connection).await.unwrap();
    assert_eq!(rows, ["1"]);
    diesel::sql_query("DROP TABLE diesel_stale_plan")
        .execute(&mut connection)
        .await
        .unwrap();
}

#[test]
fn row_security_holds_only_with_no_bypass_and_no_unprotected_table() {
    use axa_postgres_diesel::RowSecurity;
    let security = |bypasses: bool, unprotected: &[&str]| RowSecurity {
        role: "app".into(),
        bypasses,
        unprotected: unprotected.iter().map(ToString::to_string).collect(),
    };
    assert!(security(false, &[]).holds());
    assert!(!security(true, &[]).holds());
    assert!(!security(false, &["todos"]).holds());
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn another_database_error_is_not_a_stale_plan() {
    use axa_postgres_diesel::is_stale_plan;
    let pool = pool().await;
    let mut connection = pool.get().await.unwrap();
    let error = diesel::sql_query("SELECT * FROM axa_no_such_table")
        .execute(&mut connection)
        .await
        .unwrap_err();
    assert!(!is_stale_plan(&error), "{error:?}");
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL and drops every table in it"]
async fn services_booting_together_all_migrate() {
    let pool = pool().await;
    dangerously_recreate(&pool, migrations()).await.unwrap();
    revert(&pool, migrations(), 5).await.unwrap();
    let boots: Vec<_> = (0_i32..6_i32)
        .map(|_| {
            tokio::spawn(async {
                let pool = self::pool().await;
                migrate(&pool, migrations()).await
            })
        })
        .collect();
    let mut applied = 0;
    for boot in boots {
        applied += boot.await.unwrap().unwrap();
    }
    assert_eq!(applied, 2, "each migration ran once");
    assert!(table_exists(&pool, "notes").await);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL as a superuser, and drops every table in it"]
async fn recreating_drops_views_and_types_and_keeps_what_an_extension_owns() {
    let pool = pool().await;
    dangerously_recreate(&pool, migrations()).await.unwrap();
    let run = async |sql: &str| {
        let mut connection = pool.get().await.unwrap();
        diesel::sql_query(sql)
            .execute(&mut connection)
            .await
            .unwrap();
    };
    for sql in [
        "CREATE EXTENSION IF NOT EXISTS pg_stat_statements SCHEMA public",
        "CREATE TYPE axa_mood AS ENUM ('ok')",
        "CREATE VIEW axa_view AS SELECT 1 AS one",
        "CREATE VIEW axa_view_on_view AS SELECT one FROM axa_view",
        "CREATE MATERIALIZED VIEW axa_kept_view AS SELECT one FROM axa_view",
    ] {
        run(sql).await;
    }
    dangerously_recreate(&pool, migrations()).await.unwrap();
    for (sql, expected) in [
        (
            "SELECT count(*) AS n FROM pg_class WHERE relname LIKE 'axa\\_%view'",
            0,
        ),
        (
            "SELECT count(*) AS n FROM pg_type WHERE typname = 'axa_mood'",
            0,
        ),
        (
            "SELECT count(*) AS n FROM pg_class WHERE relname = 'pg_stat_statements'",
            1,
        ),
    ] {
        assert_eq!(count(&pool, sql).await, expected, "{sql}");
    }
    run("DROP EXTENSION pg_stat_statements").await;
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL and resets the test schema"]
async fn pending_is_read_only_with_and_without_history() {
    let writer = pool().await;
    dangerously_recreate(&writer, migrations()).await.unwrap();
    diesel::sql_query("DROP TABLE __diesel_schema_migrations")
        .execute(&mut writer.get().await.unwrap())
        .await
        .unwrap();
    let reader = connect(&PoolConfig {
        read_only: true,
        ..PoolConfig::new(std::env::var("AXA_TEST_DB_URL").unwrap())
    })
    .await
    .unwrap();
    assert_eq!(pending(&reader, migrations()).await.unwrap().len(), 2);
    assert!(!table_exists(&reader, "__diesel_schema_migrations").await);
    dangerously_recreate(&writer, migrations()).await.unwrap();
    assert_eq!(
        pending(&reader, migrations()).await.unwrap(),
        Vec::<String>::new()
    );
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL and drops every table in it"]
async fn truncate_empty_migration_errors_and_advisory_lock_wait() {
    #[derive(Clone)]
    struct FailingSource;

    impl diesel::migration::MigrationSource<diesel::pg::Pg> for FailingSource {
        fn migrations(
            &self,
        ) -> diesel::migration::Result<Vec<Box<dyn diesel::migration::Migration<diesel::pg::Pg>>>>
        {
            Err("boom".into())
        }
    }

    let pool = pool().await;
    axa_postgres_diesel::verify_transaction_locals(&pool)
        .await
        .unwrap();
    truncate(&pool, &[""; 0]).await.unwrap();

    dangerously_recreate(&pool, migrations()).await.unwrap();
    let err = pending(&pool, FailingSource).await.unwrap_err();
    assert!(matches!(err, Error::Migration(_)), "{err:?}");
    let err = migrate(&pool, FailingSource).await.unwrap_err();
    assert!(matches!(err, Error::Migration(_)), "{err:?}");
    let err = revert(&pool, FailingSource, 1).await.unwrap_err();
    assert!(matches!(err, Error::Migration(_)), "{err:?}");

    // Hold the advisory lock briefly so `with_locked_harness` exercises its retry sleep.
    let mut holder = pool.get().await.unwrap();
    diesel::sql_query("SELECT pg_advisory_lock(7023471525096122226)")
        .execute(&mut holder)
        .await
        .unwrap();
    let releaser = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(120)).await;
        diesel::sql_query("SELECT pg_advisory_unlock(7023471525096122226)")
            .execute(&mut holder)
            .await
            .unwrap();
    });
    assert_eq!(migrate(&pool, migrations()).await.unwrap(), 0);
    releaser.await.unwrap();
}

/// The pooler check runs inside both boot checks, not only when called by name.
#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn row_security_checks_catch_statement_mode_pooling() {
    use axa_postgres_diesel::{row_security, row_security_for_role, verify_transaction_locals};

    let url = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    let mut config = PoolConfig::new(statement_proxy::statement_mode_url(&url));
    config.max_connections = 1;
    let proxied = connect(&config).await.unwrap();

    let errors = [
        verify_transaction_locals(&proxied).await.unwrap_err(),
        row_security(&proxied, &["pg_class"]).await.unwrap_err(),
        row_security_for_role(&proxied, "pg_monitor", &["pg_class"])
            .await
            .unwrap_err(),
    ];
    for error in errors {
        assert!(error.to_string().contains("statement mode"), "{error}");
    }
}

/// Since Postgres 16 a member of a role may lack the right to `SET ROLE` to it, which
/// is what `set_local_with_role` needs.
#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL, as a role that may create roles"]
async fn row_security_for_role_refuses_a_member_that_may_not_set_the_role() {
    use axa_postgres_diesel::row_security_for_role;

    let url = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    let admin = connect(&PoolConfig::new(url.as_str())).await.unwrap();
    let mut admin = admin.get().await.unwrap();
    for statement in [
        "DROP ROLE IF EXISTS axa_diesel_unset_login",
        "DROP ROLE IF EXISTS axa_diesel_unset_target",
        "CREATE ROLE axa_diesel_unset_login LOGIN PASSWORD 'axa'",
        "CREATE ROLE axa_diesel_unset_target NOLOGIN",
        "GRANT axa_diesel_unset_target TO axa_diesel_unset_login WITH SET FALSE",
    ] {
        diesel::sql_query(statement)
            .execute(&mut admin)
            .await
            .unwrap();
    }

    let (scheme, rest) = url.split_once("://").expect("postgres scheme");
    let server = rest.rsplit_once('@').map_or(rest, |(_, server)| server);
    let mut config = PoolConfig::new(format!("{scheme}://axa_diesel_unset_login:axa@{server}"));
    config.max_connections = 1;
    let member = connect(&config).await.unwrap();

    let refused = row_security_for_role(&member, "axa_diesel_unset_target", &[""; 0])
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("cannot SET ROLE"), "{refused}");

    diesel::sql_query("GRANT axa_diesel_unset_target TO axa_diesel_unset_login WITH SET TRUE")
        .execute(&mut admin)
        .await
        .unwrap();
    let allowed = row_security_for_role(&member, "axa_diesel_unset_target", &[""; 0])
        .await
        .unwrap();
    assert!(allowed.holds(), "{allowed:?}");
}
