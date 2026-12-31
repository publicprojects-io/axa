#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "RCA-SCOPE-4: tests may unwrap"
)]
//! Behaviour against a real Postgres. Ignored by default, because these create
//! and drop tables in the database they are given. Run them with:
//!
//! ```sh
//! AXA_TEST_DB_URL=postgres://... cargo test -p axa-postgres-seaorm -- --ignored --test-threads=1
//! ```

mod statement_proxy;

use axa_postgres_seaorm::{
    PoolConfig, connect,
    schema::{ColType, add_column, create_table, drop_table, remove_column},
    sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement},
    sea_orm_migration::SchemaManager,
};

async fn database() -> DatabaseConnection {
    let uri = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    connect(&PoolConfig::new(uri)).await.expect("connect")
}

/// One column's type and nullability, or `None` if it does not exist.
async fn column(db: &DatabaseConnection, table: &str, name: &str) -> Option<(String, String)> {
    let row = db
        .query_one_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT data_type, is_nullable FROM information_schema.columns
             WHERE table_name = $1 AND column_name = $2",
            [table.into(), name.into()],
        ))
        .await
        .unwrap()?;
    Some((
        row.try_get("", "data_type").unwrap(),
        row.try_get("", "is_nullable").unwrap(),
    ))
}

/// The foreign key names on `table`.
async fn foreign_keys(db: &DatabaseConnection, table: &str) -> Vec<String> {
    db.query_all_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT constraint_name FROM information_schema.table_constraints
         WHERE table_name = $1 AND constraint_type = 'FOREIGN KEY'",
        [table.into()],
    ))
    .await
    .unwrap()
    .iter()
    .map(|row| row.try_get("", "constraint_name").unwrap())
    .collect()
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL and changes its schema"]
async fn schema_helpers_against_postgres() {
    let db = database().await;
    let m = SchemaManager::new(&db);
    drop_table(&m, "axa_notes").await.ok();
    drop_table(&m, "axa_items").await.ok();

    // Names are pluralised, and timestamps are added.
    create_table(
        &m,
        "axa_item",
        &[
            ("id", ColType::PkAuto),
            ("pid", ColType::UuidUniq),
            ("name", ColType::String),
            ("data", ColType::JsonBinary),
            ("active", ColType::BooleanWithDefault(true)),
            ("deleted_at", ColType::TimestampWithTimeZoneNull),
        ],
        &[],
    )
    .await
    .unwrap();
    let timestamp = ("timestamp with time zone".to_string(), "NO".to_string());
    assert_eq!(
        column(&db, "axa_items", "created_at").await,
        Some(timestamp.clone())
    );
    assert_eq!(
        column(&db, "axa_items", "updated_at").await,
        Some(timestamp)
    );

    // A row that names neither timestamp gets the time of the insert.
    db.execute_unprepared(
        "INSERT INTO axa_items (pid, name, data) VALUES (gen_random_uuid(), 'stamped', '{}')",
    )
    .await
    .unwrap();
    let stamped = db
        .query_one_raw(Statement::from_string(
            DbBackend::Postgres,
            "SELECT now() - created_at < interval '1 minute'
                AND now() - updated_at < interval '1 minute' AS fresh
             FROM axa_items WHERE name = 'stamped'",
        ))
        .await
        .unwrap()
        .unwrap();
    assert!(stamped.try_get::<bool>("", "fresh").unwrap());
    db.execute_unprepared("DELETE FROM axa_items")
        .await
        .unwrap();
    assert_eq!(
        column(&db, "axa_items", "id").await,
        Some(("bigint".to_string(), "NO".to_string()))
    );
    assert_eq!(column(&db, "axa_items", "data").await.unwrap().0, "jsonb");
    assert_eq!(
        column(&db, "axa_items", "deleted_at").await.unwrap().1,
        "YES"
    );

    // References get a bigint column and a predictable name. A `?` suffix
    // makes the reference optional.
    create_table(
        &m,
        "axa_notes",
        &[("id", ColType::PkAuto)],
        &[("axa_items", ""), ("axa_items?", "parent_id")],
    )
    .await
    .unwrap();
    assert_eq!(
        column(&db, "axa_notes", "axa_item_id").await,
        Some(("bigint".to_string(), "NO".to_string()))
    );
    assert_eq!(
        column(&db, "axa_notes", "parent_id").await,
        Some(("bigint".to_string(), "YES".to_string()))
    );
    let keys = foreign_keys(&db, "axa_notes").await;
    assert!(
        keys.contains(&"fk-axa_notes-axa_item_id-to-axa_items".to_string()),
        "{keys:?}"
    );
    assert!(
        keys.contains(&"fk-axa_notes-parent_id-to-axa_items".to_string()),
        "{keys:?}"
    );

    // Columns can be added and removed.
    add_column(&m, "axa_items", "note", ColType::TextNull)
        .await
        .unwrap();
    assert!(column(&db, "axa_items", "note").await.is_some());
    remove_column(&m, "axa_items", "note").await.unwrap();
    assert!(column(&db, "axa_items", "note").await.is_none());

    drop_table(&m, "axa_notes").await.unwrap();
    drop_table(&m, "axa_items").await.unwrap();
    assert!(column(&db, "axa_items", "id").await.is_none());
}

