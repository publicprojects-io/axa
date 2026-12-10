//! What a service exposes so tests can boot it.
//!
//! # The database type
//!
//! [`BootResult<D>`](BootResult) can carry an [`AppContext<D>`] with an explicitly named
//! pool type `D`, but [`TestApp::boot_test`] and [`TestApp::boot_test_with`] return
//! `BootResult` with the default type, [`crate::context::Db`], and so do `axa-test`'s
//! `boot_test`, `boot_test_with`, `request`, and `request_with`. With more than one
//! database feature on, that default is the first in Postgres, MySQL, SQLite order, so a
//! service whose pool is not the default cannot boot through [`TestApp`]. It builds its
//! own `AppContext<D>`, its router with `AppRoutes::<D>::with_default_routes_for`, and an
//! `axum_test::TestServer` for it. The help guide "Choosing a database and library" lists
//! which APIs take an explicit type.

use std::future::Future;

use axum::Router;

use crate::{AppContext, Result};

/// A booted service, ready to test.
#[derive(Debug, Clone)]
pub struct BootResult<D = crate::context::Db> {
    /// The service's context.
    pub app_context: AppContext<D>,
    /// The service's full router.
    pub router: Option<Router>,
}

/// Settings for a test to boot with, read as [`crate::config::Config::from_lookup`]
/// reads them, in place of the process environment.
pub type Lookup = std::sync::Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// A service that can boot for tests.
pub trait TestApp {
    /// Boot under the `test` environment.
    fn boot_test() -> impl Future<Output = Result<BootResult>>;

    /// Boot under the `test` environment with settings read through `lookup` rather
    /// than the process environment, so that tests need not set variables, which every
    /// thread shares, and need not run one at a time. A service whose boot reads its
    /// configuration with [`crate::config::Config::from_lookup`] passes `lookup` there.
    ///
    /// # Errors
    ///
    /// By default, always: a service that does not implement this would otherwise boot
    /// with settings other than the ones the test gave.
    fn boot_test_with(lookup: Lookup) -> impl Future<Output = Result<BootResult>> {
        let _ = lookup;
        std::future::ready(Err(crate::Error::Message(
            "this service does not boot from given settings: implement TestApp::boot_test_with"
                .to_string(),
        )))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    struct DefaultBoot;

    impl TestApp for DefaultBoot {
        fn boot_test() -> impl Future<Output = Result<BootResult>> {
            std::future::ready(Err(crate::Error::string("not used")))
        }
    }

    #[tokio::test]
    async fn default_boot_test_with_refuses_to_ignore_given_settings() {
        assert!(DefaultBoot::boot_test().await.is_err());
        let lookup: Lookup = Arc::new(|_| None);
        // Mapped to `()`, as not every database handle is `Debug`.
        let booted = DefaultBoot::boot_test_with(lookup).await.map(|_| ());
        let error = booted.unwrap_err();
        assert!(error.to_string().contains("boot_test_with"), "{error}");
    }
}
