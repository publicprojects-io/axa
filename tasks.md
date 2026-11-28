# Tasks

The work in [`plan.md`](plan.md), in its three stages. Each task follows the spec's rule: one
change carries the spec edit, the code edit, and the test. **Effort** is S, M, or L. **New
dependency** names a crate to raise first (P-6). **Sources** are the studies in
[`spec/compare/`](spec/compare/index.md) that point to it.

## Worldwide production readiness

Review of 0.20.1 on 18 November 2026. T-60 is open.
Each uses an existing Axa interface or maintainer tool.

| Id | Status | Effort | Work and acceptance criteria |
|---|---|---|---|
| T-55 | Fixed, unreleased | S | Complete the Unicode `Bidi_Control` set in the filename cleaner shared by uploads and downloads. The FMT-6 regression checks every member in an Arabic filename and retains its letters, digits and extension. |
| T-56 | Implemented in CI | S | Run the three service-backed tests for shared rate limits (RAT-17 and RAT-18) against disposable Postgres and Redis. The dedicated step enables both features and runs the tests serially because they reset shared state. |
| T-57 | Implemented | S | The MYQ-5 integration test checks the actual session offsets on two pools, enqueues at `+05:45`, and reads and claims at `-03:30`. The worker sees the exact UTC due time including microseconds, completes the due job and leaves the future job queued. |
| T-58 | Implemented in CI | M | Against a disposable S3-compatible endpoint, run the STO-3 round trip with a unique prefix. PUT through a presigned URL, read the bytes through Axa, then GET through a presigned URL and compare bytes. Clean up the objects and run in a CI job with an isolated bucket and test credentials. |
| T-59 | Implemented | S | Run `bin/test-benchmarks` against `benchmarks/Cargo.toml`. Accept a report only if middleware, primitives and SQLite produced measurements. Record the revision, Rust version, host and optional database backends. An empty stream or failed runner must exit nonzero and preserve the previous report. |
| T-60 | Open, gated on the driver | M | Retire the tracked SQLite advisory exception before releasing the held adapters. Confirm the resolved SQLite bindings include the fix, remove the exception from both audit configurations, and pass the SQLite queue and adapter suites plus `cargo audit` and `cargo deny --all-features check advisories`. See the [existing exception](.cargo/audit.toml). |

## From the consuming services, week of 16 November 2026

What `project-portfolio-management`, `contact-relationship-management`, and
`workforce-planning-management` changed this week, read for what belongs in Axa. T-61 to
T-71 are done.

| Id | Status | Effort | Work and acceptance criteria |
|---|---|---|---|
| T-61 | Fixed, unreleased | S | `axa-redis-cache`: a Redis that is down at boot does not stop the service. `Cache::connect` builds without reaching Redis, so each call fails within `timeout` until Redis answers, and `ping` says so for readiness. |
| T-62 | Fixed, unreleased | S | Require `authentication-verifier` 0.9.4, so neither 0.9.0 and 0.9.1, before the audience check, nor 0.9.3, which panics on every key fetch, can resolve. |
| T-63 | Done, unreleased | S | One public, idempotent `axa::tls::install_provider()`, which installs ring, called before `axa` opens a connection and by `axa-test` before a test boots. `deny.toml` bans `aws-lc-rs` and `aws-lc-sys`, so a second provider cannot arrive unseen. |
| T-64 | Done, unreleased | M | Tests that need no process environment: `TestApp::boot_test_with(lookup)` and `axa_test::request_with`; `cli::check_with` and `cli::health_with` take their inputs, and the logger keeps reading `RUST_LOG`, as a process-wide subscriber should; `axa_test::own_process!` runs one test in a process of its own, for state read once. |
| T-65 | Done, unreleased | S | A setting that Axa renamed or retired is refused in production and warned about elsewhere, naming its replacement, as `check` reports it. |
| T-66 | Done, unreleased | S | `axa-mail`: `Error::is_transient` tells a failure worth retrying from one that is not, and `address_is_safe` refuses an address with a line break, separator, or space. |
| T-67 | Done, unreleased | S | `Http::cross_site_paths` takes a prefix ending `/*`, such as `/forms/*`, as well as an exact path. |
| T-68 | Done, unreleased | S | `axa::error::Problems` gathers field errors, each with a JSON Pointer and a fixed detail, and answers them as one `422`. `axa::extract::SafeInt` refuses an integer a JSON client cannot hold exactly. |
| T-69 | Done, unreleased | S | `axa-keycloak-auth`: `ReloadablePolicy::watch_file` reloads the ABAC policy when its file changes, and keeps the last good one when the new one does not parse. |
| T-70 | Done | S | CI: every job has `timeout-minutes`; every crate takes `rust-version` from the workspace, which `bin/make-ci-minimum-supported-rust-version` checks with CI's versions; a coverage job fails when a section of `tarpaulin.toml` measures under 52% of lines, from 54% for `axa` alone with no database server. |
| T-71 | Done | S | `bin/mutants-diff` runs `cargo mutants --in-diff` on a branch's changed lines, with paths from the workspace root, fails when the diff matched no mutant, and makes its output directory first. |

