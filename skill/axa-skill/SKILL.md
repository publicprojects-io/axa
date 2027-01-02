---
name: axa-skill
description: Build, configure, secure, test, and deploy Rust web services with Axa, an accessories library for Axum websites, databases, microservices, and more. Use this whenever a project depends on the `axa` crate or any `axa-*` crate, or the user asks about `AppContext`, `AppRoutes`, `Routes`, `axa::Error`, `Config::from_env`, `cli::parse`, `BackgroundWorker`, the Axa job queue, `axa-postgres-sqlx`, `axa-postgres-seaorm`, `axa-keycloak-auth`, `axa-paseto-auth`, `axa-idempotency-key`, `Idempotency-Key`, the outbox, `axa-postgres-job-queue`, scheduled jobs, or moving a Loco service onto Axa, even if they only say "my Axum service" and the manifest shows Axa. Not for changing Axa's own source; use axa-maintainer-skill for that.
---

# Using Axa in your Axum service

[axa](https://github.com/publicprojects-io/axa) holds the plumbing every Axum service
needs: route tables, a standard middleware stack, health checks, error responses,
configuration, logging, graceful shutdown, a command line, background jobs, and a
Postgres job queue.

It is a library, not a framework. `main.rs` stays ordinary Rust that calls ordinary
functions, `AppContext` is a plain struct passed as Axum state, and `AppRoutes` builds
an ordinary `axum::Router`. Write code that keeps that true: an auditor should be able
to read the whole path from `main.rs` down. Reach for plain Axum whenever Axa has no
opinion, because everything Axa returns is plain Axum.

Check the version in the project's `Cargo.toml` before relying on a detail here. This
skill describes 0.34, and says so where an earlier version differs.

## Where the truth lives

Read these rather than guessing at an API:

| Need | Read |
|---|---|
| The API of a version | [docs.rs/axa](https://docs.rs/axa) |
| Everything Axa provides, with examples | [README](https://github.com/publicprojects-io/axa/blob/main/README.md) |
| Exact behaviour, and the test proving it | [Specification](https://github.com/publicprojects-io/axa/blob/main/spec/index.md) |
| What changed between versions | [Changelog](https://github.com/publicprojects-io/axa/blob/main/CHANGELOG.md) |
| Security fixes and behaviour changes in 0.34 | [Upgrading to 0.34](../../help/upgrading-to-0.34/index.md) |
| SQL Server and service changes for 0.32 | [Upgrading to 0.32](../../help/upgrading-to-0.32/index.md) |
| Queue and outbox migration for 0.31 | [Upgrading to 0.31](../../help/upgrading-to-0.31/index.md) |
| Upgrading to 0.30 | [Upgrade guide](https://github.com/publicprojects-io/axa/blob/main/help/upgrading-to-0.30/index.md) |
| Upgrading to 0.29 | [Upgrade guide](https://github.com/publicprojects-io/axa/blob/main/help/upgrading-to-0.29/index.md) |
| Upgrading from an older version | One guide per version, `help/upgrading-to-0.N/index.md`, in [help](https://github.com/publicprojects-io/axa/tree/main/help) |
| A service with its own store, not one of Axa's databases | [Guide](https://github.com/publicprojects-io/axa/blob/main/help/a-service-with-its-own-store/index.md) |
| Leaving Loco | [From Loco into Axa](https://github.com/publicprojects-io/axa/blob/main/help/from-loco-into-axa/index.md) |
| Leaving Loco but keeping SeaORM | [From Loco SeaORM into axa-postgres-seaorm](https://github.com/publicprojects-io/axa/blob/main/help/from-loco-seaorm-into-axa-seaorm/index.md) |
| Where the idempotency layer goes | [Guide](https://github.com/publicprojects-io/axa/blob/main/help/idempotency-keys/index.md) |

## Install

```toml
[dependencies]
axa = { version = "0.34", features = ["postgres-sqlx", "queue"] }
serde_json = "1"
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }

[dev-dependencies]
axa-test = "0.25"
```

Turn on only the features a service uses, since each one adds to what an auditor must
read. It needs Rust 1.99 or newer, on edition 2024.

| Need | Feature |
|---|---|
| Postgres through sqlx, the preferred way. `AppContext::db` becomes a `PgPool` | `postgres-sqlx` |
| Postgres job queue | `queue` |
| Transactional outbox and relay on Postgres | `outbox` |
| The outbox, with payloads sealed at rest | `outbox-encryption` |
| Keep SeaORM. `AppContext::db` becomes a `DatabaseConnection` | `postgres-seaorm` |
| Diesel, with no `libpq`. `AppContext::db` becomes a Diesel pool | `postgres-diesel` |
| Toasty, before 1.0, with forward-only migrations. `AppContext::db` becomes a `toasty::Db` | `postgres-toasty` |
| SQL Server: a pool, migrations, and test resets as `axa::mssql`, beside any database or none. It is not `AppContext::db` | `mssql` |
| MySQL through sqlx, SeaORM, Diesel, or Toasty | `mysql-sqlx`, `mysql-seaorm`, `mysql-diesel`, `mysql-toasty` |
| SQLite through sqlx, SeaORM, or Diesel | `sqlite-sqlx`, `sqlite-seaorm`, `sqlite-diesel` |
| Opaque API tokens kept as SHA-256 hashes, with scopes and expiry | `api-tokens` |
| Tamper-evident hash-chained and optionally MAC-keyed append-only Postgres audit log | `audit-log` |
| Zstd response compression and request decompression (builds C zstd) | `zstd` |
| TLS that prefers the hybrid `X25519MLKEM768`. Not for SQL Server below `Encrypt=strict` | `post-quantum-cryptography` |
| Keycloak bearer tokens and ABAC | `keycloak` |
| OIDC JWT bearer verification with JWKS discovery and role mapping (`axa::oidc`) | `oidc` |
| PASETO bearer tokens, multi-verifier dispatch, and ABAC | `paseto` |
| PASETO `_FILE`/HTTPS key-set loading and shutdown-aware rotation polling | `paseto-key-fetch` |
| Browser sessions | `session` |
| HTML templates | `maud`, checked by the compiler, with `maud = "0.28"` beside it, or `minijinja` (Jinja2) or `tera`, loaded from files |
| Redis cache with mandatory expiry and a 32 MiB in-process option | `redis` |
| Signed cursor pages, no total, and `LIKE` escaping | `cursor-pagination` |
| OpenAPI documents and Swagger UI | `openapi` |
| Redaction, request tracking, async diagnostics | `tracing` |
| OTLP traces and request metrics | `opentelemetry` |
| Prometheus exposition | `prometheus` |
| Tokio runtime and task metrics in Prometheus | `prometheus-tokio` |
| RFC 9457 problem details | Always included, as `axa::problem` |
| Request limits per client or per key, and failed-login lockout | `ratelimit` |
| A request limit shared across replicas, in Postgres or Redis | `ratelimit-postgres`, `ratelimit-redis` |
| `Idempotency-Key` on writes, over Postgres | `idempotency` |
| `Accepts-version` negotiation | `versioning` |
| Multipart uploads with limits, files in temporary files | `upload` |
| Signing or verifying Standard Webhooks | `webhooks` |
| Fetching a URL someone else chose, never a private address | `http-client` |
| Sending mail over SMTP with TLS, or to a file or memory in development and tests | `mail` |
| Storing files on S3 or local disk, with presigned URLs | `storage` |

`features` lists one name per subcrate, and each subcrate is also usable alone.
`Environment` lives in `axa-environment`, which has no dependencies, so a migration
crate can read the environment the same way without depending on `axa`.

## A service

```rust
use axa::{
    Environment, Result,
    config::{Config, Defaults},
    logger,
    prelude::*,
    server,
};

async fn hello() -> Result<Response> {
    format::json(serde_json::json!({ "hello": "world" }))
}

async fn run() -> Result<()> {
    let environment = Environment::from_env();
    let defaults = Defaults {
        // An empty name means this service has no database.
        database: "",
        ..Defaults::default()
    };
    let config = Config::from_env(&environment, &defaults)?;
    logger::init("hello_service", &config.logger);

    let server_config = config.server.clone();
    let ctx = AppContext::new(environment, (), config);

    let router = AppRoutes::with_default_routes()
        .add_route(Routes::new().prefix("/api").add("/hello", get(hello)))
        .into_app(ctx)?;

    server::serve(router, &server_config).await
}
```

It serves `/api/hello`, `/_health/live`, `/_health/ready`, and `/_health/startup` on
port 1241 under the standard middleware, and stops cleanly on `SIGTERM` or Ctrl-C.

Point each Kubernetes probe at its own route: liveness at `/_health/live`, which asks
nothing; readiness at `/_health/ready`, which asks the database, the queue, and the named
checks; startup at `/_health/startup`, which asks only the database. Never add a named
check for a third-party API: a pod that is not ready gets no traffic at all.

On Postgres, set `DB_STATEMENT_TIMEOUT_MS` a little under `REQUEST_TIMEOUT_SECONDS`, so a
query never outlives the request that asked for it, and `DB_READ_ONLY` for a service on a
read replica. `pg_stat_activity` names the service by its database name stem unless
`DB_APPLICATION_NAME` says otherwise. On MySQL the same two settings work, but the
timeout, `max_execution_time`, stops only a read-only `SELECT`, and there is no
application name. SQLite takes neither.

A migration that changes what a query returns makes the plans that pooled Postgres
connections cached fail once, with "cached plan must not change result type". Each Axa
Postgres pool retires those connections, and `axa::Error` answers that failure `503`
with `Retry-After`, so a client's retry succeeds: turn the error into `axa::Error`, or
call the crate's `note_stale_plan`, and do nothing more.

In production, where Axa does not migrate at boot, name the migrations with
`ctx.health_checks = ctx.health_checks.migrations(...)`, passing a closure that calls
your database crate's `pending`. Readiness and startup then fail, naming `migrations`,
until they have run, and `server::run_once_migrated` holds the workers back too.
For Diesel and SeaORM give the readiness role read access to the migration
history table. It needs no schema creation rights. With no table yet, every
migration is pending. The SeaORM adapters require `sea-orm-migration` 2.0.4 or later.

Axa Postgres replicas wait 50 ms in Tokio between lock attempts, with no database
snapshot held. Enable the time driver on a manually built Tokio runtime. Upgrade
all replicas before relying on this during concurrent index builds.
An older waiter can still hold up the build.

SQLite Diesel shares a named database such as `sqlite://orders?mode=memory`
between connections in the process. Use `sqlite::memory:` to isolate each pool
or `cache=private` to isolate individual connections.

Put `CREATE INDEX CONCURRENTLY` and other SQL that cannot run in a transaction in an
`axa_postgres_sqlx::Background` migration, starting with `DROP INDEX CONCURRENTLY IF
EXISTS` for the same index, and run them with `run_background(&pool, &BACKGROUND)` after
`migrate`. A replica that finds another running them gets `None`.

With layers of your own, such as an auth guard, call `into_router`, add them, and then
call `middleware::apply`. Added after `into_app`, a layer sits outside the standard
stack: its refusals have no request id, security headers, or CORS headers, and it has no
panic or timeout protection.

The standard stack refuses a write from another site with `403`: an unsafe method or a
WebSocket upgrade with `sec-fetch-site: cross-site`, or, from an older browser, an `origin`
that is not the request's host. A request with neither header is from no browser and
passes. An origin listed in `CORS_ALLOWED_ORIGINS` passes. A route that takes a cross-site
form post by design, such as an identity provider's `form_post` callback, goes in
`config.http.cross_site_paths`, in code, and must check the request some other way, such
as a signed `state`.

With the `postgres-sqlx` feature, pass a pool where this passes `()`. Then `/_health/ready` asks it
as `database`, so do not add it again as a named check:

```rust,ignore
let pool = axa::db::connect(&config.database).await?;
let ctx = AppContext::new(environment, pool, config);
```

Parse the command line with `axa::cli::parse`, not `Cli::parse`, so that `--help` and
`--version` describe the service:

```rust
# fn example() {
let cli = axa::cli::parse(
    env!("CARGO_PKG_NAME"),
    env!("CARGO_PKG_VERSION"),
    env!("CARGO_PKG_DESCRIPTION"),
);
# let _ = cli;
# }
```

Answer `check` and `health` with `axa::cli::answer(&cli, &environment, &defaults)` before
connecting to anything; it gives `None` for the other commands. Read the configuration
with `cli.config(&environment, &defaults)`, which uses `Config::for_task` for a task, and
answer `Command::Task` with `tasks.run_or_list(name.as_deref(), &ctx, &params)`. `service health` is the container's
health check in an image with no `curl`, including the rootless Podman `FROM scratch`
recipe in `templates/service-template/Containerfile` (see
`help/containerization-with-podman/index.md`). It requires a complete HTTP/1.0 or
HTTP/1.1 status line within 8192 bytes. A control character other than a tab in
the reason phrase fails the probe. The body can contain arbitrary bytes.

## Writing handlers

Use `format::json(value)?` to propagate serialization failures. Model validation
and `FormContext::validation` report nested fields as `address.postcode` or
`contacts[1].email`. An unselected browser file input counts toward the part
limit only. Cursor links percent-encode raw UTF-8 in paths and filters.

- Return `axa::Result<T>`. A failed database call then answers a generic `500`, and the
  real error goes only to the log. Do not build your own error text from a database
  error, which is how a hostname or a row reaches a client.
- Use `not_found()`, `unauthorized(..)`, and `bad_request(..)`. Only `BadRequest` and
  `CustomError` text reaches the caller, so treat that text as public.
- An error's body is an RFC 9457 problem, `application/problem+json`, and a success is
  bare JSON. Read the reason from `code`, the text from `detail`, which can be absent, and
  field errors from `errors`. `ErrorDetail::new("code", "detail")` sets the first two.
- The standard stack makes any error sent as plain text or with no `content-type` a
  problem, and drops the text. That covers Axum's own `404`, `405`, and extractor
  rejections, and also `(StatusCode::CONFLICT, "why")` from a handler, so return an
  `Error` to say why. Take `Result<Json<T>, JsonRejection>` and return the rejection with
  `?` to tell the caller what was wrong with a body.
- A `"/"` route is served at the prefix with no trailing slash, and two methods on one
  path merge.
- Give a slow route its own limit where it is declared, with `Routes::timeout` or
  `Routes::add_with_timeout`, rather than raising `REQUEST_TIMEOUT_SECONDS` for all.
- Raise the body limit on one route with `middleware::body_limit(post(upload), bytes)`,
  not on all. It binds a handler that reads `Body` itself, as well as the extractors.
- A compressed request body arrives decoded, and the limit counts decoded bytes. Do
  not decode one yourself, and do not verify a signature over the raw bytes of a
  compressed body: the handler sees the decoded ones.
- Read an upload with `upload::read(multipart, &Limits { .. })`, never by looping over
  `Multipart` yourself, which sets no limit. Set `accept` to the file types the route
  takes, and `persist` a file before the `Upload` drops, or it is deleted.
- A `422` for a JSON body carries `errors: [{"pointer": "#/items/1/count"}]`, naming
  where the value was wrong and never what it was.
- Send a file with `format::download(bytes, media_type, name)`, never by setting
  `content-disposition` by hand from a user's file name. It shows only images, audio,
  video, and plain text in place, downloads HTML, SVG, and PDF, and cleans the name. Uploads and downloads preserve international text and strip
  Unicode bidirectional controls.

## Conditional requests

- The standard stack answers `304` for you. Set an `ETag` on the answer and the handler
  need not read `If-None-Match`: `Ok((tag, format::json(body)?).into_response())`.
- A body with a timestamp in it, such as `as_of`, needs a tag that leaves it out:
  `ETag::weak_of(&payload)?`, taken before the timestamp goes in.
- `conditional::etag` tags a route's answers from the body. It is opt-in. Add it before
  `apply`, outside anything that shapes the body such as paging, and outside what sets
  `Cache-Control`, so it can see `no-store` and skip the hash.
- A `304` comes after the handler has run, so it saves bytes and not the query.
- `If-Match` compares strongly, so use `ETag::strong` or `ETag::strong_of`. A weak tag
  never passes, and every write answers `412`. Call `conditional::if_match` after
  authorising the caller and loading the record, and put the check and the write in one
  transaction or a `WHERE version = $1`.

## Paging collections

- Page with `cursor-pagination`. A list takes `?limit=` and an opaque, signed `?cursor=`,
  answers a bare JSON array, and sends `Link: <...>; rel="next"` while more rows follow.
  It sends **no total**, because a total counts rows the caller's record policy hides.
- Build one `CursorKey::new(secret)?` at boot from a secret of 32 bytes or more, kept
  like a session key. Give each endpoint its `CursorLimits { default_limit, max_limit }`.
- In the handler, `let page = CursorPage::new(&key, limits, &uri)?;`. A bad limit or
  cursor answers `422` through `?`, and a limit above the maximum is refused, never
  clamped. Bind `let (limit, offset) = page.bounds();` as `LIMIT $1 OFFSET $2`, then
  return `page.respond(rows)`. Where tenants share the service, use
  `CursorPage::new_in(&key, limits, &uri, tenant.as_str())?`, so a cursor from one
  tenant is refused in another.
- Where a record policy hides some rows from some callers, do not fetch one page and
  drop what the caller may not see: the short page says rows were hidden. Use
  `page.fill(max_scan, |limit, offset| fetch(limit, offset), |row| may_see(row)).await?`
  and answer `filled.respond()`. It reads on in batches until the page is full, at most
  `max_scan` rows, such as ten times the page, and the next page starts after the last
  row returned. A page that spends the budget may still be short, and a slow page
  still hints at hidden rows.
- Order every list by something ending in a unique column, such as
  `ORDER BY created_at, id`.
- Pass user text for `LIKE` through `escape_like` and bind it with `ESCAPE '\'`.
- There is no offset paging. Axa 0.9 removed `offset-pagination`, because its total
  counts rows a record policy hides.

## Configuration

There are no config files. `Defaults` states a service's defaults in code, and the
environment overrides them. `check` prints the effective settings with secrets
redacted, so run it first when a deployment misbehaves. Reach for `Config::from_lookup`
in tests, which takes the lookup as a function and leaves the process environment alone.

Production fails closed, and these are the usual first-deploy surprises:

- `DB_URL` is required when a service has a database. It must set `sslmode` to
  `require`, `verify-ca`, or `verify-full`, unless every host it
  names is loopback or a socket, and `PGHOSTADDR` names no other machine.
  `DB_ALLOW_INSECURE=true` is the way out for a network that encrypts its own traffic.
- A set but invalid value, such as `HTTP_HSTS=tru`, stops the boot and names the variable.
- CORS sends nothing until `CORS_ALLOWED_ORIGINS` lists origins, and `*` is refused.
- Migrations do not run at boot unless `DB_AUTO_MIGRATE` says so.
- Any environment name other than `development` or `test` gets production's behaviour.
- `X-Forwarded-For` is believed only from proxies listed in `TRUSTED_PROXIES`. A handler
  takes `axa::client::ClientAddr` for the real address, which stays out of the request
  span because it is personal data.
- `MAX_CONNECTIONS` limits open connections on each listener, and defaults to
  `server::MAX_CONNECTIONS`. The internal port has a limit of its own.
- `INTERNAL_PORT` serves the health routes and `/metrics.prom` on a port of their own,
  which the main port then answers `404`. Point the probes and the scraper at it. It
  takes no PROXY header, as nothing reaches it through the balancer. Wrong-port
  404s have request ids, default security headers and request logs.
- `PROXY_PROTOCOL_FROM` lists a layer-4 load balancer's ranges. Their connections must
  start with a PROXY header, version 1 or 2, and the client it names is the address a
  handler sees. Anyone else's connection is served without reading one.
- `DB_URL_FILE` may name a file holding the connection string, as a mounted secret.
  Setting it and `DB_URL` both stops the boot.

Read a service's own variables with `config::Settings`, not `std::env::var`, so they
get the same rules: `let settings = Settings::from_env(&environment);`, then
`required`, `parsed`, `flag`, and `secret`, which reads `NAME` or a file `NAME_FILE`
names, and last `settings.finish()?`, which refuses a production boot with any problem
and otherwise gives back warnings to log. `renamed(old, Some(new))` notes an old name
that way; `retired(old, Some(new))`, or `refuse(sentence)` for any problem, is refused in
every environment.

## Destructive commands

`db down`, `db reset`, and `db truncate` destroy data.

- In 0.4.0, `Cli` only parses them, so a service must call
  `Environment::may_destroy_data` itself before carrying one out.
- From 0.4.1, `cli::parse` refuses them before the service runs
  anything, unless the process is in development or test and `AXA_DESTROY_DATA=true`
  is set. `--environment` cannot lift this. `Cli::parse` refuses them too.
- From 0.30.0, `axa::schema` makes other table and reference names from some words, such as
  `person_id` for a reference to `people`, where 0.29 made `people_id`. Compare schemas
  before an upgrade, as the 0.30 guide says.
- From 0.29.0, `dangerously_recreate` drops tables, views, and enum types in every crate,
  and `migrate` lets replicas booting together take turns in every one but SQLite's.
- From 0.28.1, `--environment development` or `test` is refused where `APP_ENV` names a
  deployment, for every command but `health`. Set `APP_ENV` instead.
- Mark a task that loads fixtures with `Task::development_only`, so it cannot run in
  production.

`Migrator::fresh` does not pass through any migration's `down`, so a guard written in
a `down` does not protect `db reset`.

## Errors a client sees

- Use `axa::extract::{Json, Path, Query}` in handlers where a caller should be told what
  was wrong. Axum's, which the prelude still exports, reject with a problem with no
  `detail`.
- Take an HTML form with `axa::extract::Form<T>`. To show it again with errors, put
  `FormContext::new(&form).hide("password").validation(&errors)` in the page's data as
  `form`, and read `form.values.x` and `form.errors.x`. Hide every secret field.
- Give a `PATCH` body `axa::extract::Patch<T>` fields marked `#[serde(default)]`, so a
  field left out (`Missing`) is not taken for one set to `null` (`Null`), and change the
  stored value with `apply`.
- A violated unique or foreign key constraint answers `409`, so a handler need not map
  it unless it means something else.

## Connections

Postgres and MySQL sqlx migrations take a connection out of the pool and close
it when the operation ends, including after errors. Allow room for that connection.
Request errors keep their request id and route even at warning and error levels.

The server speaks HTTP/1 alone, and expects TLS to end in front of it. Keep
`KEEP_ALIVE_TIMEOUT_SECONDS`, 75 by default, above any load balancer's idle timeout, and
`MAX_CONNECTIONS`, 10,000 by default, twice over with `INTERNAL_PORT`, under the process's
open-file limit. A client that
stops reading a response is dropped after `SEND_STALL_TIMEOUT_SECONDS`, 60 by default.

## Jobs

- `ReportWorker::perform_later(&ctx, args)` follows `WORKER_MODE`.
- A tenant's job carries its tenant: queue it with
  `ReportWorker::perform_later_for(&ctx, tenant.as_str(), args)`, and implement
  `perform_for(&self, tenant: Option<String>, args)` to open that tenant's transaction.
  A worker without `perform_for` refuses a job with a tenant. On the engines directly,
  `NewJob::tenant(id)` and `Queue::handle_with_tenant`.
- **Nothing runs jobs by itself.** A service needs `start --all` or a separate
  `start --worker`. The stock template refuses both modes and the `--server-and-worker`
  alias until you wire in a queue. A panic in a queue loop cancels sibling loops and fails the server. A running job's shutdown timeout starts at the stop
  signal, even while HTTP drains. Call `queue::warn_if_unserved` (or `queue::warn_if_unserved_for` when
  `AppContext<D>` names its own pool type) at boot so a forgotten worker shows up.
- A job gets one attempt by default, because a retry repeats its work. Raise
  `max_attempts` only for jobs written to be repeated. Retries back off with jitter. A job
  told when to come back, such as by a `429`'s `Retry-After`, returns
  `Err(axa::Error::RetryAfter(axa::queue::RetryAfter::new(delay, reason)?))`, where a delay
  under a second or over an hour is an error.
- `queue::job::<W, _>(&args)?.unique(key)` queues a job only if none of its type, tenant,
  and key is queued or running, and answers the id of the one there. The key is a code
  kept on the row, such as `sync:42`.
- Use `queue::enqueue_on` to queue on the caller's sqlx transaction, so the job and its
  record commit together. `Queue::enqueue` uses its own connection, which can leave a
  job for a record that rolled back.
- Queue arguments are stored in plain text, so never put a secret in them.
- `Queue::connect` runs DDL at boot. Where a service's role may not, run
  `queue::SETUP_STATEMENTS` in a migration and call `Queue::connect_existing`.
- From 0.31, check migrated Postgres and SQLite queues for
  extra unique indexes that retain completed keys. A queue can replace a schedule
  on first sync or once the stored definition has gone unseen for `stale_minutes`.
  Stop old versions before changing the cadence. If the database skips a
  replacement, the next tick can try again immediately.
- `QueueOptions::workers` is how many jobs a process runs at once. `queue.limit::<_, W>(n)`
  holds one job type below that, per process, not across replicas.
- With `BackgroundAsync`, a timeout starts after the delay. Errors and panics
  appear under the job id in the log. Use the queue if work must survive a restart.
- A job has **no time limit unless its worker sets `timeout`**. Delay with `perform_in`,
  or build a job with `queue::job::<W, _>(&args)?` and `run_at`, `priority`, `timeout`.
  Every time the queue takes or gives, in `run_at`, `first_at`, `JobInfo`, `ScheduleInfo`,
  and `Act`, is `queue::Timestamp`, re-exported `jiff::Timestamp`, in UTC. Axa brings in
  no `chrono`: a service that reads sqlx columns as `chrono` types enables sqlx's
  `chrono` feature itself.
- Keep the id `perform_later` returns to call `queue.job`, `queue::cancel`, or
  `queue::retry`. Expose them only behind the service's own authorisation, and never
  send a job's error text to a client.
- For atomic batches use `queue.enqueue_all(&jobs)`, or pass a transaction
  opened through sqlx to `queue::enqueue_all_on`. An insert on a bare
  connection can commit before another fails.
- **A person's act is a record.** `queue::cancel(&mut tx, &id, by, reason)` and
  `queue::retry(&mut tx, &id, by, reason)` take the caller's transaction, and append the
  act to the insert-only `axa_job_acts`. Write the service's audit row on the same
  transaction. `by` and `reason` are codes of at most 200 characters with no line
  breaks. `queue.acts(&id)` reads them, after the job's row is gone too.
  Give the caller read access to both `axa_queue` and `axa_job_acts`.
  The queue checks the stored job and act together. A skipped change or
  mismatch returns an error and rolls back both writes to a savepoint.
  An occupied job key still returns `false` on retry.
- A handler runs only for a job that entered `running`. The worker retries
  skipped result and review writes without repeating the handler.
- The worker checks the stored heartbeat time on the same running attempt.
  It retries skipped heartbeats and stops the handler before stale recovery
  if it cannot confirm a renewal.
- A job lost with its worker, by a crash or a forced stop, waits in `needs_review`.
  Return `true` from `BackgroundWorker::safe_to_repeat`, or call
  `NewJob::safe_to_repeat`, only for work that may be done again, even while the lost
  run still goes on. Such a job is queued again while it has attempts left.
  `max_attempts` alone does not rerun a lost job. Stale recovery and schedule
  archiving verify each stored transition after triggers run and roll back
  unapplied writes so a later pass can retry them.
- A job in **`needs_review`** was lost, or lost its claim and was stopped, so it may have
  run in part or twice. Nothing retries it: check what it did, then call `queue::retry`,
  which is kept as `released`. Watch `counts().needs_review`.
- **Schedules** are `queue.every::<_, W>("name", interval, &args)?`, or
  `queue.cron::<_, W>("name", "0 2 * * *", &args)?` in UTC, in code, never config.
  Each due time is queued once across replicas, missed times come to one job, and a time
  is skipped while the last job runs. A tick rolls its job back if the schedule
  fails to advance. Schedule the `axa-idempotency-key` sweep this way. A
  schedule removed from code is archived, and returns if put back. A bounded cron pattern
  whose final time has run commits that job and sets `ScheduleInfo::ended_at`, reactivating
  if its pattern or interval changes.

## Idempotency keys

With the `idempotency` feature, a retried write gets its first answer back instead of
running twice, once a service mounts the layer.

```rust
# use std::sync::Arc;
# use axa::{idempotency::{Idempotency, idempotent}, paseto::{self, Allowed}};
# use axum::middleware::from_fn_with_state;
# async fn example(
#     pool: sqlx::PgPool,
#     ctx: axa::AppContext,
#     routes: axa::routes::AppRoutes,
#     guard: Arc<paseto::Guard>,
# ) -> axa::Result<axum::Router> {
let keys = Idempotency::new(pool, |request| {
    request.extensions().get::<Allowed>().map(|allowed| allowed.claims.sub.clone())
});
keys.check().await?;

let router = routes
    .into_router(ctx.clone())
    .layer(from_fn_with_state(keys, idempotent))
    .layer(from_fn_with_state(guard, paseto::middleware));
let app = axa::middleware::apply(router, &ctx.config.http)?;
# Ok(app)
# }
```

Get these right, because each fails quietly or later:

- **The order is the point.** The layer goes inside `apply`, so that it stores the plain
  body, and inside the guards, so that a replay reaches only a caller they let through.
  Do not use `into_app`, which applies the stack before your layers.
- **The caller comes from the service.** The closure reads what authentication left on
  the request. `None` refuses the request with a `401`. Returning one text for all
  anonymous callers makes them share answers.
- **Run `SETUP_STATEMENTS` in a migration**, and call `check` at boot.
- **Call `sweep` on a schedule. This is required.** Nothing runs by itself, and an expired
  answer stays on disk until then. It can hold personal data, so add `axa_idempotency` to
  your record of personal data and retention list.
- **`forget_caller` erases by who asked**, not by whose data an answer holds. An answer to
  staff about a patient stays until it expires, so a privacy notice must allow for
  erasure taking up to `ttl`.
- **`required` refuses a write with no key**, with a `400`. A key is optional otherwise.
- **A `4xx` or `5xx` frees the key**, and a retry runs again. Any other answer that
  cannot be kept (a stream, an answer over 1 MiB, one a handler compressed) gets the
  retry a `409`, because the write ran. Only a `2xx` or `3xx` is replayed.
- A lock wait precedes the new lease. On `503 idempotency_unavailable`,
  retry with the same key, including after a slow claim commit.
- **A lost run holds its key for the whole `ttl`**, 24 hours by default. A crash, a
  hang-up, a panic, or a timeout may have done the work, so a retry gets a `409`
  `idempotency_in_progress` until then, and never runs the write twice. Its
  `Retry-After` grows with how long the first has run, up to the end of its lease. Tell clients to
  use a new key once they have checked the write did not happen.
- **`rerun_abandoned_after(lease)` lets the write run again** once a run has not
  reported in for `lease`. Pass it only for a handler that is safe to run twice. It
  returns a `ConfigError` at boot under 60 ms or over the `ttl`. `lease` is gone, so a service that set
  it must choose again.
- **A crash after the handler commits leaves no answer**, as the answer is stored
  separately. A handler that must never repeat also needs a unique constraint. A `202`
  for a job replays even after the job fails, unless the service calls `forget`.

[Where the idempotency layer goes](https://github.com/publicprojects-io/axa/blob/main/help/idempotency-keys/index.md)
has the whole of this.

## Outbox

Use the outbox, not a broker call after the commit, whenever an event must not be lost.
The [guide](../../help/transactional-outbox/index.md) has the whole of it. `axa-transactional-outbox`
0.2 keeps a record: events and attempts are only ever inserted, and triggers refuse
every change.

- `outbox::write(&mut transaction, &event)` takes a transaction, never a pool, and
  `write_seaorm` takes SeaORM's. Change the record first: its row lock is what keeps one
  key's events in commit order. A payload over 64 KiB fails the write. For other limits,
  denied fields, or sealing, build one `outbox::Writer` at boot and call its `write`.
- **Nothing relays by itself.** Spawn `Outbox::run(decide, publish, record, stopped)` in
  `main.rs`, and stop it after `server::run` returns. The broker client stays in the
  service. With no rule or no audit, pass `decide::deliver_all` or `record::nothing`.
- `decide` runs in the claim's transaction and answers `Decision::Deliver`,
  `Decision::refuse("code")`, which is final, or `Decision::Hold`, which charges nothing.
  `record` runs in each outcome's transaction, so write the audit row there.
  The relay starts `hold_interval` when it writes a hold or delay after the
  callback. For a rejection or outage, `retry_backoff` starts after the
  relay locks the working row.
- Answer `Ok` only once the broker has acknowledged. A publisher that logs, or a send that
  only queues locally, records deliveries nobody received.
- Say which failure it was, with a short code, never the broker's text:
  `Failure::unavailable("broker_down")` charges nothing and waits, and
  `Failure::rejected("code")` charges this event, which ends as `failed` after
  `max_attempts`.
- For a tenant's event, `Event::new(...).for_tenant(tenant.as_str())`. The relay gets it
  as `Claimed::tenant`, to route by, and order is kept per tenant, topic, and key.
- Delivery is at least once, so a consumer must dedupe on `event_id`:
  `outbox::inbox::seen(&mut transaction, event_id)` in the consumer's transaction.
  Allow the consumer to read `axa_inbox.event_id`. On error roll back and retry
  without acknowledging the event.
- For a custom relay loop keep the claiming `Outbox` or a clone for publishing,
  heartbeats and outcomes. A new `Outbox::connect` or `connect_existing`
  call creates a different relay. Roll back
  the transaction if any outcome fails, including a skipped write.
  `heartbeat` counts distinct leases that took the new time. Shutdown while
  waiting for the publishing mark returns that event without sending it.
- Relay logs use SQLSTATE or a fixed category for errors. Read `attempt.reason`
  in the audit callback when needed. Debug output omits it because it can
  quote the event.
- Watch `Outbox::stats`: `failed` and `tampered` need a person, and `held` with
  `oldest_held` shows a forgotten hold. Put a failed event back with
  `outbox::release(&mut transaction, event_id, by, reason)`.
- Nothing is swept. Erase a payload with `outbox::erase(&mut transaction, event_id, by,
  reason)`, which keeps who and why. Dropping the operation between writes
  rolls the erasure back. On `Refused::InFlight`, retry that event later.
  On Postgres `40001`, restart the transaction with a fresh snapshot.
  A relay loop of your own calls
  `Outbox::publishing` before each publish, and publishes only on `true`. Prefer an id
  to a snapshot, and never put a secret in a payload.
- Setup checks the triggers that update `axa_outbox_owed` after each event
  or attempt. A skipped change to the working row aborts the write.
  `connect_existing` refuses an attempt trigger that checks only a row count
  and a hold guard that counts from the start of the transaction.
- Stop old relays and rerun the outbox setup in one transaction, including
  on a database set up by 0.6.0. Older setup then fails with `42P13` before it
  can replace the versioned lease and hold guards. The built-in relay reports
  in throughout settlement. A custom relay must keep doing this itself.
- `Outbox::connect` runs DDL at boot. Where a service's role may not, run
  `outbox::SETUP_STATEMENTS` in a migration and call `Outbox::connect_existing`, which
  refuses to start without the triggers. `axa_outbox_owed` is derived working state:
  never edit it, and if it is ever wrong, run `outbox::REBUILD_OWED_STATEMENTS`.

## Authentication

For browser sessions, use `axa::session::layer` and call `sign_in` when the user
signs in, in the handler's own task. Only that request gets the new identifier. A
process runs the requests of a stored session that is not signed in one at a time,
so keep their handlers short, and do not call the same service with the same cookie
from one. To change who is signed in, sign out first, in a request of its own. Keep session cookie handling
in the layer. Finish the request after `sign_out` and use a separate request to sign
in again. Schedule `store.cleanup().await` for each database store and retry failures
if expired rows must be removed on a schedule.

`axa-keycloak-auth` and `axa-paseto-auth` both give a `Guard`, a `middleware`, and an `AuthUser`
extractor over ABAC policy. Every path is protected unless it is listed as public, and
enforcement is on unless a service turns it off. Refused callers learn nothing about
why: a `401` says `invalid token` and a `403` says `forbidden`, with the reason in the
log, so do not match on any other text. Each refusal writes one `auth_refused` line at
`warn`, with the status, action, and client address, and it never holds the token or
email. It replaces `paseto_forbidden` and `keycloak_forbidden`, so update any alert that
watches for those.

Both refuse a decision with an obligation the service has not declared, so a rule that
asks for `"audit"` is a `403` until the service declares it with `Guard::honouring`.
The `Allowed` extractor gives a handler the decision.

For a service many tenants share, take `Tenant` as a handler argument. It reads the one
value of the token's `tenant` attribute, or the one `GuardConfig::tenant_attribute`
names, from a caller the guard verified and allowed, and refuses anything else before the
handler runs: `401` with no verified caller, and `403` code `no_tenant` for no tenant, two,
or one that is not a lower-case DNS label. Never take a tenant from a header, a path, a
host, or a body. Bind `tenant.as_str()` in every query. For row-level security as a
second fence, open the request's transaction with
`axa_postgres_sqlx::begin_with(pool, &[("app.tenant", tenant.as_str())])` (or
`begin_with_role(pool, "app_tenant", &[("app.tenant", tenant.as_str())])` when the pool
connects as an owner/migrator role and drops privileges per transaction via
`SET LOCAL ROLE`, which from Postgres 16 needs a membership granted with the `SET`
option), or the same functions in `axa_postgres_seaorm` or `axa_postgres_toasty`, or call
`axa_postgres_diesel::set_local` / `set_local_with_role` first inside a Diesel transaction, run every query on it, and connect as (or assume) a role that is not a superuser and has no `BYPASSRLS`. Call
`axa::db::require_row_security(&pool, &["todos"], &environment).await?` (or
`require_row_security_for_role(&pool, "app_tenant", &["todos"], &environment).await?`) at boot, after
migrating, naming every table a policy guards: production refuses to start when a
policy could not apply. See `examples/multi-tenant`. MySQL and SQLite have no row-level
security, so there the tenant in every query is the only fence. Cache a tenant's answers only
through `cache.for_tenant(tenant.as_str())?`, made per request, never under a key you
build yourself. Limit each tenant apart with `ratelimit::by_key` on a key of
`(Tenant::from_extensions(request.extensions()).ok()?, class)`, layered inside the guard,
where the tenant is known. Set `HTTP_LOG_TENANT=true` to put the tenant on every log line
of a request; never put a tenant in a metrics label. To refuse a suspended tenant whose
tokens have not expired, layer `refuse_suspended` inside the guard with a
`SuspendedCheck::new(|tenant| ...)` that answers from memory, such as a set the service
keeps fresh; it answers `403`, code `tenant_suspended`. Prove the fences with `axa_test::isolation::assert_hidden`: create a
resource as one tenant, then probe its read, change, and delete routes, and the list, as
another, which must answer `404` and show nothing. With `axa-test`'s `paseto` feature, mint each
tenant's token with `TestKeys::new().token(issuer, audience).attr("tenant", ["acme"])`,
and build the test guard's verifier from `TestKeys::new().verifier(issuer, audience)`. With Keycloak, map a realm role to the tenant
in the role map, as `"acme-member": { "tenant": ["acme"] }`.

To accept both PASETO service tokens and OIDC JWT access tokens under one policy,
obligations, and `Tenant` extractor, enable `paseto` and `oidc`, load optional OIDC
settings with `axa::oidc::OidcSettings::from_env("APP")?`, build
`OidcVerifier::discover(settings).await?`, and register it on `axa::paseto::Guard` with
`guard.with_verifier(oidc_verifier)`. Set `APP_OIDC_AUDIENCES` to a name for the API that
the provider adds to access tokens only, never the id of a client that signs users in:
`verify` refuses a token that says it is an ID, refresh, or logout token, but not every
provider marks its ID tokens. Once a registered verifier's `matches` returns
`true` (by unverified JWT `iss` routing), any verification failure returns `401`
immediately with zero fallthrough. Decoded JWKS keys stay behind a non-blocking `RwLock`
while unknown-`kid` refetches coalesce behind a cooldown-gated refresh lock, as does the
refetch for a token with no `kid` that the one cached key refuses. A fetched key
set with no usable key is refused, at boot by `discover`, and afterwards the last good keys
stay in use. For PASETO
key sets loaded from `_PASETO_KEYS_FILE` or a remote HTTPS endpoint with rotation
polling, enable `paseto-key-fetch` and use `KeySetSource::from_env`, `load_verifier`,
and `spawn_key_refresh(verifier, source, shutdown_rx)`.

## Tamper-evident audit log

With `audit-log` (`axa::audit_log`), append per-scope SHA-256 hash-chained (and
optionally HKDF/HMAC-SHA256-keyed) audit rows inside the caller's Postgres transaction:

- Run `audit_log.setup(&pool).await?` as the table's owner, at boot or in migrations. It
  acquires a transaction-local advisory lock and installs append-only `BEFORE UPDATE OR
  DELETE` and `BEFORE TRUNCATE` triggers, on even under
  `session_replication_role = replica` (`CREATE OR REPLACE TRIGGER`,
  `SET search_path = pg_catalog`), with zero unguarded window during rolling deploys.
- Load optional active and retired MAC keys from `{PREFIX}_AUDIT_MAC_KEY` / `_FILE`,
  `_AUDIT_MAC_KEY_ID`, and `_AUDIT_MAC_RETIRED_KEYS` / `_FILE` with
  `MacKeyRing::from_lookup("APP", "orders-service", |name| std::env::var(name).ok())?`.
  It gives `None` when no key is set, so attach a ring with
  `AuditLog::new().with_mac_keys(ring)` when there is one. Keep MAC keys outside
  Postgres.
- Call `audit_log.append(&mut *tx, &NewEntry { scope: tenant.as_str(), ... }).await?`
  before `tx.commit().await?` so the domain change and its chained audit record commit
  together. `AuditError` converts into `axa::Error` via `?`, preserving `503` with
  `Retry-After` on database outages (as do `SecretError`, `OidcError`, and
  `KeyLoadError`).
- With a ring attached, a report is `verified` only if every row carries a MAC the ring
  checks. For a log that has rows from before its first key, attach
  `.with_macs_required_from(seq)`, the first signed sequence number of the scope being
  verified, taken from a record kept outside Postgres. Keep retired keys in the ring, or
  the rows they signed stop verifying.
- Publish periodic `ChainHead` checkpoints to an external witness (for example via
  `axa::outbox`). Verify an entire scope in constant memory with
  `audit_log.verify_scope(&mut conn, scope, Some(&checkpoint)).await?`, or verify only
  new entries since a witnessed anchor in `O(delta)` time with
  `audit_log.verify_since(&mut conn, &anchor, Some(&latest_checkpoint)).await?`.

With `axa-keycloak-auth`:

- Every token must carry a configured audience. Keycloak adds a client to `aud` only
  through an audience mapper, so a client without one gets a `401`.
- ID tokens, refresh tokens, and tokens dated in the future are refused.
- Roles grant nothing unless `role_map` names them, so a realm with no role map yields
  read-only callers under the default policy.
- Until discovery succeeds every token is refused, and the service still boots. Use
  `KeycloakVerifier::ready` for `/_health/ready`.

For machine clients, issue API tokens with `axa::api_tokens::issue(&prefix)`: show
`token()` once, and keep only `id()`, `hash()`, scopes, and an expiry in your own table.
Verify with `parse_bearer`, a lookup by id, and `Record::verify`, and answer every
refusal with the same `401`.

For an admin page or tool rather than a user, guard the router with
`axa::operator::protect(router, &Operator::bearer(token)?)`, the token from a secret
store, at least 32 bytes. It compares in constant time and answers `401` otherwise.

With `axa-paseto-auth` 0.3 and later, `parse_bool` returns `Option<bool>`. `None` is a word it does not
know, so refuse to start on it, because a typo read as off could turn enforcement off.

## Testing

With `axa-test` as a dev-dependency, implement `TestApp` to say how a service boots for tests. It
is the one trait Axa asks a service to implement, and it exists only for tests.

```rust,ignore
use axa_test::prelude::*;

#[tokio::test]
async fn health_answers() {
    request::<App, _, _>(|server, _ctx| async move {
        assert_eq!(server.get("/_health/live").await.status_code(), 200);
    })
    .await;
}
```

To boot with settings of the test's own rather than the process environment, implement
`TestApp::boot_test_with(lookup)`, reading them with `Config::from_lookup`, and call
`request_with::<App, _, _>(&[("HTTP_COMPRESSION", "false")], |server, ctx| ...)`: no
`set_var`, and no tests run one at a time. A test whose service reads state once per
process, such as a `OnceLock`, starts with `axa_test::own_process!();` and runs alone in a
fresh process. Every `axa-test` boot installs aws-lc-rs as the rustls provider first, so a
client built with reqwest's `rustls-no-provider` works in a test; a test that builds one
without booting calls `axa::tls::install_provider()`. Since 0.21.

For a test that needs Postgres, `axa-test`'s `postgres-sqlx` feature gives
`TestDatabase::new(&MIGRATOR).await?`: a database of the test's own, cloned from a
template migrated once, on the server `AXA_TEST_DB_URL` names. Use `db.pool`, and end
with `db.close().await`; a guard dropped without it is cleaned up, but later.

Check logs with `let logs = axa_test::logs::capture();`, and that a secret was never
logged with `logs.assert_absent(token)`. For mail, give the service `memory:` as its mail
URL, keep the `Mailer` in `ctx.shared_store`, and read what it sent with `axa-test`'s
`mail` feature: `axa_test::mail::outbox(&ctx.shared_store).take()`. With the `openapi`
feature, `axa_test::openapi::Conformance::new(document).assert(&response)` fails a test
whose response status, content type, or JSON body the OpenAPI 3.1 document does not
allow.

Use `AppRoutes::mounted` for a route census: it lists every route as `(method, full
path)`, without booting anything.

When a workspace turns on more than one database feature (for example `postgres-sqlx`
and `mysql-sqlx`) and a service pins an explicit pool `AppContext<D>`, implement
`TestApp<D>`, `Task<D>`, `Tasks::<D>::with_db()`, and `BackgroundWorker<A, D>`, register
workers with `Queue::register_for`, limit and schedule them with
`Queue::{limit_for, every_for, cron_for}`, queue with `queue::{job_for, enqueue_on_for}`, and drive tests
with `axa_test::{boot_test_for, boot_test_with_for, request_for, request_with_for}`.

## Outbound requests and webhooks

- Fetch a URL that a caller, a tenant, or a webhook subscriber chose only with
  `axa::http_client::Client`, built with `https_only(true)` in production. It refuses
  private, loopback, and metadata addresses in the URL, after its own DNS lookup, and on
  every redirect. Read the body with `bytes_limited`. Never reach such a URL with a
  plain `reqwest::Client`, which goes wherever it is pointed.
- Sign a webhook with `axa::webhooks::Signer` and send its headers, with the same id on
  every retry. Verify one by taking `Verified` in the handler, with the `Verifier`
  put in `ctx.shared_store` or the service's own state. Record each delivery id with
  the change and keep it for the sender's retry period plus the timestamp tolerance.
  A retry can carry a new timestamp.

## Observability

- Several `SlowSpans` layers can set independent thresholds. Nested entries
  count as busy once until the last exit.
- A failed SMTP readiness probe can return `axa_mail::Error::Noop` when the
  transport gives no reply code. Retry the probe. An invalid TLS handshake
  or certificate makes `Error::is_transient()` return `false` even if the
  transport reports a connection error.
- For login lockout, audit `first_refusal` on the first 429. Concurrent 401s
  remain allowed. Shared client keys retain little-endian counts on upgrade.
  Schedule upgrades from older big-endian builds at a window boundary.
- `logger::init` writes logs. `logger::init_with` adds layers beside them, which is how
  `axa-opentelemetry` joins in.
- `axa-opentelemetry` exports nothing until `OTLP_ENDPOINT` is set, and refuses plain
  `http` to a remote collector unless `OTLP_ALLOW_INSECURE` is set. A log event inside
  a span travels with that span, so treat the collector as you treat the logs.
- Use `axa_tracing::Redacted` for a field that must not reach a log.
- `open` counts upgraded connections, such as WebSockets, while their sockets are
  open. Shutdown waits for them too, up to `SHUTDOWN_TIMEOUT_SECONDS`, so a
  long-lived socket waits on `server::Shutdown` and ends itself.
- Read `axa::server::connection_stats()` or register live pull-based Prometheus
  collectors with `axa::server::register_prometheus_metrics(&registry)` and
  `axa::db::register_prometheus_metrics(&registry, "primary", ctx.db.clone())`, giving each
  pool its own name for the `pool` label (no pool wrapper or background polling tasks).
- Pass subcrate redacted summaries (`redacted_settings` on `OidcSettings`,
  `KeySetSource`, `MacKeyRing`, `axa::mail::Mailer`, `axa::opentelemetry::Config`,
  `axa::redis::CacheConfig`, and `axa::storage::Storage`) into
  `axa::cli::check_with_extra` so `service check` prints one complete, redacted
  effective configuration table before deployment. A secret-shaped name hides its row,
  apart from the summaries' public ones (token issuer and audience, key URL, key id and
  counts), so do not end a secret setting of your own with one of those names.
- When using `axa::oidc::OidcVerifier`, spawn `verifier.spawn_refresh(interval, shutdown)`
  so JWKS rotations warm the cache proactively respecting `Cache-Control: max-age`. Spawn
  it: verification alone fetches again only for a `kid` it does not hold, so a key the
  provider withdraws stays trusted until the next fetch. A longer `max-age`, up to 24
  hours, delays that fetch past `interval`.
- `axa::paseto` re-exports `authentication_verifier` and `axa::oidc` re-exports
  `jsonwebtoken`, so services do not need duplicate direct dependencies to build
  policies, verifiers, or offline test `JwkSet`s.
- `axa::db::require_row_security` and `require_row_security_for_role` automatically run
  `verify_transaction_locals` across all four Postgres adapters, failing closed at boot
  if a connection pooler is configured in statement mode (`pool_mode = statement`).

## What Axa will not add

Route macros, a generic CRUD controller, a dependency-injection container, a plugin
system, a configuration language, and a database abstraction are out on purpose. Write
these in the service, in plain Rust, rather than looking for an Axa feature. Domain
logic, handlers, models, and SQL stay in each service.
