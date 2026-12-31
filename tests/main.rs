//! The integration tests, in one binary, as one link is faster than one per file.
//!
//! A test that needs a process of its own, because it starts this binary again as a
//! child or because `tracing` caches per process whether a log site is on, is a binary
//! of its own, named in `Cargo.toml` with `autotests = false`.

mod audit_outbox;
mod auth_parity;
mod client_address;
mod conditional;
mod constraint_errors;
mod field_budget;
mod fuzz_corpus_replay;
mod idempotency;
mod maud_policy;
mod metadata_sync;
#[cfg(all(
    feature = "postgres-sqlx",
    feature = "postgres-diesel",
    feature = "postgres-seaorm",
    feature = "postgres-toasty"
))]
mod migration_lock;
mod minijinja_policy;
mod other_databases;
mod postgres_parity;
#[cfg(all(
    feature = "queue",
    any(
        feature = "postgres-sqlx",
        not(any(
            feature = "postgres-seaorm",
            feature = "postgres-diesel",
            feature = "postgres-toasty",
            feature = "mysql-sqlx",
            feature = "mysql-seaorm",
            feature = "mysql-diesel",
            feature = "mysql-toasty",
            feature = "sqlite-sqlx",
            feature = "sqlite-seaorm",
            feature = "sqlite-diesel",
        ))
    )
))]
mod queue;
mod ratelimit;
mod request_tracking;
mod response_policy;
mod row_security;
mod stale_plan;
mod tera_policy;