// The functions every database crate has.

mod shared {
    use axa_postgres_seaorm::{
        dangerously_recreate, is_unique_violation, migrate, pending, ping, revert,
        sea_orm::ConnectionTrait,
        sea_orm_migration::{
            MigrationName, MigrationTrait, MigratorTrait, SchemaManager, async_trait,
            sea_orm::DbErr,
        },
        truncate,
    };

    struct People;
    struct Notes;

    impl MigrationName for People {
        fn name(&self) -> &'static str {
            "m0001_people"
        }
    }
    impl MigrationName for Notes {
        fn name(&self) -> &'static str {
            "m0002_notes"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for People {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .get_connection()
                .execute_unprepared(
                    "CREATE TABLE seaorm_people (id BIGSERIAL PRIMARY KEY, email TEXT UNIQUE)",
                )
                .await
                .map(|_| ())
        }
        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .get_connection()
                .execute_unprepared("DROP TABLE seaorm_people")
                .await
                .map(|_| ())
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Notes {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .get_connection()
                .execute_unprepared("CREATE TABLE seaorm_notes (id BIGSERIAL PRIMARY KEY)")
                .await
                .map(|_| ())
        }
        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .get_connection()
                .execute_unprepared("DROP TABLE seaorm_notes")
                .await
                .map(|_| ())
        }
    }

    struct Migrator;

    impl MigratorTrait for Migrator {
        fn migrations() -> Vec<Box<dyn MigrationTrait>> {
            vec![Box::new(People), Box::new(Notes)]
        }
    }

    async fn fresh() -> axa_postgres_seaorm::Pool {
        let db = super::database().await;
        for table in ["seaorm_notes", "seaorm_people", "seaql_migrations"] {
            db.execute_unprepared(&format!("DROP TABLE IF EXISTS {table}"))
                .await
                .unwrap();
        }
        db
    }

    #[tokio::test]
    #[ignore = "needs AXA_TEST_DB_URL and resets the test schema"]
    async fn pending_is_read_only_with_and_without_history() {
        let writer = fresh().await;
        let reader = super::connect(&super::PoolConfig {
            read_only: true,
            ..super::PoolConfig::new(std::env::var("AXA_TEST_DB_URL").unwrap())
        })
        .await
        .unwrap();
        assert_eq!(
            pending::<Migrator>(&reader).await.unwrap(),
            ["m0001_people", "m0002_notes"]
        );
        assert!(
            !SchemaManager::new(&reader)
                .has_table("seaql_migrations")
                .await
                .unwrap()
        );
        migrate::<Migrator>(&writer).await.unwrap();
        assert_eq!(
            pending::<Migrator>(&reader).await.unwrap(),
            Vec::<String>::new()
        );
    }

    #[tokio::test]
    #[ignore = "needs AXA_TEST_DB_URL"]
    async fn migrations_apply_revert_and_list_what_is_pending() {
        let db = fresh().await;
        ping(&db).await.unwrap();
        assert_eq!(
            pending::<Migrator>(&db).await.unwrap(),
            ["m0001_people", "m0002_notes"]
        );
        migrate::<Migrator>(&db).await.unwrap();
        assert_eq!(
            pending::<Migrator>(&db).await.unwrap(),
            Vec::<String>::new()
        );
        revert::<Migrator>(&db, 1).await.unwrap();
        assert_eq!(pending::<Migrator>(&db).await.unwrap(), ["m0002_notes"]);
    }

    #[tokio::test]
    #[ignore = "needs AXA_TEST_DB_URL"]
    async fn truncate_empties_tables_and_a_duplicate_is_a_unique_violation() {
        let db = fresh().await;
        migrate::<Migrator>(&db).await.unwrap();
        let insert = "INSERT INTO seaorm_people (email) VALUES ('a@example.org')";
        db.execute_unprepared(insert).await.unwrap();
        let error = db.execute_unprepared(insert).await.unwrap_err();
        assert!(is_unique_violation(&error), "{error}");
        assert!(
            truncate(&db, &["seaorm_people; DROP TABLE x"])
                .await
                .is_err()
        );
        truncate(&db, &["seaorm_people"]).await.unwrap();
        db.execute_unprepared(insert).await.unwrap();
    }

    #[tokio::test]
    #[ignore = "needs AXA_TEST_DB_URL"]
    async fn services_booting_together_all_migrate() {
        let db = fresh().await;
        let boots: Vec<_> = (0_i32..6_i32)
            .map(|_| {
                tokio::spawn(async {
                    let db = super::database().await;
                    migrate::<Migrator>(&db).await
                })
            })
            .collect();
        for boot in boots {
            boot.await.unwrap().unwrap();
        }
        assert_eq!(
            pending::<Migrator>(&db).await.unwrap(),
            Vec::<String>::new()
        );
    }

    #[tokio::test]
    #[ignore = "needs AXA_TEST_DB_URL and drops every table in it"]
    async fn dangerously_recreate_rebuilds_from_the_first_migration() {
        let db = fresh().await;
        migrate::<Migrator>(&db).await.unwrap();
        let insert = "INSERT INTO seaorm_people (email) VALUES ('a@example.org')";
        db.execute_unprepared(insert).await.unwrap();
        dangerously_recreate::<Migrator>(&db).await.unwrap();
        db.execute_unprepared(insert).await.unwrap();
        assert_eq!(
            pending::<Migrator>(&db).await.unwrap(),
            Vec::<String>::new()
        );
    }
}

