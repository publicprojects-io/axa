//! What a service exposes so tests can boot it.
//!
//! # The database type
//!
//! [`BootResult<D>`](BootResult) and [`TestApp<D>`](TestApp) default `D` to
//! [`crate::context::Db`], and accept any explicit database pool type `D` (such as
//! `TestApp<axa_mysql_sqlx::Pool>` when multiple database features are enabled at once).
//! In `axa-test`, [`boot_test_for`](https://docs.rs/axa-test/latest/axa_test/fn.boot_test_for.html)
//! and [`request_for`](https://docs.rs/axa-test/latest/axa_test/fn.request_for.html)
//! drive an explicit `TestApp<D>`.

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

/// A service that can boot for tests, parameterized over its [`AppContext<D>`] pool type.
pub trait TestApp<D = crate::context::Db> {
    /// Boot under the `test` environment.
    fn boot_test() -> impl Future<Output = Result<BootResult<D>>>;

    /// Boot under the `test` environment with settings read through `lookup` rather
    /// than the process environment, so that tests need not set variables, which every
    /// thread shares, and need not run one at a time. A service whose boot reads its
    /// configuration with [`crate::config::Config::from_lookup`] passes `lookup` there.
    ///
    /// # Errors
    ///
    /// By default, always: a service that does not implement this would otherwise boot
    /// with settings other than the ones the test gave.
    fn boot_test_with(lookup: Lookup) -> impl Future<Output = Result<BootResult<D>>> {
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

    #[derive(Clone, Debug)]
    struct CustomPool(&'static str);

    struct ExplicitPoolBoot;

    impl TestApp<CustomPool> for ExplicitPoolBoot {
        fn boot_test() -> impl Future<Output = Result<BootResult<CustomPool>>> {
            let result =
                AppContext::for_test(CustomPool("explicit")).map(|app_context| BootResult {
                    app_context,
                    router: Some(axum::Router::new()),
                });
            std::future::ready(result)
        }
    }

    #[tokio::test]
    async fn explicit_pool_type_boots_regardless_of_selected_default_db() {
        let booted = ExplicitPoolBoot::boot_test().await.unwrap();
        assert_eq!(booted.app_context.db.0, "explicit");
    }
}
