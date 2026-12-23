#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "RCA-SCOPE-4: tests may unwrap, expect and index"
)]
//! What a worker held back by its migrations check says of it.
//!
//! This has its own test binary, so its own process. `tracing` caches per process
//! whether each log site is enabled, so a parallel test reaching these sites first,
//! with no subscriber, would turn them off here.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axa::health::Checks;

/// A writer the test can read back.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// HLT-13: a check that times out, says a migration is pending, and panics, each many
/// times over, is logged once for each.
#[tokio::test(start_paused = true)]
async fn each_reason_a_worker_waits_for_migrations_is_logged_once() {
    let captured = Captured::default();
    let writer = captured.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let asked = Arc::new(AtomicUsize::new(0));
    let seen = asked.clone();
    let checks = Checks::new()
        .time_limit(Duration::from_secs(1))
        .migrations(move || {
            let turn = seen.fetch_add(1, Ordering::SeqCst);
            async move {
                match turn {
                    0..5 => std::future::pending().await,
                    5..10 => Ok::<_, String>(vec!["0002_add".to_string()]),
                    10..15 => panic!("the check broke"),
                    _ => Ok(Vec::new()),
                }
            }
        });
    checks.migrated().await;

    assert_eq!(asked.load(Ordering::SeqCst), 16);
    let logged = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
    for line in [
        "migrations_check_timed_out",
        "waiting_for_migrations",
        "migrations_check_panicked",
    ] {
        assert_eq!(logged.matches(line).count(), 1, "{line}: {logged}");
    }
}