/// The one setting, or an empty string when unset.
async fn tenant_on(db: &impl ConnectionTrait) -> String {
    db.query_one_raw(Statement::from_string(
        DbBackend::Postgres,
        "SELECT coalesce(current_setting('app.tenant', true), '') AS tenant",
    ))
    .await
    .unwrap()
    .unwrap()
    .try_get("", "tenant")
    .unwrap()
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL as a superuser, and changes its schema"]
async fn settings_last_for_their_transaction_and_row_security_is_checked() {
    use axa_postgres_seaorm::{begin_with, row_security, sea_orm::TransactionTrait};
    let uri = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    // One connection, so a leak, or SET ROLE, reaches the next query.
    let mut config = PoolConfig::new(uri);
    config.min_connections = 1;
    config.max_connections = 1;
    let db = connect(&config).await.unwrap();

    let tx = begin_with(&db, &[("app.tenant", "acme")]).await.unwrap();
    assert_eq!(tenant_on(&tx).await, "acme");
    tx.commit().await.unwrap();
    assert_eq!(tenant_on(&db).await, "", "a committed setting leaked");
    let tx = begin_with(&db, &[("app.tenant", "globex")]).await.unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(tenant_on(&db).await, "", "a rolled-back setting leaked");
    let error = begin_with(&db, &[("role", "postgres")]).await.unwrap_err();
    assert!(
        error.to_string().contains("not a custom setting"),
        "{error}"
    );
    // Nothing was begun for the refused name.
    db.begin().await.unwrap().rollback().await.unwrap();

    for statement in [
        "DROP TABLE IF EXISTS sea_rls_plain, sea_rls_forced",
        "CREATE TABLE sea_rls_plain (tenant_id TEXT)",
        "CREATE TABLE sea_rls_forced (tenant_id TEXT)",
        "ALTER TABLE sea_rls_forced ENABLE ROW LEVEL SECURITY",
        "ALTER TABLE sea_rls_forced FORCE ROW LEVEL SECURITY",
        "DROP ROLE IF EXISTS axa_sea_rls_app",
        "CREATE ROLE axa_sea_rls_app NOLOGIN",
    ] {
        db.execute_unprepared(statement).await.unwrap();
    }
    let found = row_security(&db, &["sea_rls_plain", "sea_rls_forced", "sea_rls_missing"])
        .await
        .unwrap();
    assert!(found.bypasses);
    assert_eq!(found.unprotected, ["sea_rls_plain", "sea_rls_missing"]);
    db.execute_unprepared("SET ROLE axa_sea_rls_app")
        .await
        .unwrap();
    let found = row_security(&db, &["sea_rls_forced"]).await.unwrap();
    assert_eq!(found.role, "axa_sea_rls_app");
    assert!(found.holds(), "{found:?}");
    db.execute_unprepared("RESET ROLE").await.unwrap();
    db.execute_unprepared("DROP TABLE sea_rls_plain, sea_rls_forced")
        .await
        .unwrap();
    db.execute_unprepared("DROP ROLE axa_sea_rls_app")
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL as a superuser, and changes its schema"]
async fn begin_with_role_switches_role_and_settings_locally_and_row_security_for_role_checks_it() {
    use axa_postgres_seaorm::{begin_with_role, row_security_for_role};
    let uri = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    let mut config = PoolConfig::new(uri);
    config.min_connections = 1;
    config.max_connections = 1;
    let db = connect(&config).await.unwrap();

    assert!(
        begin_with_role(&db, "BadRole", &[("app.tenant", "acme")])
            .await
            .is_err()
    );
    assert!(
        begin_with_role(&db, "axa_sea_role_app", &[("role", "postgres")])
            .await
            .is_err()
    );
    assert!(
        row_security_for_role(&db, "BadRole", &["sea_role_items"])
            .await
            .is_err()
    );

    for statement in [
        "DROP TABLE IF EXISTS sea_role_items",
        "CREATE TABLE sea_role_items (tenant_id TEXT NOT NULL)",
        "ALTER TABLE sea_role_items ENABLE ROW LEVEL SECURITY",
        "ALTER TABLE sea_role_items FORCE ROW LEVEL SECURITY",
        "DROP ROLE IF EXISTS axa_sea_role_app",
        "CREATE ROLE axa_sea_role_app NOLOGIN",
    ] {
        db.execute_unprepared(statement).await.unwrap();
    }

    let check = row_security_for_role(&db, "axa_sea_role_app", &["sea_role_items"])
        .await
        .unwrap();
    assert_eq!(check.role, "axa_sea_role_app");
    assert!(check.holds(), "{check:?}");
    assert!(
        row_security_for_role(&db, "no_such_sea_role", &["sea_role_items"])
            .await
            .is_err()
    );

    let tx = begin_with_role(&db, "axa_sea_role_app", &[("app.tenant", "acme")])
        .await
        .unwrap();
    assert_eq!(tenant_on(&tx).await, "acme");
    let in_tx = tx
        .query_one_raw(Statement::from_string(
            DbBackend::Postgres,
            "SELECT current_user::text AS role",
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get::<String>("", "role")
        .unwrap();
    assert_eq!(in_tx, "axa_sea_role_app");
    tx.commit().await.unwrap();
    assert_eq!(tenant_on(&db).await, "");

    db.execute_unprepared("DROP TABLE sea_role_items")
        .await
        .unwrap();
    db.execute_unprepared("DROP ROLE axa_sea_role_app")
        .await
        .unwrap();
}

#[test]
fn only_custom_settings_can_be_set() {
    use axa_postgres_seaorm::is_custom_setting;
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

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn every_connection_starts_with_the_session_settings() {
    let uri = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    let mut config = PoolConfig::new(uri);
    config.statement_timeout_ms = 1234;
    config.application_name = "axa-session-test".to_string();
    config.read_only = true;
    let db = connect(&config).await.unwrap();
    let show = async |sql: &str, name: &str| -> String {
        db.query_one_raw(Statement::from_string(DbBackend::Postgres, sql))
            .await
            .unwrap()
            .unwrap()
            .try_get("", name)
            .unwrap()
    };
    assert_eq!(
        show("SHOW statement_timeout", "statement_timeout").await,
        "1234ms"
    );
    assert_eq!(
        show("SHOW application_name", "application_name").await,
        "axa-session-test"
    );
    assert_eq!(
        show(
            "SHOW default_transaction_read_only",
            "default_transaction_read_only"
        )
        .await,
        "on"
    );
    let refused = db
        .execute_unprepared("CREATE TABLE axa_read_only_refused (x INT)")
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("read-only"), "{refused}");
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_stale_plan_retires_the_connection_and_the_next_attempt_works() {
    use axa_postgres_seaorm::{is_stale_plan, note_stale_plan, sea_orm::TransactionTrait};
    let uri = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    // One connection, so the statement cached on it is the one that goes stale.
    let mut config = PoolConfig::new(uri);
    config.min_connections = 0;
    config.max_connections = 1;
    let db = connect(&config).await.unwrap();
    for statement in [
        "DROP TABLE IF EXISTS seaorm_stale_plan",
        "CREATE TABLE seaorm_stale_plan (x INT)",
        "INSERT INTO seaorm_stale_plan VALUES (1)",
    ] {
        db.execute_unprepared(statement).await.unwrap();
    }
    let pid_before: i32 = db
        .query_one_raw(Statement::from_string(
            DbBackend::Postgres,
            "SELECT pg_backend_pid() AS pid",
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "pid")
        .unwrap();
    // A bound value, so the statement is prepared and cached on the connection.
    let select = || {
        Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT * FROM seaorm_stale_plan WHERE $1",
            [true.into()],
        )
    };
    db.query_all_raw(select()).await.unwrap();
    db.execute_unprepared("ALTER TABLE seaorm_stale_plan ALTER COLUMN x TYPE TEXT")
        .await
        .unwrap();

    // sqlx 0.9.1+ retries outside a transaction automatically; inside one, Postgres aborts and reports 0A000.
    let tx = db.begin().await.unwrap();
    let error = tx.query_all_raw(select()).await.unwrap_err();
    assert!(is_stale_plan(&error), "{error:?}");
    assert!(note_stale_plan(&error));
    tx.rollback().await.unwrap();

    // The pool retires the old connection on acquire and opens a fresh one, where the statement is prepared again.
    let pid_after: i32 = db
        .query_one_raw(Statement::from_string(
            DbBackend::Postgres,
            "SELECT pg_backend_pid() AS pid",
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "pid")
        .unwrap();
    assert_ne!(pid_before, pid_after);
    let rows = db.query_all_raw(select()).await.unwrap();
    let x: String = rows[0].try_get("", "x").unwrap();
    assert_eq!(x, "1");
    db.execute_unprepared("DROP TABLE seaorm_stale_plan")
        .await
        .unwrap();
}

mod one_table {
    use axa_postgres_seaorm::{
        sea_orm,
        sea_orm::{ConnectionTrait, Set, entity::prelude::*},
        truncate_table,
    };

    use super::database;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "seaorm_tags")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub name: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}

    #[tokio::test]
    #[ignore = "needs AXA_TEST_DB_URL"]
    async fn truncate_table_empties_its_entitys_table_and_leaves_the_rest() {
        let db = database().await;
        for statement in [
            "DROP TABLE IF EXISTS seaorm_tags",
            "DROP TABLE IF EXISTS seaorm_other",
            "CREATE TABLE seaorm_tags (id BIGSERIAL PRIMARY KEY, name TEXT NOT NULL)",
            "CREATE TABLE seaorm_other (id INT PRIMARY KEY)",
            "INSERT INTO seaorm_other (id) VALUES (1)",
        ] {
            db.execute_unprepared(statement).await.unwrap();
        }
        ActiveModel {
            name: Set("urgent".to_string()),
            ..Default::default()
        }
        .insert(&db)
        .await
        .unwrap();
        assert_eq!(Entity::find().all(&db).await.unwrap().len(), 1);
        truncate_table(&db, Entity).await.unwrap();
        assert_eq!(Entity::find().all(&db).await.unwrap(), Vec::<Model>::new());
        let other = db
            .query_one_raw(sea_orm::Statement::from_string(
                db.get_database_backend(),
                "SELECT COUNT(*) AS n FROM seaorm_other",
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get::<i64>("", "n")
            .unwrap();
        assert_eq!(other, 1, "another table keeps its rows");
        db.execute_unprepared("DROP TABLE seaorm_tags, seaorm_other")
            .await
            .unwrap();
    }

    #[tokio::test]
    #[ignore = "needs AXA_TEST_DB_URL"]
    async fn a_closed_pool_fails_its_ping() {
        let db = database().await;
        axa_postgres_seaorm::ping(&db).await.unwrap();
        db.close_by_ref().await.unwrap();
        assert!(axa_postgres_seaorm::ping(&db).await.is_err());
    }
}

#[test]
fn row_security_holds_only_with_no_bypass_and_no_unprotected_table() {
    use axa_postgres_seaorm::RowSecurity;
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
async fn only_the_stale_plan_code_with_its_message_is_a_stale_plan() {
    use axa_postgres_seaorm::is_stale_plan;
    let db = database().await;
    for (code, message) in [
        ("P0001", "cached plan must not change result type"),
        ("0A000", "some other feature is not supported"),
    ] {
        let error = db
            .execute_unprepared(&format!(
                "DO $$ BEGIN RAISE EXCEPTION '{message}' USING ERRCODE = '{code}'; END $$"
            ))
            .await
            .unwrap_err();
        assert!(!is_stale_plan(&error), "{error:?}");
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn fragment_uri_empty_truncate_and_closed_pool_migration_lock_fail_cleanly() {
    use axa_postgres_seaorm::{
        migrate,
        sea_orm_migration::{MigrationTrait, MigratorTrait},
        truncate,
    };

    struct EmptyMigrator;

    impl MigratorTrait for EmptyMigrator {
        fn migrations() -> Vec<Box<dyn MigrationTrait>> {
            Vec::new()
        }
    }

    let cfg = PoolConfig {
        application_name: "axa_test".to_string(),
        ..PoolConfig::new("postgres://localhost/db#frag")
    };
    let uri = cfg.connection_uri().unwrap();
    assert!(uri.ends_with("#frag"), "{uri}");
    assert!(uri.contains("application_name=axa_test"), "{uri}");

    let db = database().await;
    axa_postgres_seaorm::verify_transaction_locals(&db)
        .await
        .unwrap();
    truncate(&db, &[""; 0]).await.unwrap();
    db.close_by_ref().await.unwrap();
    assert!(migrate::<EmptyMigrator>(&db).await.is_err());
}

/// The pooler check runs inside both boot checks, not only when called by name.
#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn row_security_checks_catch_statement_mode_pooling() {
    use axa_postgres_seaorm::{row_security, row_security_for_role, verify_transaction_locals};

    let url = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    let mut config = PoolConfig::new(statement_proxy::statement_mode_url(&url));
    config.min_connections = 1;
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
/// is what `begin_with_role` needs.
#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL, as a role that may create roles"]
async fn row_security_for_role_refuses_a_member_that_may_not_set_the_role() {
    use axa_postgres_seaorm::row_security_for_role;

    let url = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    let admin = connect(&PoolConfig::new(url.as_str())).await.unwrap();
    for statement in [
        "DROP ROLE IF EXISTS axa_sea_unset_login",
        "DROP ROLE IF EXISTS axa_sea_unset_target",
        "CREATE ROLE axa_sea_unset_login LOGIN PASSWORD 'axa'",
        "CREATE ROLE axa_sea_unset_target NOLOGIN",
        "GRANT axa_sea_unset_target TO axa_sea_unset_login WITH SET FALSE",
    ] {
        admin.execute_unprepared(statement).await.unwrap();
    }

    let (scheme, rest) = url.split_once("://").expect("postgres scheme");
    let server = rest.rsplit_once('@').map_or(rest, |(_, server)| server);
    let mut config = PoolConfig::new(format!("{scheme}://axa_sea_unset_login:axa@{server}"));
    config.max_connections = 1;
    let member = connect(&config).await.unwrap();

    let refused = row_security_for_role(&member, "axa_sea_unset_target", &[""; 0])
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("cannot SET ROLE"), "{refused}");

    admin
        .execute_unprepared("GRANT axa_sea_unset_target TO axa_sea_unset_login WITH SET TRUE")
        .await
        .unwrap();
    let allowed = row_security_for_role(&member, "axa_sea_unset_target", &[""; 0])
        .await
        .unwrap();
    assert!(allowed.holds(), "{allowed:?}");
}
