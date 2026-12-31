#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "RCA-SCOPE-4: tests may unwrap"
)]
//! Against a real Postgres. The tests share one database, so run them with
//! `--test-threads=1`, on a database this suite may wipe.
//!
//! ```sh
//! AXA_TEST_DB_URL=postgres://... cargo test -p axa-postgres-toasty -- --ignored --test-threads=1
//! ```

#![allow(
    clippy::used_underscore_items,
    reason = "the toasty::Model derive generates underscore items"
)]

mod statement_proxy;

use axa_postgres_toasty::{
    PoolConfig, connect, dangerously_recreate, is_unique_violation, migrate, pending, ping,
    truncate,
};
use toasty::migration::{MigrationFile, MigrationSet};

#[derive(Debug, toasty::Model)]
#[table = "toasty_people"]
struct Person {
    #[key]
    #[auto]
    id: u64,
    #[unique]
    email: String,
}

static MIGRATIONS: MigrationSet = MigrationSet::new(&[
    MigrationFile::new(
        1,
        "0001_people",
        "CREATE TABLE toasty_people (id BIGSERIAL PRIMARY KEY, email TEXT NOT NULL UNIQUE)",
    ),
    MigrationFile::new(
        2,
        "0002_notes",
        "CREATE TABLE toasty_notes (id BIGSERIAL PRIMARY KEY)",
    ),
]);

fn uri() -> String {
    std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL")
}