Wait for a second consumer (P-2), or a new dependency, before: a deployment id checked at
boot against the database, `security.txt`, a periodic sweep runner with `run_once`, a fan-out
outbox sink, jiff timestamp types for sqlx, a ring backend for jsonwebtoken 10, and a
tamper-evident audit log.

## Stage 1: close the holes, with no new dependency

Done in Axa 0.11.0 (#23). T-7 needed no `no_store` helper of its own: neither auth crate
issues a token, and a response that sets a cookie is marked `no-store` automatically. T-4
made `http-body-util` a direct dependency, which every build already had, and changed
`middleware::body_limit` to wrap a route.

| Id | Task | Where | Effort | Breaking | Sources |
|---|---|---|---|---|---|
| T-1 | Send `WWW-Authenticate: Bearer` on every `401`, with `error="invalid_token"` where RFC 6750 says, and no more detail than the `401` already gives | `axa-keycloak-auth`, `axa-paseto-auth` | S | No | actix-web |
| T-2 | `/_health/ready` answers `503`, code `shutting_down`, from the moment shutdown begins, so a draining pod leaves the Service before connections close. Liveness stays `200` | `src/health.rs`, `src/server.rs`, `spec/health` | S | Yes | tuwunel |
| T-3 | A shutdown signal a handler can wait on, such as `axa::server::Shutdown`, so a WebSocket or server-sent events stream ends itself rather than at `SHUTDOWN_TIMEOUT_SECONDS` | `src/server.rs` | S | No | actix-web, Rocket, tuwunel |
| T-4 | Bind the body limit on a streamed `Body` too, with `tower_http::limit::RequestBodyLimitLayer` beside `DefaultBodyLimit`, and keep `middleware::body_limit` raising both on one route | `src/middleware.rs` | S | No | Sentry Relay |
| T-5 | Answer `503` with `Retry-After` and code `unavailable` for a pool timeout, a closed connection, and a read-only database (SQLSTATE `25006`), from all four database crates | `src/error.rs`, database crates | S | Yes | crates.io, Rocket |
| T-6 | Add `permissions-policy` (a deny-list default, overridden by `HTTP_PERMISSIONS_POLICY`), `cross-origin-opener-policy: same-origin`, and `cross-origin-resource-policy: same-origin` to the security headers, each left alone when a handler sets its own | `src/middleware.rs` | S | Yes | Kanidm, Rocket |
| T-7 | `cache-control: no-store` on a response that sets a cookie, unless a handler set its own, and a `middleware::no_store` for credential routes. The auth and session crates use it on what they issue | `src/middleware.rs`, auth and session crates | S | Yes | Kanidm |
| T-8 | Compression skips a response that sets a cookie or is `no-store`, against BREACH | `src/middleware.rs` | S | No | Kanidm |
| T-9 | Mark `authorization`, `cookie`, `set-cookie`, and `proxy-authorization` sensitive in the standard stack, with `SetSensitiveHeadersLayer` | `src/middleware.rs` | S | No | Poem |
| T-10 | Request metrics in `axa-prometheus-metrics`: a layer recording a duration histogram and count by method, status class, and route template, with one `unmatched` label for no route | `axa-prometheus-metrics` | S | No | Atuin, Poem, Sentry Relay |

## Stage 2: capabilities with a clear safety case

T-13 is done, in 0.13.0. An origin CORS lists passes the guard, and the per-route opt-out
is `Http::cross_site_paths`, matched exactly, as a route layer runs too late to stop a
handler that the guard, outside routing, has already let through.

T-15 is done, in 0.13.0, as `format::download`, `format::content_disposition`, and
`format::clean_file_name`, which T-14 can use for an upload's name.

T-43 is done, in 0.13.0, as `Tenant` in both auth crates, and `examples/multi-tenant`
uses it.

T-45 is done, in 0.13.0, with any Postgres database feature, as
`axa::db::require_row_security`.

T-47 is done, in 0.13.0, as `Cache::for_tenant` in `axa-redis-cache`.

T-46 is done, in 0.13.0: `axa_test::isolation::assert_hidden`, and
`axa_test::paseto::TestKeys` behind the `paseto` feature.

T-44 is done, in 0.13.0, in all four Postgres crates: `begin_with` for sqlx, SeaORM, and
Toasty, and `set_local` inside a Diesel transaction, whose transactions are closures.
MySQL and SQLite have no row-level security, so their crates have no T-44 or T-45.

T-17 is done, in 0.13.0, for the four Postgres crates, and in 0.14.0 for the four
MySQL crates too: `max_execution_time`, which stops only a read-only `SELECT`, and
`transaction_read_only`, in one `SET SESSION` on each connection (MYX-15, MYO-13,
MYD-12, MYT-10). MySQL has no application name a session can set, and none of its
drivers here sends the `program_name` connection attribute, so `DB_APPLICATION_NAME`
reaches Postgres alone.

T-19 is done, in 0.13.0, as `Checks::migrations`, `Checks::migrated`, and
`server::run_once_migrated`, for any database, as the service passes its crate's
`pending`.

T-11 is done, in 0.13.0, as `axa-http-client`, the `http-client` feature, with its
threat model in spec section 4.23.

T-12 is done, in 0.13.0, as `axa-webhooks`, the `webhooks` feature.

T-16 is done, in 0.13.0, for `axa-postgres-sqlx`, as a database per test cloned from
a template database rather than a schema per test: Postgres copies a database whole,
and cannot copy a schema.

T-14 is done, in 0.13.0, as `axa::upload` behind the `upload` feature, with
`tempfile`.

T-22 is done, in 0.13.0, as a `pointer` in the problem's `errors` for a `422` JSON
body (ERR-15), for Axa's `Json` and Axum's alike.

T-21 is done, in 0.13.0, as `config::Settings`, with `_FILE` secrets for a service's
own settings and for `DB_URL`.

T-18 is done, in 0.13.0, as `note_stale_plan` and a `before_acquire` hook in every pool
`axa_postgres_sqlx::connect` opens, and in 0.14.0 in the other three Postgres crates:
SeaORM's sqlx `before_acquire`, a deadpool `pre_recycle` hook for Diesel, and, as
Toasty's pool has no such hook, a driver whose connections report themselves invalid
(SOR-7, DSL-8, TOA-6). `axa::Error` records each (DB-10).

T-20 is done, in 0.13.0, with `tower-http`'s `decompression-full`, which adds no crate
the build did not have.

| Id | Task | Where | Effort | New dependency | Sources |
|---|---|---|---|---|---|
| T-11 | An outbound HTTP client that refuses private, loopback, link-local, CGNAT, and metadata addresses after DNS lookup and on each redirect, connects only to the addresses it checked, and takes an allow-list. Its own threat model and spec section | New crate `axa-http-client` | M | `reqwest` | Svix, Windmill, tuwunel |
| T-12 | Webhook signing and verifying to the Standard Webhooks scheme: HMAC-SHA256 and Ed25519, several signatures while keys rotate, a timestamp window, constant-time comparison, and an extractor for the verifying side | New crate `axa-webhooks` | S | `hmac`, `sha2`, optionally `ed25519-dalek` | Svix, Windmill, Loco |
| T-13 | A cross-site write guard: refuse unsafe methods and WebSocket upgrades when `Sec-Fetch-Site` is `cross-site`, fall back to comparing `Origin` with the host, let requests with neither through, and allow a per-route opt-out | `src/middleware.rs` | S | None | Topcoat, Windmill, actix-web |
| T-14 | Bounded multipart uploads over `axum::extract::Multipart`: limits on total size, memory, parts, and each field, files spooled to a temporary file, a cleaned file name, and `413` or `415` problems | New module `axa::upload` | M | None, or `tempfile` | actix-web, Poem, Rocket |
| T-15 | A safe `Content-Disposition` for downloads: `inline` only for a short list of media types, `attachment` otherwise, and a cleaned file name | `axa::format` | S | None | tuwunel |
| T-16 | A database per test in `axa-test`: a schema per test, cloned from a template migrated once, dropped by a guard, for `axa-postgres-sqlx` first | `axa-test`, `axa-postgres-sqlx` | M | None | crates.io, Loco, Windmill |
| T-17 | Per-connection settings in the database crates: `statement_timeout`, `application_name`, and an optional read-only mode, from `config::Database` | Database crates, `src/config.rs` | S | None | crates.io |
| T-18 | Recover from the stale prepared statements a migration leaves: spot SQLSTATE `0A000` and retire the pooled connection | `axa-postgres-sqlx` | S | None | Windmill, Atuin |
| T-19 | Readiness that waits for migrations: with `pending` migrations, `/_health/ready` and `/_health/startup` fail and workers wait | `src/health.rs`, database crates | S | None | Windmill |
| T-20 | Request body decompression, with the body limit counted on decoded bytes and a test that a small body expanding past it gets `413` | `src/middleware.rs` | S | None (`tower-http` feature) | Sentry Relay |
| T-21 | A public settings reader over `Vars`, so a service's own variables get production refusals and redaction, and each secret may come from a `_FILE` path, refused if both are set | `src/config.rs` | M | None | Rocket, Atuin, Windmill |
| T-22 | Field paths in JSON body errors, as a JSON Pointer in the problem, quoting nothing sent | `src/extract.rs` | S | `serde_path_to_error` | Svix |

## Stage 3: wait for two consumers (P-2)

Each needs two services that ask, or one with a safety case, before it starts.

On 2026-11-15 three services, `crm`, `ppm`, and `wpm`, asked for T-23, T-24, T-27, and
T-29, which passes P-2 for them. The dependencies were approved the same day: `lettre`
for T-23, `object_store` for T-24 in a crate named `axa-storage-with-apache-arrow-and-aws`,
and `croner` for T-29.

T-27 is done, in 0.15.0, in all three job queues, as `NewJob::unique` (WRK-31 to WRK-34,
MYQ-7).

T-29 is done, in 0.15.0, in all three job queues and `axa::queue`, as `Schedule::cron` and
`Queue::cron` (WRK-35 to WRK-39). Times are in UTC: a time zone with daylight saving
would need `chrono-tz`, which is not added.

T-23 is done, in 0.15.0, as `axa-mail` and the `mail` feature (MAIL-1 to MAIL-5). The
memory transport's `Outbox` is what `axa-test` would capture mail with, in T-41.

T-24 is done, in 0.15.0, as `axa-storage-with-apache-arrow-and-aws` and the `storage`
feature (STO-1 to STO-6). It uses `object_store`'s `aws-base` and `ring` rather than
`aws`, whose `aws-lc-rs` beside ring left rustls without a provider, and `reqwest` 0.13
beside the 0.12 `axa-http-client` uses. S3's own reads and writes are not tested here, as
no S3-compatible image could be pulled.

On 2026-11-15 the maintainer asked for the rest of the backlog to go ahead, in place of
P-2, for each task that needs no new dependency.

T-35 is done, in 0.16.0, as `axa::extract::Patch<T>` (ERR-16).

T-34 is done, in 0.16.0, as `SessionOptions::sign_in_lifetime` in `axa-web-session`,
which `layer` now takes the options for (SES-11).

T-32 is done, in 0.16.0, as `axa::operator`, in `axa` rather than the auth crates, as it
needs neither (OPR-1 to OPR-3).

T-37 is done, in 0.16.0, as `service health` and `cli::health` (CLI-13).

T-42 is done, in 0.16.0, in `AppRoutes::into_router` (RTE-9).

T-28 is done, in 0.16.0, in all three job queues and `axa::queue`, as `jittered`,
`retry_wait`, `RetryAfter`, and `axa::Error::RetryAfter` (WRK-40, WRK-41).

T-41 is done, in 0.16.0, as `axa_test::logs` and `axa_test::mail`, with
`Mailer::outbox` in `axa-mail` (TST-8, TST-9, MAIL-6).

T-26 is done, in 0.16.0, in `axa-postgres-job-queue`, as the `axa_queue_notify` trigger
and a listener in `Queue::run` (WRK-42). MySQL and SQLite have no `NOTIFY`, and poll.

T-33 is done, in 0.16.0, as the new crate `axa-api-tokens` and the `api-tokens` feature
(TOK-1 to TOK-4). It is a crate rather than a module so a service that does not issue
tokens does not build `sha2`.

T-31 is done, in 0.16.0, as `INTERNAL_PORT` and `Server::internal_port`, with the health
spec's new section (HLT-14, HLT-15).

T-36 is done, in 0.16.0, as `axa::extract::Form` and `FormContext`, which a Tera page
reads as `form` (ERR-17, ERR-18). `axa-tera-templates` needed no change.

T-30 is done, in 0.16.0, as `Background`, `run_background`, and `pending_background` in
`axa-postgres-sqlx` (SQX-13, SQX-14).

T-25 is done, in 0.16.0, as `axa_request_rate_limit::shared`, behind its `postgres` and
`redis` features (RAT-17 to RAT-19). It counts in a fixed window, as the in-process
`Limiter` does, rather than a token bucket.

On 2026-11-16 the maintainer approved the new dependencies for T-38, T-39, and T-40, and
declined T-54's. On 2026-11-28 the maintainer approved the `mssql` crate, a maintained fork
of `tiberius`, for T-54, with a pool on the `deadpool` the Diesel crates already use.

T-54 is built, as `axa-mssql` and `axa`'s `mssql` feature (MSS-1 to MSS-18, ERR-23).
`axa-mssql` 0.1.0 was published on 2026-11-28; the `mssql` feature waits for the next
`axa` release.

T-38 is done, in 0.16.0, as `axa_prometheus_metrics::runtime::TokioMetrics`, behind the
crate's `tokio` feature and `axa`'s `prometheus-tokio` (PRM-3). It reads only the runtime
metrics stable Tokio has, and counts tasks a service names rather than every request.

T-39 is done, in 0.16.0, as `PROXY_PROTOCOL_FROM` and `Server::proxy_protocol_from`,
over `ppp` (SRV-17). It is a range list of its own, rather than `TRUSTED_PROXIES`, as a
proxy that sends `X-Forwarded-For` does not send a PROXY header.

T-40 is done, in 0.16.0, as `axa_test::openapi::Conformance`, behind `axa-test`'s
`openapi` feature (TST-10). It checks responses, not requests, and OpenAPI 3.1 only.

| Id | Task | Where | Effort | New dependency | Sources |
|---|---|---|---|---|---|
| T-23 | A mail crate with SMTP, file, and memory transports, production refusing insecure SMTP, and the memory transport reachable from `axa-test`. It does not queue mail itself | New crate `axa-mail` | M | `lettre` | Loco, Topcoat, crates.io |
| T-24 | Object storage for local disk, memory, and S3, refusing keys with `..`, with presigned URLs | New crate `axa-storage-with-apache-arrow-and-aws` | M | `object_store` | Loco, crates.io |
| T-25 | Rate limits shared across replicas: a token bucket in Postgres in one upsert, and a Redis store, the service choosing whether an outage lets requests through | `axa-request-rate-limit` | M | None, or `redis` | crates.io, actix-web |
| T-26 | Wake the Postgres queue with `LISTEN` and `NOTIFY`, polling kept as the fallback | `axa-postgres-job-queue` | M | None | crates.io |
| T-27 | Deduplicated enqueue by a key the caller names | Job queue crates | S | None | crates.io |
| T-28 | Retry jitter, and a job-chosen delay such as a receiver's `Retry-After`, within limits | Job queue crates | S | None | Svix |
| T-29 | Cron and calendar schedules beside `Schedule::every`, keeping each due time queued once | Job queue crates | M | `croner` | Loco |
| T-30 | Background migrations for SQL that cannot run in a transaction, such as `CREATE INDEX CONCURRENTLY`, under an advisory lock, each recorded | `axa-postgres-sqlx` | M | None | Svix |
| T-31 | An optional internal listener, `INTERNAL_PORT`, for the health routes and metrics, with the spec's health requirements updated to match | `src/server.rs`, `spec/health` | M | None | Atuin, Sentry Relay |
| T-32 | A static token or Basic credential guard for operator routes, compared in constant time | Auth crates | S | None | actix-web |
| T-33 | Opaque API tokens: a prefix, stored as SHA-256, with scopes, expiry, and last use | New module or crate | M | None | crates.io |
| T-34 | An absolute session deadline counted from sign-in | `axa-web-session` | S | None | actix-web |
| T-35 | A tri-state `Patch<T>` that tells a missing field from one set to null | `axa::extract` | S | None | Svix, Poem |
| T-36 | `extract::Form` that rejects with a problem, and a form context of values and field errors for a Tera page | `axa::extract`, `axa-tera-templates` | M | None | Rocket |
| T-37 | A `health` command that probes the local listener, for an image with no `curl` | `src/cli.rs` | S | None | tuwunel |
| T-38 | Tokio runtime and task metrics in the Prometheus registry | `axa-prometheus-metrics` | S | `tokio-metrics` | Poem |
| T-39 | PROXY protocol v1 and v2 from trusted ranges, for layer-4 load balancers | `src/server.rs` | M | `ppp` or similar | Kanidm |
| T-40 | An OpenAPI conformance check in `axa-test`, testing real response bodies against the documented schema | `axa-test` | M | `jsonschema`, dev only | Poem |
| T-41 | Captured logs and mail in `axa-test` | `axa-test` | S | None | Loco, tuwunel |
| T-42 | A trailing-slash policy: a `308` to the mounted form, keeping the query, without getting around the auth crates' own checks | `src/routes.rs` | S | None | Topcoat, Poem |
| T-54 | SQL Server: a crate with the usual shape (`Pool`, `PoolConfig`, `connect`, `ping`, `migrate`, `pending`, `truncate`, `dangerously_recreate`, `is_unique_violation`, `quote_identifier`), session settings, and `503` answers in `axa`. Only `tiberius` and its fork `mssql` reach SQL Server: sqlx dropped it in 0.7, SeaORM has it only in SeaORM X, and Diesel and Toasty have none. Asked for on 2026-11-15; `mssql` approved on 2026-11-28. `axa-mssql` 0.1.0 published 2026-11-28; the `axa` feature waits for the next release | New crate `axa-mssql` | M | `mssql`, on `deadpool` | — |

## Multi-tenancy

From the [multi-tenancy study](spec/tenancy/index.md). The first four keep tenants apart,
so each passes P-2 on one consumer with a safety case, and
[`examples/multi-tenant`](examples/multi-tenant/README.md) is that consumer. The rest wait
for two. On 2026-11-14 three services, `crm`, `ppm`, and `wpm`,
asked for multi-tenancy, which passes P-2 for the rest.

T-49 is done, in 0.14.0, as RAT-16 and `Tenant::from_extensions` in both auth crates.

T-51 is done, in 0.14.0, as `HTTP_LOG_TENANT` (MID-30), with the guards recording the
tenant (PST-17, KCK-17).

T-53 is done, in 0.14.0, as `refuse_suspended` and `SuspendedCheck` in both auth crates
(PST-18, KCK-18).

T-50 is done, in 0.14.0, as `CursorPage::new_in` (PAG-15).

T-48 is done, in 0.14.0, in all three job queues and `BackgroundWorker`, as a `tenant`
column, `NewJob::tenant`, `handle_with_tenant`, `perform_later_for`, and `perform_for`
(WRK-29, WRK-30, JOB-5, MYQ-6).

T-52 is done, in 0.14.0, as `Event::for_tenant` and `Claimed::tenant` in
`axa-transactional-outbox` (OBX-40, OBX-41). With it, T-43 to T-53 are all done.

| Id | Task | Where | Effort | New dependency | Case |
|---|---|---|---|---|---|
| T-43 | A `Tenant` extractor from the verified token only (TN-1): exactly one value of a named attribute, `tenant` by default, a tenant-id syntax, `401` without a token, `403` code `no_tenant` otherwise, and no way to take it from a header, path, or host | `axa-paseto-auth`, `axa-keycloak-auth` | S | None | Safety |
| T-44 | A tenant transaction (TN-2): `begin_with(pool, &[(name, value)])` running `set_config($1, $2, true)` for each pair, bound and ending with the transaction | `axa-postgres-sqlx`, then the SeaORM and Diesel crates | S | None | Safety |
| T-45 | A boot check for row-level security (TN-3): production refuses a superuser or `BYPASSRLS` role, and a named table without `FORCE ROW LEVEL SECURITY`; development warns | Postgres database crates, `src/config.rs` | S | None | Safety |
| T-46 | Isolation helpers (TN-4): PASETO tokens minted with given `attrs` under a test key, and a check that another tenant gets `404` from a resource's read, change, and delete routes | `axa-test` | M | None in `axa-test` beyond what `axa-paseto-auth` tests use | Safety |
| T-47 | A cache scoped to a tenant (TN-6): every key carries the tenant, with no unscoped way in once a cache is made per tenant | `axa-redis-cache` | S | None | Safety |
| T-48 | A tenant on a job (TN-5): a nullable `tenant` column, set at enqueue and handed to the worker | Job queue crates | M | None | Two consumers |
| T-49 | A limit per tenant (TN-7), documented and tested with `by_key` on `(tenant, class)` | `axa-request-rate-limit` | S | None | Two consumers |
| T-50 | A cursor bound to a context such as the tenant, inside its signature (TN-8) | `axa-cursor-pagination` | S | None | Two consumers |
| T-51 | An opt-in tenant field on the request span, and never a metrics label (TN-9) | `src/middleware.rs`, `axa-prometheus-metrics` | S | None | Two consumers |
| T-52 | A tenant on an outbox event (TN-10) | `axa-transactional-outbox` | M | None | Two consumers |
| T-53 | A suspended tenant refused with `403` code `tenant_suspended`, from a check the service passes in (TN-11) | Auth crates | S | None | Two consumers |

Lower-rated ideas, each on its project's page: a read-replica pool, row-level security context
per transaction, an SSE helper, an `Accept-Language` helper, CSP script hashes, in-process TLS,
Unix sockets, a version header, a capped blocking pool for password hashing, operator traffic
blocks, and continuing an incoming `traceparent`.
