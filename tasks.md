# Tasks

The work in [`plan.md`](plan.md), in its three stages. Each task follows the spec's rule: one
change carries the spec edit, the code edit, and the test. **Effort** is S, M, or L. **New
dependency** names a crate to raise first (P-6). **Sources** are the studies in
[`spec/compare/`](spec/compare/index.md) that point to it.

## Post-quantum cryptography, 4 December 2026

From [the guidance](spec/post-quantum-cryptography/index.md). T-95 is done in the working
tree, unreleased. What it covers is in [the guide](help/post-quantum-cryptography/index.md).

| Id | Status | Effort | Work and acceptance criteria |
|---|---|---|---|
| T-95 | Done, unreleased | M | The `post-quantum-cryptography` feature, off by default, an inventory, and a test that keeps its crate list current (SRV-23). |
| T-101 | Done, unreleased | M | aws-lc-rs replaces ring as the TLS provider everywhere it can (SRV-24). ring stays only where `jsonwebtoken`, `rusty_paseto`, Toasty's Postgres driver, and `mssql` name it. |
| T-96 | Done, unreleased | M | sqlx names aws-lc-rs itself since T-101, so database connections can prefer the hybrid (SRV-23). |
| T-97 | Open | S | Before publishing (with T-81): release the subcrates that gained the feature or moved to aws-lc-rs, and require those versions in [`Cargo.toml`](Cargo.toml), which names them as `crate?/post-quantum-cryptography`. |
| T-98 | Client side done, unreleased; real servers open | M | `tests/post_quantum.rs` measures each client against a local listener, and runs in the all-features CI job. It found that SQL Server stays on TLS 1.2 below `Encrypt=strict`, now stated. Still open: real servers (does each accept the hybrid), and the Redis rate limit. |
| T-99 | Open, yearly | S | Review the guidance and inventory, and when a standard or runtime changes. Signatures (PASETO, JWT, webhooks) move only when every verifier can. |
| T-100 | Done, unreleased | Medium | M | A process forced to exit while the database refused the review write left the job `running`, and stale recovery could run it again (WRK-12). The database cannot tell that from a crash, so, by the owner's choice, stale recovery now marks every lost job `needs_review` unless it was queued as `safe_to_repeat` (WRK-45), in all three queues. Breaking: upgrade notes are in the changelog. |

## Audit follow-up, 4 December 2026

From the three files that were in `docs/audits/`, which this section replaces: a Codex audit
of the working tree (3 December), a Mistral Vibe assessment of 0.12.1 (9 November), and a
Mistral Medium 3.5 list of 70 proposals. A fourth file, an empty benchmark report, held
nothing to assess.

**Advice.** Take the Codex audit first: findings 1 to 9 were each checked against the
source on 4 December and still hold, and finding 10's counts match the checked-in summary.
Fix T-82 before anything else, since it stops CI's MySQL job. Hold the outbox and job queue
releases (T-81) for T-83 and T-84. The two Mistral files are mostly done or are not library
work; only T-93 and T-94 are taken from them. The Codex test counts and its live
PostgreSQL reproduction of T-85 were not rerun.

