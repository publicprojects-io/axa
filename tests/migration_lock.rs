//! A migration waiting for a session lock must let the holder finish a
//! concurrent index. Run serially on the disposable Postgres test database.
#![allow(clippy::expect_used, reason = "RCA-SCOPE-4: test diagnostics")]

use std::time::Duration;

use axa::postgres_sqlx::sqlx::{self, Connection, PgConnection, migrate::Migrate};

fn url() -> String {
    std::env::var("AXA_TEST_DB_URL").expect("AXA_TEST_DB_URL")
}

async fn hold_migration_locks() -> PgConnection {
    let mut holder = PgConnection::connect(&url()).await.expect("holder");
    // Hold both the Axa advisory key and sqlx's database-specific key,
    // just as a migration in the first replica would.
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(0x6178_615f_6d69_6772_i64)
        .execute(&mut holder)
        .await
        .expect("Axa lock");
    holder.lock().await.expect("sqlx lock");
    holder
}

async fn build_while_waiting(waiter: impl Future<Output = ()> + Send + 'static) {
    let mut holder = hold_migration_locks().await;
    for statement in [
        "DROP TABLE IF EXISTS axa_index_wait_test",
        "CREATE TABLE axa_index_wait_test (id bigint)",
    ] {
        sqlx::raw_sql(statement)
            .execute(&mut holder)
            .await
            .expect("fixture");
    }
    let task = tokio::spawn(waiter);
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT FROM pg_stat_activity
                 WHERE datname = current_database() AND pid <> pg_backend_pid()
                   AND state = 'idle' AND backend_xmin IS NULL
                   AND query ILIKE '%pg_try_advisory_lock(%')",
            )
            .fetch_one(&mut holder)
            .await
            .expect("waiting replica");
            if waiting {
                break;
            }
            assert!(!task.is_finished(), "second replica bypassed the lock");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("second replica waits without holding a snapshot");
    sqlx::query("SET statement_timeout = '5s'")
        .execute(&mut holder)
        .await
        .expect("deadline");
    sqlx::query("CREATE INDEX CONCURRENTLY axa_index_wait_idx ON axa_index_wait_test (id)")
        .execute(&mut holder)
        .await
        .expect("concurrent index must finish while the lock is held");
    assert!(!task.is_finished(), "migration must still be waiting");
    sqlx::query("DROP TABLE axa_index_wait_test")
        .execute(&mut holder)
        .await
        .expect("cleanup");
    holder.close().await.expect("unlock");
    tokio::time::timeout(Duration::from_secs(20), task)
        .await
        .expect("migration resumes")
        .expect("migration runs");
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn sqlx_locking_opt_out_skips_both_locks() {
    use axa::postgres_sqlx::{migrate, sqlx::migrate::Migrator};
    let pool = sqlx::PgPool::connect(&url()).await.expect("pool");
    let mut holder = hold_migration_locks().await;
    let mut migrations = Migrator::DEFAULT;
    migrations.dangerous_set_table_name("axa_no_lock_history");
    migrations.set_locking(false);
    tokio::time::timeout(Duration::from_secs(10), migrate(&pool, &migrations))
        .await
        .expect("no lock wait")
        .expect("migrate");
    sqlx::query("DROP TABLE axa_no_lock_history")
        .execute(&mut holder)
        .await
        .expect("cleanup");
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn sqlx_waiter_allows_a_concurrent_index() {
    use axa::postgres_sqlx::{migrate, sqlx::migrate::Migrator};
    let pool = sqlx::PgPool::connect(&url()).await.expect("pool");
    let mut migrations = Migrator::DEFAULT;
    migrations.dangerous_set_table_name("axa_index_wait_history");
    build_while_waiting(async move {
        migrate(&pool, &migrations).await.expect("migrate");
    })
    .await;
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn diesel_waiter_allows_a_concurrent_index() {
    use axa::postgres_diesel::{
        PoolConfig, connect, diesel_migrations::FileBasedMigrations, revert,
    };
    let pool = connect(&PoolConfig::new(url())).await.expect("pool");
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("crates/axa-postgres-diesel/tests/migrations");
    let migrations = FileBasedMigrations::from_path(path).expect("migrations");
    build_while_waiting(async move {
        revert(&pool, migrations, 0).await.expect("revert");
    })
    .await;
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn seaorm_waiter_allows_a_concurrent_index() {
    use axa::postgres_seaorm::{
        PoolConfig, connect, revert,
        sea_orm_migration::{MigrationTrait, MigratorTrait},
    };
    struct Empty;
    impl MigratorTrait for Empty {
        fn migrations() -> Vec<Box<dyn MigrationTrait>> {
            Vec::new()
        }
    }
    let pool = connect(&PoolConfig::new(url())).await.expect("pool");
    build_while_waiting(async move {
        revert::<Empty>(&pool, 0).await.expect("revert");
    })
    .await;
}

#[tokio::test]
#[ignore = "needs AXA_TEST_DB_URL"]
async fn toasty_waiter_allows_a_concurrent_index() {
    use axa::postgres_toasty::{
        PoolConfig, connect, migrate,
        toasty::{ModelSet, migration::MigrationSet},
    };
    let pool = connect(&PoolConfig::new(url()), ModelSet::default())
        .await
        .expect("pool");
    build_while_waiting(async move {
        migrate(&pool, &MigrationSet::new(&[]))
            .await
            .expect("migrate");
    })
    .await;
}
