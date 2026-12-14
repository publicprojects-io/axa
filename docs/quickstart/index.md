# Quick start

Axa is a library of accessories for services built with [Axum](https://docs.rs/axum):
routes, the standard middleware, health probes, settings, logging, and errors. Your
`main.rs` stays ordinary Axum and calls into it.

This guide builds a small JSON service, runs it, and tests it. It takes about ten
minutes, most of it the first compile. Every Rust listing here is copied from
[`examples/basic-service`](../../examples/basic-service/README.md), which is built and
tested on every change, and a test fails if the two differ. If you would rather read
than type, run that example.

## Before you start

- Rust 1.98 or newer. `rustc --version` says which you have, and `rustup update`
  gets the newest.
- Some Axum helps, but is not needed to follow along.

## 1. Make a project

```sh
cargo new hello-axa
cd hello-axa
```

Put this in `Cargo.toml`, under the `[package]` table that `cargo new` wrote:

```toml
[dependencies]
axa = "0.27.0"
axum = "0.8"
serde = { version = "1", features = ["derive"] }
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }

[dev-dependencies]
tower = { version = "0.5", features = ["util"] }
```

`tower` is for the test in step 5.

## 2. Write the service

Replace `src/main.rs` with the five listings in this step, in order.

The imports. `axa::prelude` brings in the route tables, `get` and `post`, `Response`,
and `format`:

```rust
use axa::extract::Path;
use axa::{
    Environment, Result,
    config::{Config, Defaults},
    logger,
    prelude::*,
    server,
};
use serde::Serialize;
```

Two handlers. Each returns `axa::Result<Response>`, so a failure becomes a problem
response with no further code:

```rust
/// A greeting.
#[derive(Serialize)]
struct Greeting {
    message: String,
}

async fn hello() -> Result<Response> {
    format::json(Greeting {
        message: "Hello from basic-service".to_string(),
    })
}

async fn greet(Path(name): Path<String>) -> Result<Response> {
    if name.chars().count() > 100 {
        return axa::error::bad_request("name is too long");
    }
    format::json(Greeting {
        message: format!("Hello, {name}!"),
    })
}
```

The routes. `with_default_routes` adds the three health probes:

```rust
/// The service's routes, with the health routes Axa adds.
fn routes() -> AppRoutes {
    AppRoutes::with_default_routes().add_route(
        Routes::new()
            .prefix("/api")
            .add("/hello", get(hello))
            .add("/greet/{name}", get(greet)),
    )
}
```

The settings. They come from the environment, and `Defaults` holds what the service
chooses when a variable is unset:

```rust
/// The settings for `environment`. An empty database name means no database.
fn config(environment: &Environment) -> Result<Config> {
    let defaults = Defaults {
        database: "",
        ..Defaults::default()
    };
    Config::from_env(environment, &defaults)
}
```

And `main`, with `run`, which reads the settings, starts the logger, builds the
router, and serves it. `into_app` puts the standard middleware around the routes.
`axa::cli::exit_code` turns what `run` returns into the exit status, and writes a
refused start, such as unsafe production settings, as one line on stderr:

```rust
#[tokio::main]
async fn main() -> std::process::ExitCode {
    // A refused start is written as its message alone, for whoever operates the service.
    axa::cli::exit_code(run().await)
}

/// Read the settings, build the router, and serve until told to stop.
async fn run() -> Result<()> {
    let environment = Environment::from_env();
    let config = config(&environment)?;
    logger::init("basic_service", &config.logger);

    let server_config = config.server.clone();
    let ctx = AppContext::new(environment, (), config);
    let router = routes().into_app(ctx)?;
    server::serve(router, &server_config).await
}
```

`AppContext::new` takes the settings by value, which is why `run` clones the server
settings first. The `()` is where a database pool goes, in step 7.

## 3. Run it

```sh
cargo run
```

The service listens on port 1241, on the loopback address. In another terminal:

```sh
curl -i localhost:1241/api/greet/World
```

```text
HTTP/1.1 200 OK
content-type: application/json
x-content-type-options: nosniff
x-frame-options: DENY
referrer-policy: no-referrer
x-request-id: 044c989a-610b-410c-a41e-aadec4c5de19

{"message":"Hello, World!"}
```

The listing leaves out some headers. The security headers and the request id come
from the standard middleware, and the same id is on every log line for the request.

The health probes are there too. An orchestrator such as Kubernetes asks them whether
to restart the service or send it traffic:

```sh
curl localhost:1241/_health/live      # {"ok":true}
curl localhost:1241/_health/ready     # {"ok":true}
```

Stop the service with Ctrl-C. It finishes the requests it has before it exits.

## 4. See an error

Ask for a name longer than the handler allows, and for a path that is not mounted:

```sh
curl localhost:1241/api/greet/$(printf 'a%.0s' $(seq 1 101))
curl localhost:1241/nope
```

```json
{"type":"about:blank","title":"Bad Request","status":400,"detail":"name is too long","code":"bad_request"}
{"type":"about:blank","title":"Not Found","status":404,"detail":"Resource was not found","code":"not_found"}
```

Every error is an [RFC 9457](https://www.rfc-editor.org/rfc/rfc9457) problem with a
stable `code`. The text of a `400` is the text the handler gave. A failure inside the
service, such as a database error, answers `500` with a generic body, and its detail
goes to the log only, so an error never shows a caller a query, a path, or a record.

## 5. Test it without a server

Add this to the end of `src/main.rs`. It builds the same router as `main` and sends it
a request in memory, so the test needs no port and runs in milliseconds:

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;

    fn app() -> axum::Router {
        let config = config(&Environment::Test).unwrap();
        routes()
            .into_app(AppContext::new(Environment::Test, (), config))
            .unwrap()
    }

    async fn get_path(path: &str) -> (StatusCode, String) {
        let request = Request::builder().uri(path).body(Body::empty()).unwrap();
        let response = app().oneshot(request).await.unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    #[tokio::test]
    async fn greet_says_hello_by_name() {
        let (status, body) = get_path("/api/greet/World").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, r#"{"message":"Hello, World!"}"#);
    }

    #[tokio::test]
    async fn a_name_that_is_too_long_is_a_problem() {
        let (status, body) = get_path(&format!("/api/greet/{}", "a".repeat(101))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body.contains("name is too long"));
    }
```

Close the module with a `}` on a line of its own, and run the tests:

```sh
cargo test
```

[`axa-test`](../../crates/axa-test/README.md) has helpers for larger services: a
database per test, captured logs and mail, and tokens for a test tenant.

## 6. Change a setting

Settings are environment variables, so the same build runs everywhere:

```sh
PORT=8080 cargo run
LOG_FORMAT=json LOG_LEVEL=info cargo run
```

Now start it as production would:

```sh
APP_ENV=production cargo run
```

Production turns on what development leaves off, such as HSTS and compression, and
refuses to start with a setting that is unsafe or invalid, such as `*` as a CORS
origin or a database URL that could cross a network without TLS. The message names
the setting. [Configuration](../configuration/index.md) lists every variable.

## 7. Add a database

Turn on one database feature, name the database in `Defaults`, and pass the pool
where `main` passes `()`:

```toml
axa = { version = "0.27.0", features = ["postgres-sqlx"] }
```

```rust,ignore
let defaults = Defaults { database: "hello_axa", ..Defaults::default() };
// ...
let pool = axa::db::connect(&config.database).await?;
let ctx = AppContext::new(environment, pool, config);
```

`/_health/ready` then asks the database too. In development the URL defaults to
`postgres://postgres:postgres@localhost:5432/hello_axa_development`, and `DB_URL`
overrides it. [`examples/todo-api`](../../examples/todo-api/README.md) is a whole
service with migrations, SQL, and a database test, and
[Choosing a database and library](../../help/choosing-a-database/index.md) compares
Postgres, MySQL, SQLite, and SQL Server with sqlx, SeaORM, Diesel, and Toasty.

## Where to go next

- **Start a real service** from the
  [service template](../../templates/service-template/README.md), which adds CI, a
  dependency policy, and a dev container.
- **Add a database** with the [tutorial](../tutorial/index.md), which reads through a
  to-do API on Postgres part by part.
- **Run the other examples**: [a todo API](../../examples/todo-api/README.md),
  [a service many tenants share](../../examples/multi-tenant/README.md),
  [webhooks](../../examples/webhooks/README.md), and
  [file uploads](../../examples/file-drop/README.md).
- **Pick features** with [Choosing features](../choosing-features/index.md), and copy
  patterns from [Examples and recipes](../examples/index.md).
- **Before real traffic**, work through the
  [deployment security checklist](../../help/security-checklist/index.md). A service in
  a hospital, a clinic, or a public body should also read
  [Axa in regulated services](../../help/regulated-services/index.md), which says
  which controls Axa gives you and which stay yours.
- **Coming from another framework?** There are guides for
  [Loco](../../help/axa-for-loco-users/index.md),
  [actix-web](../../help/axa-for-actix-users/index.md),
  [Rocket](../../help/axa-for-rocket-users/index.md),
  [Poem](../../help/axa-for-poem-users/index.md), and
  [Topcoat](../../help/axa-for-topcoat-users/index.md).

The [specification](../../spec/index.md) says exactly what each part does, and
[docs.rs](https://docs.rs/axa) has the API.