| Id | Status | Priority | Effort | Work and acceptance criteria |
|---|---|---|---|---|
| T-82 | Done, unreleased | Release blocker | S | CI's MySQL job runs `--all-features --test main -- --ignored other_databases::`, which also selects `a_broken_sql_server_constraint_answers_as_on_other_databases` and fails without `AXA_TEST_MSSQL_URL` ([CI](.github/workflows/ci.yml), [test](tests/other_databases.rs)). Select the MySQL tests by module or features, update the command in spec section 5, and check each job's selection with `--list --ignored`. |
| T-83 | Done, unreleased | High | M | Outbox erasure can finish while a publisher still holds the payload: the relay checks `IS_ERASED`, then publishes ([relay](crates/axa-transactional-outbox/src/relay.rs), OBX-30). Coordinate the start of publication with erasure in the database, give the caller an outcome for an event already being published, cover an unknown broker acknowledgement, and say in the spec when erasure may report success. Test both orderings with a publisher paused before its send, asserting what the broker saw. Done by recording that publishing started (OBX-42); a relay stalled past `stale_minutes` is the documented limit. |
| T-84 | Done, unreleased | High | M | In all three job queues, `mark_lost` gives up on shutdown while the database is down, leaving the row `running`, so stale recovery can run it again, against WRK-12 ([Postgres](crates/axa-postgres-job-queue/src/lib.rs), [MySQL](crates/axa-mysql-job-queue/src/lib.rs), [SQLite](crates/axa-sqlite-job-queue/src/lib.rs)). Keep retrying during graceful shutdown. Decide, and put in the spec, whether review must also survive a forced exit, which needs durable evidence. Test interrupted write, shutdown, recovery, and a second worker, asserting state and run count. |
| T-85 | Done, unreleased | Medium | M | Eight pages of sealed events that no key opens stop a lone relay reaching later events: every claim restarts at `after_id = 0` ([relay](crates/axa-transactional-outbox/src/relay.rs), OBX-34). Keep a scan position that wraps, or select openable key ids, preserving order for related events. Test batch size one, eight sealed events on distinct keys, and a readable ninth. |
| T-86 | Done, unreleased | Medium | S | `Checks::migrated` calls the check closure before `tokio::spawn`, so a panic while building the future ends the worker startup task ([health](src/health.rs)). Call it inside the task; test a first call that panics before returning a future and a second that succeeds. |
| T-87 | Done, unreleased | Medium | S, then M | The local store checked for symlinks and then resolved the path again ([storage](crates/axa-storage-with-apache-arrow-and-aws/src/local.rs), STO-4). It now opens each name from the open directory above it, following no symlink, with `rustix` and `tokio` (the owner's choice), and so needs Unix. Hard links and the raw `Storage::store` are documented limits. Verified on macOS; CI runs it on Linux. |
| T-88 | Done, unreleased | Medium | S | `SessionOptions::production` compares the raw key bytes, but `Key::from` keeps the first 64, so keys differing only later pass SES-1 ([session](crates/axa-web-session/src/lib.rs)). Compare the constructed keys; test equal and unequal lengths that give one key. |
| T-89 | Done, unreleased | Medium | S | `axa-accepts-version-negotiation` sends no `Vary: Accepts-Version`, so a shared cache can serve the wrong version ([source](crates/axa-accepts-version-negotiation/src/lib.rs)). Add it to success and `406` answers, keeping existing values and `*`; spec and tests. |
| T-90 | Done, unreleased | Low | S | [README](README.md) and `TimeoutOverride::path_suffix` in [config](src/config.rs) still promise suffix matching; MID-11 needs the exact path. Correct both and add an upgrade note: `/import` no longer covers `/api/import`. Renaming the field would be breaking, so decide that separately. |
| T-91 | Open | Medium | M | The 95% coverage floor is not shown for the workspace: the checked-in [summary](docs/coverage/llvm-cov.json) lists 25 files and none under `crates/`. Produce a baseline with CI's command on a clean runner, check the file inventory, record counts and feature sets, or label the figure as the root library's. |
| T-92 | Open | Low | S | HTML and LCOV coverage output is ignored by `.gitignore` yet tracked. If only the summary is wanted, remove them from the index. |
| T-93 | Done, unreleased | Low | S | One deployment security checklist in `help/`, linked from the README: TLS and database `sslmode`, proxy trust, secrets, headers, what Axa leaves to the service. |
| T-94 | Done, unreleased | Low | S | One guide to rotating what a service holds: token, session, cursor, webhook, and outbox keys, database credentials. Say which accept an old key during rotation and which do not, with the test that shows it. |

**Not taken**, with the reason:

- **Already present** (checked by the presence of files and CI steps, not by reviewing
  quality): podman-compose, justfile, Makefile, dev container, templates, examples, RFC
  process, roadmap, comparison guides, `cargo audit`, `cargo deny`, gitleaks, Dependabot,
  fuzz targets, property tests, mutation tests on pull requests, benchmarks, the 2024
  edition, `axa-test`, request metrics, and a security policy.
- **Not library work, the owner's call**: video tutorials, a documentation site, newsletter,
  social accounts, chat, office hours, a "Powered by" page, migration stories, an external
  security audit (worth buying for the auth crates before 1.0).
- **Against the conventions or P-2, or a new dependency without a consumer**: Testcontainers,
  snapshot and contract testing, the `metrics` crate, memory and CPU health checks, GraphQL,
  gRPC and WebSocket examples, configurable hash algorithms, auth endpoint rate limits (Axa
  has no login or token endpoint), CSRF tokens beyond the cross-site guard.
- **Too broad to have an acceptance test**: blanket documentation, logging, error, and
  `#[must_use]` sweeps; renaming feature flags (breaking); chaos and impact analysis work.

## Codebase, security, and quality hardening, 4 December 2026

Audit and hardening across `axa` and its subcrates with no new external dependencies.
`T-72` to `T-80` are done in the working tree (unreleased); `T-81` and `T-60` remain open
before cutting releases.

| Id | Status | Effort | Work and acceptance criteria |
|---|---|---|---|
| T-72 | Done, unreleased | M | Parameterize `AppContext<D = Db>` and introduce `PingDb` in [`src/context.rs`](src/context.rs), with generic route, health, CLI, boot, worker, and test helpers so services can hold an explicit pool type without feature-unification conflicts while preserving existing `AppContext` call sites. |
| T-73 | Done, unreleased | M | Harden core `axa` HTTP, config, auth, and download surfaces: decoded `sslmode` checks in `config` (CFG-24), restricted `sanitize_request_id` alphabet (MID-2), single-header and scheme checks on CORS / cross-site paths (MID-24), `413` problem answers on compressed bodies tripping `BodyLimit` (MID-29), duplicate `Authorization` refusal in `operator`, `Location` header validation in `format::redirect` (FMT-4), and PROXY protocol / DB URL redaction tightening. |
| T-74 | Done, unreleased | M | Harden auth, session, and storage subcrates: block unsigned or percent-encoded `store` cookie persistence in `axa-web-session` (SES-11); reject `%` in `axa-storage-with-apache-arrow-and-aws::Key::new` (STO-1), enforce local symlink checks, and bound `get_limited` with range reads; block ISATAP private IPv4 and normalize bracketed IPv6 hosts in `axa-http-client`; fail closed on encoded path traversal and duplicate/empty `Authorization` headers in `axa-paseto-auth` and `axa-keycloak-auth`. |
| T-75 | Done, unreleased | M | Harden remaining subcrates (`axa-webhooks`, `axa-idempotency-key`, `axa-cursor-pagination`, `axa-accepts-version-negotiation`, `axa-request-rate-limit`, `axa-tracing`, `axa-minijinja-templates`, `axa-openapi-docs`, `axa-transactional-outbox`, `axa-mssql`, job queues, and database adapters): constant-time/race-free checks, symlink refusal in `from_dir` (MJT-4), CGNAT/link-local handling in `one_proxy`, percent-decoded JSON Pointer checks in `dangling_refs`, checked arithmetic (ARI-12, OBX-39), and semver-compatible `ConfigError::TtlTooLong`. |
| T-76 | Done, unreleased | M | Add `proptest` (`#[cfg(test)] mod properties`) suites across `axa` (`format`, `config`, `middleware`, `operator`, `conditional`) and 6 subcrates (`axa-mssql`, `axa-mail`, `axa-storage-with-apache-arrow-and-aws`, `axa-api-tokens`, `axa-paseto-auth`, `axa-openapi-docs`), and reject leading `+`/`-` signs in percent-encoding hex decoders across `axa` and its auth, test, and database crates. |
| T-77 | Done, unreleased | S | Expand standalone [`fuzz/`](fuzz/Cargo.toml) with `config_settings`, `db_url_privacy`, `operator_auth`, `mail_address`, `storage_key`, `paseto_guard_path`, and `openapi_refs` targets (12 targets total), verified under nightly LibFuzzer, and close surviving mutants and offline coverage gaps (`98.95%` line coverage in `bin/llvm-cov`). |
| T-78 | Done, unreleased | S | Add workspace-aligned `[lints]` (`unsafe_code = "forbid"`, `clippy::all`, `clippy::pedantic`) to all 6 standalone [`examples/`](examples/) packages and [`templates/service-template/deny.toml`](templates/service-template/deny.toml). |
| T-79 | Done, unreleased | S | Document `RUSTSEC-2026-0620` alongside `RUSTSEC-2026-0459` in [`.cargo/audit.toml`](.cargo/audit.toml) and [`deny.toml`](deny.toml) so `cargo audit` and `cargo deny` stay clean until upstream `ed25519-dalek` / `curve25519-dalek` updates land. |
| T-80 | Done, unreleased | S | Sync [`spec/index.md`](spec/index.md), [`llms.json`](llms.json), [`llms.txt`](llms.txt), [`src/lib.rs`](src/lib.rs), [`README.md`](README.md), [`skill/axa-skill/SKILL.md`](skill/axa-skill/SKILL.md), and [`CHANGELOG.md`](CHANGELOG.md), fix broken audit doc links, and add [`tests/metadata_sync.rs`](tests/metadata_sync.rs) checking manifest/LLM sync, spec requirement test names, and relative Markdown links. |
| T-81 | Open | S | Before publishing: bump versions in [`Cargo.toml`](Cargo.toml), touched `crates/*/Cargo.toml`, [`llms.json`](llms.json), and [`CHANGELOG.md`](CHANGELOG.md), run `bin/semver` (`cargo semver-checks`) and the live Postgres/MySQL/MSSQL/Redis/S3 `--ignored` suites, and retire `RUSTSEC-2026-0620` once upstream releases land. |

## Worldwide production readiness

Review of 0.20.1 on 18 November 2026. T-60 is open.
Each uses an existing Axa interface or maintainer tool.

| Id | Status | Effort | Work and acceptance criteria |
|---|---|---|---|
| T-55 | Done (0.21.0) | S | Complete the Unicode `Bidi_Control` set in the filename cleaner shared by uploads and downloads. The FMT-6 regression checks every member in an Arabic filename and retains its letters, digits and extension. |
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
| T-61 | Done (0.21.0) | S | `axa-redis-cache`: a Redis that is down at boot does not stop the service. `Cache::connect` builds without reaching Redis, so each call fails within `timeout` until Redis answers, and `ping` says so for readiness. |
| T-62 | Done (0.21.0) | S | Require `authentication-verifier` 0.9.4, so neither 0.9.0 and 0.9.1, before the audience check, nor 0.9.3, which panics on every key fetch, can resolve. |
| T-63 | Done (0.21.0) | S | One public, idempotent `axa::tls::install_provider()`, which installs ring, called before `axa` opens a connection and by `axa-test` before a test boots. `deny.toml` bans `aws-lc-rs` and `aws-lc-sys`, so a second provider cannot arrive unseen. |
| T-64 | Done (0.21.0) | M | Tests that need no process environment: `TestApp::boot_test_with(lookup)` and `axa_test::request_with`; `cli::check_with` and `cli::health_with` take their inputs, and the logger keeps reading `RUST_LOG`, as a process-wide subscriber should; `axa_test::own_process!` runs one test in a process of its own, for state read once. |
| T-65 | Done (0.21.0) | S | A setting that Axa renamed or retired is refused in production and warned about elsewhere, naming its replacement, as `check` reports it. |
| T-66 | Done (0.21.0) | S | `axa-mail`: `Error::is_transient` tells a failure worth retrying from one that is not, and `address_is_safe` refuses an address with a line break, separator, or space. |
| T-67 | Done (0.21.0) | S | `Http::cross_site_paths` takes a prefix ending `/*`, such as `/forms/*`, as well as an exact path. |
| T-68 | Done (0.21.0) | S | `axa::error::Problems` gathers field errors, each with a JSON Pointer and a fixed detail, and answers them as one `422`. `axa::extract::SafeInt` refuses an integer a JSON client cannot hold exactly. |
| T-69 | Done (0.21.0) | S | `axa-keycloak-auth`: `ReloadablePolicy::watch_file` reloads the ABAC policy when its file changes, and keeps the last good one when the new one does not parse. |
| T-70 | Done | S | CI: every job has `timeout-minutes`; every crate takes `rust-version` from the workspace, which `bin/make-ci-minimum-supported-rust-version` checks with CI's versions; a coverage job fails when the `cargo llvm-cov` report (`bin/llvm-cov`) measures under 52% of lines, from 54% for `axa` alone with no database server. |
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
`axa-mssql` 0.1.0 was published on 2026-11-28, and the `mssql` feature in `axa` 0.24.2.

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
| T-54 | SQL Server: a crate with the usual shape (`Pool`, `PoolConfig`, `connect`, `ping`, `migrate`, `pending`, `truncate`, `dangerously_recreate`, `is_unique_violation`, `quote_identifier`), session settings, and `503` answers in `axa`. Only `tiberius` and its fork `mssql` reach SQL Server: sqlx dropped it in 0.7, SeaORM has it only in SeaORM X, and Diesel and Toasty have none. Asked for on 2026-11-15; `mssql` approved on 2026-11-28. Released: `axa-mssql` 0.1.0 and `axa` 0.24.2 | New crate `axa-mssql` | M | `mssql`, on `deadpool` | — |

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
