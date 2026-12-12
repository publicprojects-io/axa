# A service with its own store

Axa's database features cover sqlx, SeaORM, Diesel, and Toasty. A service whose data
lives somewhere else, such as `rusqlite`, an embedded key-value store, or a client for
another service, turns on none of them. `AppContext::db` is then `()`, and the service
keeps its store in `ctx.shared_store`. This page shows that arrangement from start to
finish.

## Name no database

An empty `database` in `Defaults` says that Axa holds no database, so production asks
for no `DB_URL`, and `check` prints none:

```rust
use axa::config::{Defaults, MB};

pub fn defaults() -> Defaults {
    Defaults {
        database: "",
        port: 5150,
        body_limit: 8 * MB,
        // The service's own request limit, in code rather than in a Dockerfile.
        request_timeout_seconds: Some(10),
        ..Defaults::default()
    }
}
```

The `db` command has nothing to act on, so the service answers it with an error that
says where its data is.

## Open the store before the server listens

Open the store, and anything else a request needs, before `server::serve`, and fail the
start if it cannot be opened. A store opened lazily, on the first request, leaves a
broken instance answering every request with an error while `/_health/ready` stays
green, so a load balancer keeps it in rotation.

<!-- listing: continues -->
<!-- listing-setup
use std::path::{Path, PathBuf};

use axa::AppContext;

pub struct MyStore;

impl MyStore {
    pub fn open(_path: &Path) -> axa::Result<Self> {
        Ok(Self)
    }

    pub fn in_memory() -> axa::Result<Self> {
        Ok(Self)
    }

    pub fn ping(&self) -> axa::Result<()> {
        Ok(())
    }
}

fn store_path() -> axa::Result<PathBuf> {
    Ok(PathBuf::from("data/store"))
}
-->
```rust
use std::sync::{Arc, Mutex};

pub type SharedStore = Arc<Mutex<MyStore>>;

pub fn prepare(ctx: &mut AppContext) -> axa::Result<()> {
    let store: SharedStore = Arc::new(Mutex::new(MyStore::open(&store_path()?)?));
    ctx.shared_store.insert(store.clone());
    // `/_health/ready` answers 503 while the store cannot answer.
    ctx.health_checks = std::mem::take(&mut ctx.health_checks).add("store", move || {
        let store = store.clone();
        async move {
            let store = store.lock().map_err(|_| "the store's lock is poisoned")?;
            store.ping().map_err(|_| "the store did not answer")
        }
    });
    Ok(())
}
```

Add the checks before the routes are built, as the router holds its own copy of the
context. The name of a check is sent to whoever calls `/_health/ready`, so make it a
label. The error text is only logged.

## A missing store is a 503

A handler takes the store from the shared store, and answers `503` when it is missing,
which means that `prepare` did not run. That is a service that is not ready, which is
not the same as a request that is wrong, so it is not a `404` or a `500`:

<!-- listing: continues -->
```rust
use axum::http::StatusCode;

fn store(ctx: &AppContext) -> axa::Result<SharedStore> {
    ctx.shared_store.get::<SharedStore>().ok_or_else(|| {
        axa::Error::with_detail(StatusCode::SERVICE_UNAVAILABLE, "the store is not open")
    })
}
```

`Error::with_detail` sends the sentence as the problem's `detail`. The standard stack
drops the text of a handler that answers `(StatusCode, String)`, and logs a warning
naming the route when it does.

## Layers of the service's own

A rate limit or an authentication guard goes inside the standard stack, so that its
`429` or `401` has a request id and the security headers. `AppRoutes::into_app_with`
puts it there:

<!-- listing: continues -->
<!-- listing-setup
fn routes() -> axa::routes::AppRoutes {
    axa::routes::AppRoutes::with_default_routes()
}

fn rate_limit() -> axa::Result<axum::Extension<()>> {
    Ok(axum::Extension(()))
}
-->
```rust
pub fn router(ctx: &AppContext) -> axa::Result<axum::Router> {
    routes().into_app_with(ctx.clone(), |router| Ok(router.layer(rate_limit()?)))
}
```

Have the server and the tests build the router through this one function, so that a
test of a status also tests the layers.

## Tasks open their own store

A task does not run `prepare`, so it finds nothing in `ctx.shared_store`. Have each task
open the store itself, from the same opener the server uses, so the path cannot drift.
An argument naming another file lets a task check a restored backup, which is never at
the path the service has open.

Build the configuration with `cli.config`, which uses `Config::for_task` for a task. That
does not read the settings only a listening server uses, such as `PORT` or
`CORS_ALLOWED_ORIGINS`, so a task an operator runs while the server is misconfigured is
not refused for them:

<!-- listing: continues -->
<!-- listing-setup
use axa::cli::{Cli, Command};

fn tasks() -> axa::task::Tasks {
    axa::task::Tasks::default()
}
-->
```rust
pub async fn run(cli: Cli) -> axa::Result<()> {
    let environment = cli.environment();
    // `check` and `health` open nothing, so they work with the store missing.
    if let Some(answered) = axa::cli::answer(&cli, &environment, &defaults()).await {
        return answered;
    }
    let config = cli.config(&environment, &defaults())?;
    axa::logger::init(env!("CARGO_CRATE_NAME"), &config.logger);
    let mut ctx = AppContext::new(environment, (), config);
    match cli.command {
        Command::Start { .. } => {
            prepare(&mut ctx)?;
            axa::server::serve(router(&ctx)?, &ctx.config.server).await
        }
        Command::Task { name, params } => {
            tasks().run_or_list(name.as_deref(), &ctx, &params).await
        }
        Command::Db { .. } => Err(axa::Error::string(
            "this service keeps its data in its own store, not in a database of Axa's",
        )),
        Command::Check | Command::Health { .. } => Ok(()),
    }
}
```

## Tests

`AppContext::for_test(())` is a context in the `test` environment that reads nothing
from the process environment. Put a store in it the way `prepare` does, often an
in-memory one, and send requests to the router that `router` builds.

<!-- listing: continues -->
```rust
#[tokio::test]
async fn a_missing_record_is_a_404() {
    let mut ctx = AppContext::for_test(()).unwrap();
    let store = MyStore::in_memory().unwrap();
    ctx.shared_store.insert::<SharedStore>(Arc::new(Mutex::new(store)));
    let router = router(&ctx).unwrap();
    // ...
}
```