async fn fresh() -> axa_postgres_toasty::Pool {
    let db = connect(&PoolConfig::new(uri()), toasty::models!(Person))
        .await
        .expect("connect");
    let mut handle = db.clone();
    for table in ["toasty_notes", "toasty_people", "__toasty_migrations"] {
        toasty::sql::statement(format!("DROP TABLE IF EXISTS {table}"))
            .exec(&mut handle)
            .await
            .unwrap();
    }
    db
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn connect_checks_the_database_answers() {
    let db = fresh().await;
    ping(&db).await.unwrap();
    let unreachable = PoolConfig {
        connect_timeout_ms: 500,
        ..PoolConfig::new("postgresql://axa:axa@127.0.0.1:1/none")
    };
    assert!(
        connect(&unreachable, toasty::models!(Person))
            .await
            .is_err()
    );
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn migrations_apply_once_and_pending_names_the_rest() {
    let db = fresh().await;
    assert_eq!(
        pending(&db, &MIGRATIONS).await.unwrap(),
        ["0001_people", "0002_notes"]
    );
    assert_eq!(migrate(&db, &MIGRATIONS).await.unwrap(), 2);
    assert_eq!(
        pending(&db, &MIGRATIONS).await.unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(migrate(&db, &MIGRATIONS).await.unwrap(), 0, "applied once");
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn truncate_empties_tables_and_refuses_unsafe_names() {
    let mut db = fresh().await;
    migrate(&db, &MIGRATIONS).await.unwrap();
    toasty::create!(Person {
        email: "a@example.org"
    })
    .exec(&mut db)
    .await
    .unwrap();
    assert!(
        truncate(&db, &["toasty_people; DROP TABLE x"])
            .await
            .is_err()
    );
    truncate(&db, &["toasty_people"]).await.unwrap();
    assert!(Person::all().exec(&mut db).await.unwrap().is_empty());
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_duplicate_is_a_unique_violation() {
    let mut db = fresh().await;
    migrate(&db, &MIGRATIONS).await.unwrap();
    toasty::create!(Person {
        email: "a@example.org"
    })
    .exec(&mut db)
    .await
    .unwrap();
    let error = toasty::create!(Person {
        email: "a@example.org"
    })
    .exec(&mut db)
    .await
    .unwrap_err();
    assert!(is_unique_violation(&error), "{error}");
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL and drops every table in it"]
async fn dangerously_recreate_rebuilds_from_the_first_migration() {
    let mut db = fresh().await;
    migrate(&db, &MIGRATIONS).await.unwrap();
    toasty::create!(Person {
        email: "a@example.org"
    })
    .exec(&mut db)
    .await
    .unwrap();
    dangerously_recreate(&db, &MIGRATIONS).await.unwrap();
    assert!(Person::all().exec(&mut db).await.unwrap().is_empty());
    assert_eq!(
        pending(&db, &MIGRATIONS).await.unwrap(),
        Vec::<String>::new()
    );
}

/// The one setting, or an empty string when unset.
async fn tenant_on(executor: &mut dyn toasty::Executor) -> String {
    let rows =
        toasty::sql::query("SELECT coalesce(current_setting('app.tenant', true), '') AS tenant")
            .exec(executor)
            .await
            .unwrap();
    match rows.first() {
        Some(toasty::stmt::Value::Record(record)) => match record.fields.first() {
            Some(toasty::stmt::Value::String(tenant)) => tenant.clone(),
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL as a superuser, and changes its schema"]
async fn settings_last_for_their_transaction_and_row_security_is_checked() {
    use axa_postgres_toasty::{begin_with, row_security};
    let uri = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    // One connection, so a leak, or SET ROLE, reaches the next query.
    let mut config = PoolConfig::new(uri);
    config.max_connections = 1;
    let mut db = connect(&config, toasty::models!(Person)).await.unwrap();

    let mut tx = begin_with(&mut db, &[("app.tenant", "acme")])
        .await
        .unwrap();
    assert_eq!(tenant_on(&mut tx).await, "acme");
    tx.commit().await.unwrap();
    assert_eq!(tenant_on(&mut db).await, "", "a committed setting leaked");
    let tx = begin_with(&mut db, &[("app.tenant", "globex")])
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(tenant_on(&mut db).await, "", "a rolled-back setting leaked");
    let error = begin_with(&mut db, &[("role", "postgres")])
        .await
        .err()
        .unwrap();
    assert!(
        error.to_string().contains("not a custom setting"),
        "{error}"
    );

    for statement in [
        "DROP TABLE IF EXISTS toasty_rls_plain, toasty_rls_forced",
        "CREATE TABLE toasty_rls_plain (tenant_id TEXT)",
        "CREATE TABLE toasty_rls_forced (tenant_id TEXT)",
        "ALTER TABLE toasty_rls_forced ENABLE ROW LEVEL SECURITY",
        "ALTER TABLE toasty_rls_forced FORCE ROW LEVEL SECURITY",
        "DROP ROLE IF EXISTS axa_toasty_rls_app",
        "CREATE ROLE axa_toasty_rls_app NOLOGIN",
    ] {
        toasty::sql::statement(statement)
            .exec(&mut db)
            .await
            .unwrap();
    }
    let found = row_security(
        &db,
        &[
            "toasty_rls_plain",
            "toasty_rls_forced",
            "toasty_rls_missing",
        ],
    )
    .await
    .unwrap();
    assert!(found.bypasses);
    assert_eq!(
        found.unprotected,
        ["toasty_rls_plain", "toasty_rls_missing"]
    );
    toasty::sql::statement("SET ROLE axa_toasty_rls_app")
        .exec(&mut db)
        .await
        .unwrap();
    let found = row_security(&db, &["toasty_rls_forced"]).await.unwrap();
    assert_eq!(found.role, "axa_toasty_rls_app");
    assert!(found.holds(), "{found:?}");
    for statement in [
        "RESET ROLE",
        "DROP TABLE toasty_rls_plain, toasty_rls_forced",
        "DROP ROLE axa_toasty_rls_app",
    ] {
        toasty::sql::statement(statement)
            .exec(&mut db)
            .await
            .unwrap();
    }
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL as a superuser, and changes its schema"]
async fn begin_with_role_switches_role_and_settings_locally_and_row_security_for_role_checks_it() {
    use axa_postgres_toasty::{begin_with_role, row_security_for_role};
    let uri = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    let mut config = PoolConfig::new(uri);
    config.max_connections = 1;
    let mut db = connect(&config, toasty::models!(Person)).await.unwrap();

    assert!(
        begin_with_role(&mut db, "BadRole", &[("app.tenant", "acme")])
            .await
            .is_err()
    );
    assert!(
        begin_with_role(&mut db, "axa_toasty_role_app", &[("role", "postgres")])
            .await
            .is_err()
    );
    assert!(
        row_security_for_role(&db, "BadRole", &["toasty_role_items"])
            .await
            .is_err()
    );

    for statement in [
        "DROP TABLE IF EXISTS toasty_role_items",
        "CREATE TABLE toasty_role_items (tenant_id TEXT NOT NULL)",
        "ALTER TABLE toasty_role_items ENABLE ROW LEVEL SECURITY",
        "ALTER TABLE toasty_role_items FORCE ROW LEVEL SECURITY",
        "DROP ROLE IF EXISTS axa_toasty_role_app",
        "CREATE ROLE axa_toasty_role_app NOLOGIN",
    ] {
        toasty::sql::statement(statement)
            .exec(&mut db)
            .await
            .unwrap();
    }

    let check = row_security_for_role(&db, "axa_toasty_role_app", &["toasty_role_items"])
        .await
        .unwrap();
    assert_eq!(check.role, "axa_toasty_role_app");
    assert!(check.holds(), "{check:?}");
    assert!(
        row_security_for_role(&db, "no_such_toasty_role", &["toasty_role_items"])
            .await
            .is_err()
    );

    let mut tx = begin_with_role(&mut db, "axa_toasty_role_app", &[("app.tenant", "acme")])
        .await
        .unwrap();
    assert_eq!(tenant_on(&mut tx).await, "acme");
    let rows = toasty::sql::query("SELECT current_user::text")
        .column_types([toasty::stmt::Type::String])
        .exec(&mut tx)
        .await
        .unwrap();
    let in_tx = match rows.first() {
        Some(toasty::stmt::Value::Record(r)) => match r.fields.first() {
            Some(toasty::stmt::Value::String(s)) => s.clone(),
            other => panic!("unexpected field: {other:?}"),
        },
        other => panic!("unexpected row: {other:?}"),
    };
    assert_eq!(in_tx, "axa_toasty_role_app");
    tx.commit().await.unwrap();
    assert_eq!(tenant_on(&mut db).await, "");

    for statement in [
        "DROP TABLE toasty_role_items",
        "DROP ROLE axa_toasty_role_app",
    ] {
        toasty::sql::statement(statement)
            .exec(&mut db)
            .await
            .unwrap();
    }
}

#[test]
fn only_custom_settings_can_be_set() {
    use axa_postgres_toasty::is_custom_setting;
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
    let mut db = connect(&config, toasty::models!(Person)).await.unwrap();
    let mut show = async |name: &str| -> String {
        let rows = toasty::sql::query("SELECT current_setting($1)")
            .bind(name)
            .exec(&mut db)
            .await
            .unwrap();
        match rows.first() {
            Some(toasty::stmt::Value::Record(record)) => match record.fields.first() {
                Some(toasty::stmt::Value::String(value)) => value.clone(),
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(show("statement_timeout").await, "1234ms");
    assert_eq!(show("application_name").await, "axa-session-test");
    assert_eq!(show("default_transaction_read_only").await, "on");
    let refused = toasty::sql::statement("CREATE TABLE axa_read_only_refused (x INT)")
        .exec(&mut db)
        .await
        .err()
        .unwrap();
    // Toasty reads a read-only refusal into an error of its own, not a SQLSTATE.
    assert!(refused.to_string().contains("read-only"), "{refused}");
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn a_stale_plan_retires_the_connection_and_the_next_attempt_works() {
    use axa_postgres_toasty::is_stale_plan;
    // One connection, so the statement cached on it is the one that goes stale.
    let mut config = PoolConfig::new(uri());
    config.max_connections = 1;
    let mut db = connect(&config, toasty::models!(Person)).await.unwrap();
    for statement in [
        "DROP TABLE IF EXISTS toasty_stale_plan",
        "CREATE TABLE toasty_stale_plan (x VARCHAR(10))",
        "INSERT INTO toasty_stale_plan VALUES ('1')",
    ] {
        toasty::sql::statement(statement)
            .exec(&mut db)
            .await
            .unwrap();
    }
    // Toasty caches the prepared statement on the connection.
    let select = "SELECT x FROM toasty_stale_plan";
    toasty::sql::query(select).exec(&mut db).await.unwrap();
    toasty::sql::statement("ALTER TABLE toasty_stale_plan ALTER COLUMN x TYPE TEXT")
        .exec(&mut db)
        .await
        .unwrap();

    let error = toasty::sql::query(select).exec(&mut db).await.unwrap_err();
    assert!(is_stale_plan(&error), "{error:?}");

    // The pool retired the connection, so the statement is prepared again.
    let rows = toasty::sql::query(select).exec(&mut db).await.unwrap();
    assert_eq!(rows.len(), 1);
    toasty::sql::statement("DROP TABLE toasty_stale_plan")
        .exec(&mut db)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn the_pool_hands_its_drivers_schema_and_url_on() {
    let mut db = fresh().await;
    assert_eq!(db.driver().url(), uri(), "the URL it was given");
    db.push_schema().await.unwrap();
    toasty::create!(Person {
        email: "a@example.org"
    })
    .exec(&mut db)
    .await
    .unwrap();
    assert_eq!(Person::all().exec(&mut db).await.unwrap().len(), 1);
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn services_booting_together_all_migrate() {
    let db = fresh().await;
    let boots: Vec<_> = (0_i32..6_i32)
        .map(|_| {
            tokio::spawn(async {
                let db = connect(&PoolConfig::new(uri()), toasty::models!(Person))
                    .await
                    .unwrap();
                migrate(&db, &MIGRATIONS).await
            })
        })
        .collect();
    let mut applied = 0;
    for boot in boots {
        applied += boot.await.unwrap().unwrap();
    }
    assert_eq!(applied, 2, "each migration ran once");
    assert_eq!(
        pending(&db, &MIGRATIONS).await.unwrap(),
        Vec::<String>::new()
    );
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL as a superuser, and drops every table in it"]
async fn recreating_drops_views_and_types_and_keeps_what_an_extension_owns() {
    let mut db = fresh().await;
    dangerously_recreate(&db, &MIGRATIONS).await.unwrap();
    for sql in [
        "CREATE EXTENSION IF NOT EXISTS pg_stat_statements SCHEMA public",
        "CREATE TYPE axa_mood AS ENUM ('ok')",
        "CREATE VIEW axa_view AS SELECT 1 AS one",
        "CREATE VIEW axa_view_on_view AS SELECT one FROM axa_view",
        "CREATE MATERIALIZED VIEW axa_kept_view AS SELECT one FROM axa_view",
    ] {
        toasty::sql::statement(sql).exec(&mut db).await.unwrap();
    }
    dangerously_recreate(&db, &MIGRATIONS).await.unwrap();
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
        let rows = toasty::sql::query(sql).exec(&mut db).await.unwrap();
        match rows.first() {
            Some(toasty::stmt::Value::Record(record)) => assert_eq!(
                record.fields.first(),
                Some(&toasty::stmt::Value::I64(expected)),
                "{sql}"
            ),
            other => panic!("{other:?}"),
        }
    }
    toasty::sql::statement("DROP EXTENSION pg_stat_statements")
        .exec(&mut db)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn truncate_empty_advisory_lock_wait_and_driver_delegates() {
    let db = fresh().await;
    assert_eq!(db.driver().max_connections(), None);
    truncate(&db, &[""; 0]).await.unwrap();
    dangerously_recreate(&db, &MIGRATIONS).await.unwrap();

    // Hold the advisory lock on a dedicated single-connection pool so `migrate` exercises its retry sleep.
    let mut cfg = PoolConfig::new(uri());
    cfg.max_connections = 1;
    let mut locker = connect(&cfg, toasty::models!(Person)).await.unwrap();
    toasty::sql::statement("SELECT pg_advisory_lock(7023471525096122226)")
        .exec(&mut locker)
        .await
        .unwrap();
    let releaser = tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        let _ = toasty::sql::statement("SELECT pg_advisory_unlock(7023471525096122226)")
            .exec(&mut locker)
            .await;
    });
    assert_eq!(migrate(&db, &MIGRATIONS).await.unwrap(), 0);
    releaser.await.unwrap();
    db.driver().reset_db().await.unwrap();

    // `ping` fails when the single-connection pool is saturated rather than returning `Ok(())`.
    let mut single = connect(
        &PoolConfig {
            max_connections: 1,
            connect_timeout_ms: 200,
            ..PoolConfig::new(uri())
        },
        toasty::models!(Person),
    )
    .await
    .unwrap();
    let single_clone = single.clone();
    let held = single.transaction().await.unwrap();
    assert!(ping(&single_clone).await.is_err());
    drop(held);
    axa_postgres_toasty::verify_transaction_locals(&single)
        .await
        .unwrap();

    // `is_stale_plan` requires SQLSTATE `0A000` and either `RevalidateCachedQuery` or the message.
    let stale_msg_0a000 = toasty::sql::statement(
        "DO 'BEGIN RAISE EXCEPTION ''cached plan must not change result type'' USING ERRCODE = ''0A000''; END'",
    )
    .exec(&mut single)
    .await
    .unwrap_err();
    assert!(
        axa_postgres_toasty::is_stale_plan(&stale_msg_0a000),
        "{stale_msg_0a000:?}"
    );

    let other_0a000 = toasty::sql::statement(
        "DO 'BEGIN RAISE EXCEPTION ''unrelated feature'' USING ERRCODE = ''0A000''; END'",
    )
    .exec(&mut single)
    .await
    .unwrap_err();
    assert!(
        !axa_postgres_toasty::is_stale_plan(&other_0a000),
        "{other_0a000:?}"
    );

    let wrong_code = toasty::sql::statement(
        "DO 'BEGIN RAISE EXCEPTION ''cached plan must not change result type'' USING ERRCODE = ''P0001''; END'",
    )
    .exec(&mut single)
    .await
    .unwrap_err();
    assert!(
        !axa_postgres_toasty::is_stale_plan(&wrong_code),
        "{wrong_code:?}"
    );
}

/// The pooler check runs inside both boot checks, not only when called by name.
#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn row_security_checks_catch_statement_mode_pooling() {
    use axa_postgres_toasty::{row_security, row_security_for_role, verify_transaction_locals};

    let url = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    let mut config = PoolConfig::new(statement_proxy::statement_mode_url(&url));
    config.max_connections = 1;
    let proxied = connect(&config, toasty::models!(Person)).await.unwrap();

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
    use axa_postgres_toasty::row_security_for_role;

    let url = std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL");
    let mut admin = connect(&PoolConfig::new(url.as_str()), toasty::models!(Person))
        .await
        .unwrap();
    for statement in [
        "DROP ROLE IF EXISTS axa_toasty_unset_login",
        "DROP ROLE IF EXISTS axa_toasty_unset_target",
        "CREATE ROLE axa_toasty_unset_login LOGIN PASSWORD 'axa'",
        "CREATE ROLE axa_toasty_unset_target NOLOGIN",
        "GRANT axa_toasty_unset_target TO axa_toasty_unset_login WITH SET FALSE",
    ] {
        toasty::sql::statement(statement)
            .exec(&mut admin)
            .await
            .unwrap();
    }

    let (scheme, rest) = url.split_once("://").expect("postgres scheme");
    let server = rest.rsplit_once('@').map_or(rest, |(_, server)| server);
    let mut config = PoolConfig::new(format!("{scheme}://axa_toasty_unset_login:axa@{server}"));
    config.max_connections = 1;
    let member = connect(&config, toasty::models!(Person)).await.unwrap();

    let refused = row_security_for_role(&member, "axa_toasty_unset_target", &[""; 0])
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("cannot SET ROLE"), "{refused}");

    toasty::sql::statement("GRANT axa_toasty_unset_target TO axa_toasty_unset_login WITH SET TRUE")
        .exec(&mut admin)
        .await
        .unwrap();
    let allowed = row_security_for_role(&member, "axa_toasty_unset_target", &[""; 0])
        .await
        .unwrap();
    assert!(allowed.holds(), "{allowed:?}");
}
