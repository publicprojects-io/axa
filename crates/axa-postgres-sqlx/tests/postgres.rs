#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "RCA-SCOPE-4: tests may unwrap"
)]
//! Behaviour against a real Postgres. Ignored by default, because these drop
//! every table in the database they are given. Run them with:
//!
//! ```sh
//! AXA_TEST_DB_URL=postgres://... cargo test -p axa-postgres-sqlx -- --ignored --test-threads=1
//! ```

use std::path::Path;

use axa_postgres_sqlx::{
    BACKGROUND_LOCK, Background, Db, PoolConfig, begin_with, connect, dangerously_recreate,
    is_unique_violation, migrate, pending, pending_background, ping, revert, run_background,
    sqlx::{self, PgPool, Row, migrate::Migrator},
    status, truncate,
};

async fn pool() -> PgPool {
    let uri = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    connect(&PoolConfig::new(uri)).await.expect("connect")
}

async fn migrator() -> Migrator {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/migrations");
    Migrator::new(path).await.expect("load migrations")
}

async fn table_exists(pool: &PgPool, name: &str) -> bool {
    sqlx::query("SELECT to_regclass($1) IS NOT NULL AS found")
        .bind(name)
        .fetch_one(pool)
        .await
        .unwrap()
        .get("found")
}

async fn count_items(pool: &PgPool) -> i64 {
    sqlx::query("SELECT count(*) AS n FROM items")
        .fetch_one(pool)
        .await
        .unwrap()
        .get("n")
}

async fn insert_item(pool: &PgPool, name: &str) -> Result<i64, sqlx::Error> {
    Ok(
        sqlx::query("INSERT INTO items (name) VALUES ($1) RETURNING id")
            .bind(name)
            .fetch_one(pool)
            .await?
            .get("id"),
    )
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL and drops every table in it"]
async fn pooling_and_migrations_against_postgres() {
    let pool = pool().await;
    let migrator = migrator().await;
    ping(&pool).await.unwrap();

    // Recreating from anything leaves exactly the migrated schema.
    dangerously_recreate(&pool, &migrator).await.unwrap();
    assert!(table_exists(&pool, "items").await);
    assert!(table_exists(&pool, "notes").await);

    // Status lists both, oldest first, applied.
    let rows = status(&pool, &migrator).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].description, "create items");
    assert!(rows.iter().all(|row| row.applied));

    // Migrating again changes nothing.
    migrate(&pool, &migrator).await.unwrap();

    // A violated unique constraint is recognised, and other errors are not.
    insert_item(&pool, "one").await.unwrap();
    let error = insert_item(&pool, "one").await.unwrap_err();
    assert!(is_unique_violation(&error));
    let error = sqlx::query("SELECT * FROM missing_table")
        .execute(&pool)
        .await
        .unwrap_err();
    assert!(!is_unique_violation(&error));

    // Truncating empties the table and restarts its sequence, including when
    // another table references it.
    truncate(&pool, &["items"]).await.unwrap();
    assert_eq!(count_items(&pool).await, 0);
    assert_eq!(insert_item(&pool, "two").await.unwrap(), 1);

    // A bad name is refused before any SQL runs, and leaves the data alone.
    assert!(truncate(&pool, &["items; DROP TABLE items"]).await.is_err());
    assert_eq!(count_items(&pool).await, 1);

    // No tables is not an error.
    truncate::<&str>(&pool, &[]).await.unwrap();

    // Reverting one step removes only the newest migration.
    revert(&pool, &migrator, 1).await.unwrap();
    assert!(table_exists(&pool, "items").await);
    assert!(!table_exists(&pool, "notes").await);
    let rows = status(&pool, &migrator).await.unwrap();
    assert!(rows[0].applied);
    assert!(!rows[1].applied);

    // Reverting past the start reverts everything, and migrating restores it.
    revert(&pool, &migrator, 5).await.unwrap();
    assert!(!table_exists(&pool, "items").await);
    migrate(&pool, &migrator).await.unwrap();
    assert!(table_exists(&pool, "notes").await);

    // Recreating clears data and enum types, then works a second time.
    insert_item(&pool, "three").await.unwrap();
    dangerously_recreate(&pool, &migrator).await.unwrap();
    assert_eq!(count_items(&pool).await, 0);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL and drops every table in it"]
async fn recreating_keeps_extensions() {
    let pool = pool().await;
    let migrator = migrator().await;
    sqlx::query("CREATE EXTENSION IF NOT EXISTS citext")
        .execute(&pool)
        .await
        .unwrap();
    dangerously_recreate(&pool, &migrator).await.unwrap();
    let found: i64 = sqlx::query("SELECT count(*) AS n FROM pg_extension WHERE extname = 'citext'")
        .fetch_one(&pool)
        .await
        .unwrap()
        .get("n");
    assert_eq!(found, 1);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL and drops every table in it"]
async fn services_booting_together_all_migrate() {
    let pool = pool().await;
    let migrator = migrator().await;
    dangerously_recreate(&pool, &migrator).await.unwrap();
    revert(&pool, &migrator, 5).await.unwrap();
    let boots: Vec<_> = (0_i32..6_i32)
        .map(|_| {
            tokio::spawn(async {
                let pool = self::pool().await;
                let migrator = self::migrator().await;
                migrate(&pool, &migrator).await
            })
        })
        .collect();
    for boot in boots {
        boot.await.unwrap().unwrap();
    }
    assert!(table_exists(&pool, "notes").await);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL and drops every table in it"]
async fn status_on_a_fresh_database_shows_nothing_applied() {
    let pool = pool().await;
    let migrator = migrator().await;
    dangerously_recreate(&pool, &migrator).await.unwrap();
    sqlx::query("DROP TABLE _sqlx_migrations")
        .execute(&pool)
        .await
        .unwrap();
    let rows = status(&pool, &migrator).await.unwrap();
    assert!(rows.iter().all(|row| !row.applied));
    assert_eq!(
        pending(&pool, &migrator).await.unwrap(),
        ["1_create items", "2_create notes"]
    );
    dangerously_recreate(&pool, &migrator).await.unwrap();
    assert_eq!(
        pending(&pool, &migrator).await.unwrap(),
        Vec::<String>::new()
    );
}

/// One function, reached from the pool and from inside a transaction, in a
/// future that can be spawned.
async fn item_count(db: impl Into<Db<'_>>) -> Result<i64, sqlx::Error> {
    let mut conn = db.into().acquire().await?;
    sqlx::query_scalar("SELECT count(*) FROM items")
        .fetch_one(&mut *conn)
        .await
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL and drops every table in it"]
async fn one_function_serves_the_pool_and_a_transaction() {
    let pool = pool().await;
    let migrator = migrator().await;
    dangerously_recreate(&pool, &migrator).await.unwrap();

    let mut tx = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO items (name) VALUES ('held')")
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(item_count(&mut *tx).await.unwrap(), 1);
    // The pool cannot see what the transaction has not committed.
    assert_eq!(item_count(&pool).await.unwrap(), 0);
    tx.rollback().await.unwrap();

    let spawned = tokio::spawn({
        let pool = pool.clone();
        async move { item_count(&pool).await }
    });
    assert_eq!(spawned.await.unwrap().unwrap(), 0);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL and drops every table in it"]
async fn a_setting_lasts_for_its_transaction_and_never_reaches_the_next() {
    let uri = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    // One connection, so the next transaction is on the same one.
    let mut config = PoolConfig::new(uri);
    config.min_connections = 0;
    config.max_connections = 1;
    let pool = connect(&config).await.unwrap();
    let read = "SELECT coalesce(current_setting('app.tenant', true), '') AS tenant";

    let mut tx = begin_with(&pool, &[("app.tenant", "acme"), ("app.user_id", "42")])
        .await
        .unwrap();
    let tenant: String = sqlx::query(read)
        .fetch_one(&mut *tx)
        .await
        .unwrap()
        .get("tenant");
    assert_eq!(tenant, "acme");
    let user: String = sqlx::query("SELECT current_setting('app.user_id') AS user_id")
        .fetch_one(&mut *tx)
        .await
        .unwrap()
        .get("user_id");
    assert_eq!(user, "42");
    tx.commit().await.unwrap();
    let after: String = sqlx::query(read)
        .fetch_one(&pool)
        .await
        .unwrap()
        .get("tenant");
    assert_eq!(after, "", "a committed setting leaked into the pool");

    let mut tx = begin_with(&pool, &[("app.tenant", "globex")])
        .await
        .unwrap();
    let _: String = sqlx::query(read)
        .fetch_one(&mut *tx)
        .await
        .unwrap()
        .get("tenant");
    tx.rollback().await.unwrap();
    let after: String = sqlx::query(read)
        .fetch_one(&pool)
        .await
        .unwrap()
        .get("tenant");
    assert_eq!(after, "", "a rolled-back setting leaked into the pool");

    // A value is bound, so SQL in it is only text.
    let mut tx = begin_with(&pool, &[("app.tenant", "x'); RESET ALL; --")])
        .await
        .unwrap();
    let tenant: String = sqlx::query(read)
        .fetch_one(&mut *tx)
        .await
        .unwrap()
        .get("tenant");
    assert_eq!(tenant, "x'); RESET ALL; --");
    tx.rollback().await.unwrap();
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL as a superuser, and drops every table in it"]
async fn row_security_holds_only_for_a_role_without_bypass_on_a_forced_table() {
    use axa_postgres_sqlx::row_security;
    let uri = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    // One connection, so SET ROLE below is the role every later query runs as.
    let mut config = PoolConfig::new(uri);
    config.min_connections = 0;
    config.max_connections = 1;
    let pool = connect(&config).await.unwrap();
    for statement in [
        "DROP TABLE IF EXISTS rls_plain, rls_enabled, rls_forced",
        "CREATE TABLE rls_plain (tenant_id TEXT)",
        "CREATE TABLE rls_enabled (tenant_id TEXT)",
        "ALTER TABLE rls_enabled ENABLE ROW LEVEL SECURITY",
        "CREATE TABLE rls_forced (tenant_id TEXT)",
        "ALTER TABLE rls_forced ENABLE ROW LEVEL SECURITY",
        "ALTER TABLE rls_forced FORCE ROW LEVEL SECURITY",
        "DROP ROLE IF EXISTS axa_rls_app",
        "CREATE ROLE axa_rls_app NOLOGIN",
    ] {
        sqlx::query(statement).execute(&pool).await.unwrap();
    }
    let tables = ["rls_plain", "rls_enabled", "rls_forced", "rls_missing"];

    let as_superuser = row_security(&pool, &tables).await.unwrap();
    assert!(as_superuser.bypasses);
    assert_eq!(
        as_superuser.unprotected,
        ["rls_plain", "rls_enabled", "rls_missing"]
    );
    assert!(!as_superuser.holds());

    sqlx::query("SET ROLE axa_rls_app")
        .execute(&pool)
        .await
        .unwrap();
    let as_app = row_security(&pool, &["rls_forced"]).await.unwrap();
    assert_eq!(as_app.role, "axa_rls_app");
    assert!(!as_app.bypasses);
    assert!(as_app.holds(), "{as_app:?}");
    sqlx::query("RESET ROLE").execute(&pool).await.unwrap();

    sqlx::query("ALTER ROLE axa_rls_app BYPASSRLS")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("SET ROLE axa_rls_app")
        .execute(&pool)
        .await
        .unwrap();
    assert!(row_security(&pool, &["rls_forced"]).await.unwrap().bypasses);
    sqlx::query("RESET ROLE").execute(&pool).await.unwrap();
    sqlx::query("DROP TABLE rls_plain, rls_enabled, rls_forced")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DROP ROLE axa_rls_app")
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL as a superuser, and changes its schema"]
async fn begin_with_role_switches_role_and_settings_locally_and_row_security_for_role_checks_it() {
    use axa_postgres_sqlx::{begin_with_role, row_security_for_role};
    let uri = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    let mut config = PoolConfig::new(uri);
    config.min_connections = 0;
    config.max_connections = 1;
    let pool = connect(&config).await.unwrap();

    let bad_role = begin_with_role(&pool, "bad; DROP TABLE x", &[("app.tenant", "acme")])
        .await
        .unwrap_err();
    assert!(matches!(bad_role, sqlx::Error::InvalidArgument(_)));
    let long_role = "a".repeat(64);
    assert!(matches!(
        begin_with_role(&pool, &long_role, &[]).await.unwrap_err(),
        sqlx::Error::InvalidArgument(_)
    ));
    assert!(matches!(
        begin_with_role(&pool, "axa_rls_role_app", &[("role", "postgres")])
            .await
            .unwrap_err(),
        sqlx::Error::InvalidArgument(_)
    ));
    assert!(matches!(
        row_security_for_role(&pool, "BadRole", &["rls_role_items"])
            .await
            .unwrap_err(),
        sqlx::Error::InvalidArgument(_)
    ));

    for statement in [
        "DROP TABLE IF EXISTS rls_role_items",
        "CREATE TABLE rls_role_items (tenant_id TEXT NOT NULL, name TEXT NOT NULL)",
        "ALTER TABLE rls_role_items ENABLE ROW LEVEL SECURITY",
        "ALTER TABLE rls_role_items FORCE ROW LEVEL SECURITY",
        "DROP ROLE IF EXISTS axa_rls_role_app",
        "CREATE ROLE axa_rls_role_app NOLOGIN",
        "GRANT SELECT, INSERT ON rls_role_items TO axa_rls_role_app",
        "CREATE POLICY tenant_iso ON rls_role_items
            USING (tenant_id = current_setting('app.tenant', true))
            WITH CHECK (tenant_id = current_setting('app.tenant', true))",
        "INSERT INTO rls_role_items VALUES ('acme', 'a1'), ('globex', 'g1')",
    ] {
        sqlx::query(statement).execute(&pool).await.unwrap();
    }

    let check = row_security_for_role(&pool, "axa_rls_role_app", &["rls_role_items"])
        .await
        .unwrap();
    assert_eq!(check.role, "axa_rls_role_app");
    assert!(!check.bypasses);
    assert!(check.holds(), "{check:?}");

    let missing = row_security_for_role(&pool, "no_such_axa_role", &["rls_role_items"])
        .await
        .unwrap_err();
    assert!(missing.to_string().contains("does not exist"), "{missing}");

    let before_role: String = sqlx::query_scalar("SELECT current_user::text")
        .fetch_one(&pool)
        .await
        .unwrap();
    let mut tx = begin_with_role(&pool, "axa_rls_role_app", &[("app.tenant", "acme")])
        .await
        .unwrap();
    let in_tx_role: String = sqlx::query_scalar("SELECT current_user::text")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(in_tx_role, "axa_rls_role_app");
    let visible: Vec<String> = sqlx::query_scalar("SELECT name FROM rls_role_items ORDER BY name")
        .fetch_all(&mut *tx)
        .await
        .unwrap();
    assert_eq!(visible, ["a1"]);
    tx.commit().await.unwrap();

    // Role and custom setting both reset on commit.
    let after_role: String = sqlx::query_scalar("SELECT current_user::text")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(after_role, before_role);
    let after_tenant: String =
        sqlx::query_scalar("SELECT COALESCE(current_setting('app.tenant', true), '')")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(after_tenant, "");

    sqlx::query("DROP TABLE rls_role_items")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DROP ROLE axa_rls_role_app")
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn only_the_stale_plan_code_with_its_message_is_a_stale_plan() {
    use axa_postgres_sqlx::is_stale_plan;
    let pool = pool().await;
    for (code, message) in [
        ("P0001", "cached plan must not change result type"),
        ("0A000", "some other feature is not supported"),
    ] {
        let error = sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "DO $$ BEGIN RAISE EXCEPTION '{message}' USING ERRCODE = '{code}'; END $$"
        )))
        .execute(&pool)
        .await
        .unwrap_err();
        assert!(!is_stale_plan(&error), "{error:?}");
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn status_lists_a_migration_with_no_down_file() {
    let pool = pool().await;
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/simple-migrations");
    let migrator = Migrator::new(path).await.expect("load migrations");
    let rows = status(&pool, &migrator).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].description, "create tags");
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL and drops every table in it"]
async fn a_stale_plan_retires_the_connection_and_the_next_attempt_works() {
    use axa_postgres_sqlx::{is_stale_plan, note_stale_plan};
    let uri = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    // One connection, so the statement cached on it is the one that goes stale.
    let mut config = PoolConfig::new(uri);
    config.min_connections = 0;
    config.max_connections = 1;
    let pool = connect(&config).await.unwrap();
    for statement in [
        "DROP TABLE IF EXISTS stale_plan",
        "CREATE TABLE stale_plan (x INT)",
        "INSERT INTO stale_plan VALUES (1)",
    ] {
        sqlx::raw_sql(statement).execute(&pool).await.unwrap();
    }
    let pid_before: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&pool)
        .await
        .unwrap();
    let select = "SELECT * FROM stale_plan";
    sqlx::query(select).fetch_all(&pool).await.unwrap();
    sqlx::raw_sql("ALTER TABLE stale_plan ALTER COLUMN x TYPE TEXT")
        .execute(&pool)
        .await
        .unwrap();

    // sqlx 0.9.1+ retries outside a transaction automatically; inside one, Postgres aborts and reports 0A000.
    let mut tx = pool.begin().await.unwrap();
    let error = sqlx::query(select).fetch_all(&mut *tx).await.unwrap_err();
    assert!(is_stale_plan(&error), "{error:?}");
    assert!(note_stale_plan(&error));
    tx.rollback().await.unwrap();

    // The pool retires the old connection on acquire and opens a fresh one, where the statement is prepared again.
    let pid_after: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_ne!(pid_before, pid_after);
    let rows = sqlx::query(select).fetch_all(&pool).await.unwrap();
    let x: String = rows[0].get("x");
    assert_eq!(x, "1");
    sqlx::raw_sql("DROP TABLE stale_plan")
        .execute(&pool)
        .await
        .unwrap();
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
    let show = |sql: &'static str| {
        let pool = pool.clone();
        async move {
            let row = sqlx::query(sql).fetch_one(&pool).await.unwrap();
            row.get::<String, _>(0)
        }
    };
    assert_eq!(show("SHOW statement_timeout").await, "1234ms");
    assert_eq!(show("SHOW application_name").await, "axa-session-test");
    assert_eq!(show("SHOW default_transaction_read_only").await, "on");
    let refused = sqlx::raw_sql("CREATE TABLE axa_read_only_refused (x INT)")
        .execute(&pool)
        .await
        .unwrap_err();
    let code = refused
        .as_database_error()
        .and_then(axa_postgres_sqlx::sqlx::error::DatabaseError::code);
    assert_eq!(code.as_deref(), Some("25006"), "{refused:?}");
}

const NOTES_BY_ITEM: Background = Background {
    name: "notes_by_item",
    statements: &[
        "DROP INDEX CONCURRENTLY IF EXISTS notes_by_item",
        "CREATE INDEX CONCURRENTLY notes_by_item ON notes (item_id)",
    ],
};

const ITEMS_BY_STATE: Background = Background {
    name: "items_by_state",
    statements: &["CREATE INDEX CONCURRENTLY items_by_state ON items (state)"],
};

const BROKEN: Background = Background {
    name: "broken",
    statements: &["CREATE INDEX CONCURRENTLY broken ON no_such_table (x)"],
};

const FIXED: Background = Background {
    name: "broken",
    statements: &["CREATE INDEX CONCURRENTLY broken ON items (name)"],
};

const BLANK: Background = Background {
    name: "",
    statements: &[],
};

async fn fresh_for_background() -> PgPool {
    let pool = pool().await;
    dangerously_recreate(&pool, &migrator().await)
        .await
        .unwrap();
    sqlx::query("DROP TABLE IF EXISTS axa_background_migrations")
        .execute(&pool)
        .await
        .unwrap();
    pool
}

const SLOW: Background = Background {
    name: "slow",
    statements: &["SELECT pg_sleep(1)"],
};

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_background_migration_outlasts_the_statement_timeout() {
    fresh_for_background().await;
    let url = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    let limited = connect(&PoolConfig {
        statement_timeout_ms: 200,
        ..PoolConfig::new(url)
    })
    .await
    .unwrap();
    assert_eq!(
        run_background(&limited, &[SLOW]).await.unwrap(),
        Some(vec!["slow".to_string()])
    );
    // The pool's own connections keep the limit.
    assert!(
        sqlx::query("SELECT pg_sleep(1)")
            .execute(&limited)
            .await
            .is_err()
    );
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn background_migrations_run_outside_a_transaction_once_each() {
    let pool = fresh_for_background().await;
    let all = [NOTES_BY_ITEM, ITEMS_BY_STATE];
    assert_eq!(
        pending_background(&pool, &all).await.unwrap(),
        ["notes_by_item", "items_by_state"]
    );
    let ran = run_background(&pool, &all).await.unwrap();
    assert_eq!(ran.unwrap(), ["notes_by_item", "items_by_state"]);
    assert!(table_exists(&pool, "notes_by_item").await);
    assert!(table_exists(&pool, "items_by_state").await);
    assert_eq!(
        pending_background(&pool, &all).await.unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(
        run_background(&pool, &all).await.unwrap().unwrap(),
        Vec::<String>::new()
    );
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_process_finding_the_lock_held_runs_nothing() {
    let pool = fresh_for_background().await;
    let mut holder = pool.acquire().await.unwrap();
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(BACKGROUND_LOCK)
        .execute(&mut *holder)
        .await
        .unwrap();
    assert_eq!(run_background(&pool, &[NOTES_BY_ITEM]).await.unwrap(), None);
    assert!(!table_exists(&pool, "notes_by_item").await);
    sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(BACKGROUND_LOCK)
        .execute(&mut *holder)
        .await
        .unwrap();
    drop(holder);
    assert!(
        run_background(&pool, &[NOTES_BY_ITEM])
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_failed_background_migration_is_left_to_run_again_and_frees_the_lock() {
    let pool = fresh_for_background().await;
    assert!(
        run_background(&pool, &[NOTES_BY_ITEM, BROKEN])
            .await
            .is_err()
    );
    assert_eq!(
        pending_background(&pool, &[NOTES_BY_ITEM, BROKEN])
            .await
            .unwrap(),
        ["broken"]
    );
    let ran = run_background(&pool, &[NOTES_BY_ITEM, FIXED])
        .await
        .unwrap();
    assert_eq!(
        ran.unwrap(),
        ["broken"],
        "the lock was freed, and only it ran"
    );
}

#[tokio::test]
async fn a_background_migration_named_twice_or_badly_is_refused() {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://axa:axa@127.0.0.1:1/axa")
        .unwrap();
    let twice = run_background(&pool, &[NOTES_BY_ITEM, NOTES_BY_ITEM]).await;
    assert!(
        matches!(twice, Err(sqlx::Error::Configuration(_))),
        "{twice:?}"
    );
    let blank = run_background(&pool, &[BLANK]).await;
    assert!(
        matches!(blank, Err(sqlx::Error::Configuration(_))),
        "{blank:?}"
    );
}

/// A background migration named `name`, to check the name alone.
fn named(name: &str) -> Background {
    Background {
        name: String::from(name).leak(),
        statements: &[],
    }
}

#[tokio::test]
async fn a_background_name_may_be_200_characters_and_no_more_or_hold_a_control() {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_secs(2))
        .connect_lazy("postgres://axa:axa@127.0.0.1:1/axa")
        .unwrap();
    let refused =
        |result: &Result<_, sqlx::Error>| matches!(result, Err(sqlx::Error::Configuration(_)));
    // A name the check keeps gets as far as connecting, which fails here.
    let at_limit = run_background(&pool, &[named(&"é".repeat(200))]).await;
    assert!(!refused(&at_limit), "{at_limit:?}");
    let past = run_background(&pool, &[named(&"é".repeat(201))]).await;
    assert!(refused(&past), "{past:?}");
    let control = run_background(&pool, &[named("notes\tby item")]).await;
    assert!(refused(&control), "{control:?}");
}

#[test]
fn row_security_holds_only_with_no_bypass_and_no_unprotected_table() {
    use axa_postgres_sqlx::RowSecurity;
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
async fn a_closed_pool_fails_its_ping() {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://axa:axa@127.0.0.1:1/axa")
        .unwrap();
    pool.close().await;
    assert!(ping(&pool).await.is_err());
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL as a superuser, and drops every table in it"]
async fn recreating_drops_views_and_types_and_keeps_what_an_extension_owns() {
    let pool = pool().await;
    let migrator = migrator().await;
    dangerously_recreate(&pool, &migrator).await.unwrap();
    for sql in [
        "CREATE EXTENSION IF NOT EXISTS pg_stat_statements SCHEMA public",
        "CREATE TYPE axa_mood AS ENUM ('ok')",
        "CREATE VIEW axa_view AS SELECT 1 AS one",
        "CREATE VIEW axa_view_on_view AS SELECT one FROM axa_view",
        "CREATE MATERIALIZED VIEW axa_kept_view AS SELECT one FROM axa_view",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    dangerously_recreate(&pool, &migrator).await.unwrap();
    for (sql, expected) in [
        (
            "SELECT count(*) AS n FROM pg_class WHERE relname LIKE 'axa\\_%view'",
            0_i64,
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
        let found: i64 = sqlx::query_scalar(sql).fetch_one(&pool).await.unwrap();
        assert_eq!(found, expected, "{sql}");
    }
    sqlx::query("DROP EXTENSION pg_stat_statements")
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn failed_migrations_and_reverts_release_the_lock_for_other_pools() {
    let first = pool().await;
    let second = pool().await;
    let migrations = migrator().await;
    dangerously_recreate(&first, &migrations).await.unwrap();
    // Both paths take the lock before checking for a dirty migration.
    sqlx::query("UPDATE _sqlx_migrations SET success = FALSE WHERE version = 1")
        .execute(&first)
        .await
        .unwrap();
    let dirty = |result| assert!(matches!(result, Err(sqlx::migrate::MigrateError::Dirty(1))));
    let limit = std::time::Duration::from_secs(10);
    dirty(migrate(&first, &migrations).await);
    dirty(
        tokio::time::timeout(limit, revert(&second, &migrations, 1))
            .await
            .unwrap(),
    );
    sqlx::query("UPDATE _sqlx_migrations SET success = TRUE WHERE version = 1")
        .execute(&first)
        .await
        .unwrap();
    tokio::time::timeout(limit, migrate(&first, &migrations))
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn conn_deref_and_deref_mut_work_for_both_pooled_and_borrowed() {
    use axa_postgres_sqlx::Db;

    let pool = pool().await;
    let mut pooled = Db::Pool(&pool).acquire().await.unwrap();
    let _: &sqlx::PgConnection = &pooled;
    let one: i32 = sqlx::query_scalar("SELECT 1")
        .fetch_one(&mut *pooled)
        .await
        .unwrap();
    assert_eq!(one, 1_i32);

    let mut raw = pool.acquire().await.unwrap();
    let mut borrowed = Db::Conn(&mut raw).acquire().await.unwrap();
    let _: &sqlx::PgConnection = &borrowed;
    let two: i32 = sqlx::query_scalar("SELECT 2")
        .fetch_one(&mut *borrowed)
        .await
        .unwrap();
    assert_eq!(two, 2_i32);

    // `migrate` waits on the shared advisory migration lock before running sqlx's migrator.
    let migrations = migrator().await;
    dangerously_recreate(&pool, &migrations).await.unwrap();
    let mut locker = pool.acquire().await.unwrap();
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(0x6178_615f_6d69_6772_i64)
        .execute(&mut *locker)
        .await
        .unwrap();
    let waiter = {
        let pool = pool.clone();
        tokio::spawn(async move { migrate(&pool, &migrations).await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    assert!(
        !waiter.is_finished(),
        "migrate must wait while the shared advisory migration lock is held"
    );
    sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(0x6178_615f_6d69_6772_i64)
        .execute(&mut *locker)
        .await
        .unwrap();
    waiter.await.unwrap().unwrap();
}

/// Since Postgres 16 a member of a role may lack the right to `SET ROLE` to it, which
/// is what `begin_with_role` needs.
#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL, as a role that may create roles"]
async fn row_security_for_role_refuses_a_member_that_may_not_set_the_role() {
    use axa_postgres_sqlx::row_security_for_role;

    let url = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    let admin = connect(&PoolConfig::new(url.as_str())).await.unwrap();
    for statement in [
        "DROP ROLE IF EXISTS axa_sqlx_unset_login",
        "DROP ROLE IF EXISTS axa_sqlx_unset_target",
        "CREATE ROLE axa_sqlx_unset_login LOGIN PASSWORD 'axa'",
        "CREATE ROLE axa_sqlx_unset_target NOLOGIN",
        "GRANT axa_sqlx_unset_target TO axa_sqlx_unset_login WITH SET FALSE",
    ] {
        sqlx::query(statement).execute(&admin).await.unwrap();
    }

    let (scheme, rest) = url.split_once("://").expect("postgres scheme");
    let server = rest.rsplit_once('@').map_or(rest, |(_, server)| server);
    let mut config = PoolConfig::new(format!("{scheme}://axa_sqlx_unset_login:axa@{server}"));
    config.max_connections = 1;
    let member = connect(&config).await.unwrap();

    let refused = row_security_for_role(&member, "axa_sqlx_unset_target", &[""; 0])
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("cannot SET ROLE"), "{refused}");

    sqlx::query("GRANT axa_sqlx_unset_target TO axa_sqlx_unset_login WITH SET TRUE")
        .execute(&admin)
        .await
        .unwrap();
    let allowed = row_security_for_role(&member, "axa_sqlx_unset_target", &[""; 0])
        .await
        .unwrap();
    assert!(allowed.holds(), "{allowed:?}");
}

/// Read one Postgres v3 tagged message `(tag, payload)` from `stream`.
fn read_pg_message(stream: &mut std::net::TcpStream) -> std::io::Result<(u8, Vec<u8>)> {
    use std::io::Read as _;
    let mut header = [0_u8; 5];
    stream.read_exact(&mut header)?;
    let len = u32::from_be_bytes([header[1], header[2], header[3], header[4]]);
    let body_len = usize::try_from(len.saturating_sub(4)).unwrap_or(0);
    let mut payload = vec![0_u8; body_len];
    stream.read_exact(&mut payload)?;
    Ok((header[0], payload))
}

/// Write one Postgres v3 tagged message `(tag, payload)` to `stream`.
fn write_pg_message(
    stream: &mut std::net::TcpStream,
    tag: u8,
    payload: &[u8],
) -> std::io::Result<()> {
    use std::io::Write as _;
    let len = u32::try_from(payload.len().checked_add(4).unwrap()).unwrap();
    let mut header = [0_u8; 5];
    header[0] = tag;
    header[1..5].copy_from_slice(&len.to_be_bytes());
    stream.write_all(&header)?;
    stream.write_all(payload)?;
    stream.flush()
}

/// Proxy one Postgres client connection to `upstream`, clearing `axa.tx_canary` between
/// statements inside any transaction to reproduce a statement-mode connection pooler.
fn proxy_statement_mode(mut client: std::net::TcpStream, upstream: &str) -> std::io::Result<()> {
    use std::io::{Read as _, Write as _};
    let mut backend = std::net::TcpStream::connect(upstream)?;
    // Startup handshake (declining SSLRequest so plaintext frames stay inspectable).
    loop {
        let mut len_buf = [0_u8; 4];
        client.read_exact(&mut len_buf)?;
        let len = u32::from_be_bytes(len_buf);
        let body_len = usize::try_from(len.saturating_sub(4)).unwrap_or(0);
        let mut body = vec![0_u8; body_len];
        client.read_exact(&mut body)?;
        if len == 8 && body == [0x04, 0xd2, 0x16, 0x2f] {
            client.write_all(b"N")?;
            client.flush()?;
            continue;
        }
        backend.write_all(&len_buf)?;
        backend.write_all(&body)?;
        backend.flush()?;
        break;
    }
    // Authentication phase until ReadyForQuery (`Z`).
    loop {
        let (tag, payload) = read_pg_message(&mut backend)?;
        write_pg_message(&mut client, tag, &payload)?;
        if tag == b'R'
            && let Some(auth_bytes) = payload.get(..4).and_then(|s| <[u8; 4]>::try_from(s).ok())
        {
            let auth = u32::from_be_bytes(auth_bytes);
            if auth != 0 && auth != 12 {
                let (ctag, cpayload) = read_pg_message(&mut client)?;
                write_pg_message(&mut backend, ctag, &cpayload)?;
            }
        }
        if tag == b'Z' {
            break;
        }
    }
    // Query loop: after every statement inside a transaction (`Z` with `T`), clear the
    // transaction-local canary on the backend just as statement-mode pooling drops it.
    let reset_sql = b"SELECT set_config('axa.tx_canary', '', true)\0";
    while let Ok((tag, payload)) = read_pg_message(&mut client) {
        write_pg_message(&mut backend, tag, &payload)?;
        if tag == b'X' {
            break;
        }
        if tag == b'Q' || tag == b'S' {
            let tx_status = loop {
                let (btag, bpayload) = read_pg_message(&mut backend)?;
                write_pg_message(&mut client, btag, &bpayload)?;
                if btag == b'Z' {
                    break bpayload.first().copied().unwrap_or(b'I');
                }
            };
            if tx_status == b'T' {
                write_pg_message(&mut backend, b'Q', reset_sql)?;
                loop {
                    let (btag, _) = read_pg_message(&mut backend)?;
                    if btag == b'Z' {
                        break;
                    }
                }
            }
        }
    }
    Ok(())
}

/// Extract `(upstream_host_port, proxied_url)` for a Postgres connection URL.
fn rewrite_pg_host(url: &str, proxy_port: u16) -> (String, String) {
    let (scheme, rest) = url.split_once("://").expect("postgres scheme");
    let (authority, suffix) = if let Some((a, s)) = rest.split_once('/') {
        (a, format!("/{s}"))
    } else if let Some((a, s)) = rest.split_once('?') {
        (a, format!("?{s}"))
    } else {
        (rest, String::new())
    };
    let (userinfo, hostport) = authority
        .rsplit_once('@')
        .map_or(("", authority), |(u, h)| (u, h));
    let upstream = if hostport.contains(':') {
        hostport.to_string()
    } else {
        format!("{hostport}:5432")
    };
    let prefix = if userinfo.is_empty() {
        format!("{scheme}://")
    } else {
        format!("{scheme}://{userinfo}@")
    };
    let sep = if suffix.contains('?') { '&' } else { '?' };
    (
        upstream,
        format!("{prefix}127.0.0.1:{proxy_port}{suffix}{sep}sslmode=disable"),
    )
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn verify_transaction_locals_passes_directly_and_catches_statement_mode_pooling() {
    use axa_postgres_sqlx::{row_security, verify_transaction_locals};

    let url = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    let direct = connect(&PoolConfig::new(&url)).await.unwrap();
    verify_transaction_locals(&direct).await.unwrap();

    // Stand up a loopback proxy that resets transaction-local GUCs between statements.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy_port = listener.local_addr().unwrap().port();
    let (upstream, proxied_url) = rewrite_pg_host(&url, proxy_port);
    let _proxy = std::thread::spawn(move || {
        while let Ok((stream, _)) = listener.accept() {
            let upstream = upstream.clone();
            std::thread::spawn(move || {
                let _ = proxy_statement_mode(stream, &upstream);
            });
        }
    });

    let mut config = PoolConfig::new(proxied_url);
    config.min_connections = 1;
    config.max_connections = 1;
    let proxied = connect(&config).await.unwrap();

    let err = verify_transaction_locals(&proxied).await.unwrap_err();
    assert!(
        err.to_string().contains("statement mode"),
        "expected statement-mode error, got: {err}"
    );
    let rls_err = row_security(&proxied, &["pg_class"]).await.unwrap_err();
    assert!(
        rls_err.to_string().contains("statement mode"),
        "row_security must catch statement-mode pooling too, got: {rls_err}"
    );
    let role_err = axa_postgres_sqlx::row_security_for_role(&proxied, "pg_monitor", &["pg_class"])
        .await
        .unwrap_err();
    assert!(
        role_err.to_string().contains("statement mode"),
        "row_security_for_role must catch statement-mode pooling too, got: {role_err}"
    );
}
