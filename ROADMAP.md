# axa Roadmap

This document outlines the planned development path for axa. See
[`plan.md`](plan.md) and [`tasks.md`](tasks.md) for detailed task breakdowns.

---

## Current Version: 0.34.1

---

## Recently Completed

### Version 0.34.1
- `OidcVerifier` refuses a token that says it is not an access token, such as an ID or
  logout token (`OIDC-9`)

### Version 0.34.0
- Fixes for the 31 December 2026 audit, security fixes among them
  ([Upgrading to Axa 0.34](help/upgrading-to-0.34/index.md))
- Statement-mode Postgres connection pooler detection (`verify_transaction_locals`)
  across all four Postgres adapters, run automatically by `row_security` and
  `row_security_for_role` (`T-222`)
- Non-blocking pre-decoded OIDC JWKS cache (`OIDC-4`) plus `Cache-Control: max-age`
  awareness and proactive shutdown-aware `OidcVerifier::spawn_refresh` (`OIDC-5`, `T-226`)
- Constant-memory keyset pagination, `O(delta)` `AuditLog::verify_since`, atomic
  advisory-locked `AuditLog::setup`, and same-transaction `AuditLog` + `Outbox` witness
  checkpoint verification (`ADL-3`–`ADL-5`, `T-223`)
- Unified `service check` extension reporting (`cli::check_with_extra`,
  `redacted_settings` across all seven auth and I/O subcrates, `CLI-21`, `T-225`,
  `T-231`, `T-235`), live HTTP connection and DB pool saturation Prometheus collectors
  (`server::connection_stats`, `server::register_prometheus_metrics`,
  `db::pool_snapshot`, `db::register_prometheus_metrics`, `SRV-26`, `PRM-4`, `T-233`),
  Postgres four-adapter parity suite (`DB-12`, `T-230`), feature-hygiene guard
  (`T-229`), and deterministic fuzz-corpus replay on stable Rust (`T-234`)
- Full explicit-pool `<D = Db>` support (`T-115`), first-class `axa::Error` subcrate
  conversions (`ERR-24`), `authentication_verifier` / `jsonwebtoken` re-exports,
  cross-crate PASETO/OIDC/Keycloak auth parity suite (`KCK-25`), upgraded
  `examples/multi-tenant` reference stack (`T-224`), and
  [Architectural review](spec/architecture-review/index.md)

### Version 0.33.0
- OIDC JWT access-token verification (`axa-oidc-auth`, feature `oidc`), multi-verifier
  PASETO + OIDC `Guard` dispatch and key-set refresh (`paseto-key-fetch`), shared `_FILE`
  secret loading (`axa-environment`), tenant RLS role transactions (`begin_with_role` /
  `row_security_for_role` across all four Postgres adapters), and tamper-evident
  hash-chained Postgres audit logs (`axa-audit-log`, feature `audit-log`) (`T-213`–`T-217`)
- Second audit hardening (`T-199`–`T-212`), stale-recovery/post-trigger queue checks,
  `RUSTSEC-2026-0620` retired (`T-197`), and workspace coverage/mutation expansions

### Version 0.32.0
- SQL Server driver 5, concurrent worker shutdown and queue supervision
- Release verification, template preflight and reproducible container checks

### Version 0.31.1
- Rootless Podman `FROM scratch` containerization, `bin/check-containers` policy checks
  (P1–P10), and hardened digest-pinned loopback-only `podman-compose.yml` /
  `.devcontainer/`
- Dependency updates within the two-day publish age and `taiki-e/install-action` 2.91.5

### Version 0.31.0
- Idempotency leases start after lock waits. The outbox reports in through settlement
  and uses an expression index to find earlier events for a tenant.
- Queue workers check active-job indexes and changed schedules, bound shutdown refunds
  and keep doubling short retry delays to the cap (T-167).
- [Upgrading to Axa 0.31](help/upgrading-to-0.31/index.md) covers the outbox migration.

### Version 0.30.0
- Requests sent at once with one session cookie no longer sign the user out, in
  `axa-web-session` 0.4.1 (`SES-16`)
- The Postgres job queue finds abandoned jobs through an index (`WRK-51`, `T-160`)
- `maud` 0.28, `cruet` 2, and `jsonschema` 0.67 (`T-162`). `cruet` 2 changes the names that
  the SeaORM schema helpers make from some words, which the upgrading guide covers
- The minimum Rust is 1.99
- Tests for what a mutation sweep of every line changed since 0.27.0 missed (`T-163`)

### Version 0.29.0
- The last nine findings of the 22 December audit (`T-164`). A write that times out answers
  `504` (`MID-9`), `migrate` takes turns in every Postgres and MySQL crate (`DB-11`), and
  `dangerously_recreate` drops the same things in each
- `axa::tls::install_counting_provider` counts TLS key exchanges by group (`SRV-25`, `T-154`)

### Version 0.28.1
- The public findings of the 22 December audit, A1 to A22 and ten of the Low ones, in `axa`
  and 20 subcrates. The changelog lists them, and
  [what is left](tasks.md#audit-of-22-december-2026) is in the tasks
- The GitHub release is made only once every crate is published

### Version 0.28.0
- Security release: the findings of the 22 December audit, in `axa` and nine subcrates.
  The changelog lists them. `axa-web-session` 0.4.0 changes the type `layer` returns, and
  signs out on every replica (`SES-14`, `SES-15`)
- `rusty_paseto` 0.10.2, for RUSTSEC-2026-0714

### Version 0.27.1
- Refuse mis-shaped `axa_queue_unique` indexes in `axa-mysql-job-queue` (`T-151`, verified
  live against MySQL 8.4)
- Fix CI checked-arithmetic step (`T-156`) and workspace coverage in `bin/mutants-diff`
  (`T-157`)
- Middleware lessons from the Roadmaps study (`T-144` to `T-150`): `_OTHER` for
  non-standard methods in logs, body-limit and panic-output tests, multi-tenant route
  table verification, response-policy, one-time idempotency, and field-budget guides
- Dependency updates within the 7-day cooldown (`jsonschema` 0.66, `jiff` 1.1.1,
  `hyper-util` 0.1.22, `rustls` 0.23.49, `aws-lc-rs` 1.20.0, `tokio` 1.54.2, `redis`
  1.8.5, `croner` 5.0.2), `taiki-e/install-action` 2.91.0, and refreshed benchmarks and
  coverage

### Version 0.27.0
- `mssql` 4 in `axa-mssql` 0.2 and `authentication-verifier` 0.10 in `axa-paseto-auth`
  0.8 and `axa-test` 0.18 (`T-122`); the `mssql` feature no longer builds `ring`
- `axa::cli::exit_code` writes a refused start as one line (`CLI-16`), used by every
  example, the quick start and the service template (`T-137`)
- Releases published from CI with crates.io trusted publishing under a signed tag
  (`T-133`)

### Version 0.26.1
- Codex audit fixes (`T-112` to `T-118`): queues and the outbox relay stop when their
  shutdown sender is dropped (`WRK-46`, `OBX-17`), `Queue::limit` is clamped (`WRK-2`),
  upgraded MySQL and SQLite queue schemas migrate (`MYQ-5`, `SQJ-2`), and health
  configurations keep their own cached answers (`HLT-12`)
- CC-BY-SA-4.0 replaces CC-BY-NC-SA-4.0 in every crate's licence; Postgres 19 in CI and
  compose

### Version 0.26.0
- First crates.io releases of `axa-sqlite-sqlx`, `axa-sqlite-seaorm`, and
  `axa-sqlite-diesel` (`0.1.0`) alongside `axa`'s `sqlite-sqlx`, `sqlite-seaorm`, and
  `sqlite-diesel` features (`T-60`, `sqlx` `0.9.1` / `libsqlite3-sys` `0.40.0`, retiring
  `RUSTSEC-2026-0459`), plus `toasty` `0.12` on `axa-postgres-toasty` and `axa-mysql-toasty` `0.4.0`
- Post-0.25.0 audit fixes (`T-102` to `T-111`): idempotency heartbeat settlement (`IDM-11`),
  bounded cron schedule completion & panic supervision across all queues (`WRK-35`,
  `WRK-43`), outbox dedicated heartbeat pool & `SAVEPOINT` erasure (`OBX-11`, `OBX-12`,
  `OBX-42`), `413` problem responses (`MID-29`), `axa-request-rate-limit` Redis TLS + PQC
  (`RAT-17`), and `serde_json` `1.0.157`

### Version 0.25.0
- Post-quantum TLS, T-95: the `post-quantum-cryptography` feature, and aws-lc-rs in place of ring
  as the TLS provider of every connection, sqlx included, T-96 and T-101
- Fixes to the job queues, the outbox, the local store, and the test resets, and
  `axa-transactional-outbox` 0.5.0

### Version 0.24.2
- SQL Server, T-54: the `mssql` feature, `axa::mssql` over `axa-mssql` 0.1.0, a pool,
  migrations, and test resets on the `mssql` driver, with its errors answered as for the
  other databases

### Version 0.24.1
- `CursorPage::fill` and `next_link_at` through `axa::cursor_pagination`, which now asks
  for `axa-cursor-pagination` 0.1.4, so a list a record policy filters is not short for
  the rows the caller may not see, as a customer asked; and the tests a mutation sweep
  of every crate that needs no database found missing

### Version 0.24.0
- `Cli::environment`, `Cli::config`, `cli::answer`, and `Tasks::run_or_list`, which take
  in the command dispatch every service wrote by hand

### Version 0.23.1
- `Settings::refuse` and `Settings::retired`, so a service refuses its own old setting
  names in every environment, as a customer's spec asked

### Version 0.23.0
- What a service moving from Loco with its own store needed (issues #40 to #46): HTTP
  settings in `Defaults`, `AppRoutes::into_app_with`, `Error::with_detail` and a warning
  when a plain-text answer is dropped, `AppContext::for_test`, `Config::for_task`, a guide
  to a service with its own store, and a stability and support section here

### Version 0.22.0
- Checked arithmetic across the workspace (`spec/rust-checked-arithmetic`): no wrapping or
  saturating figure, no fallback for input out of range, and every lint in the spec denied
  in CI on the minimum Rust and on stable
- Settings and boot-time mistakes in code are errors, not panics or limits
- CI in parallel jobs, and nextest for the tests that need no server

### Version 0.21.0
- What the consuming services needed: a Redis down at boot no longer stops a service,
  one shared rustls provider, tests booted from given settings or in a process of their
  own, renamed settings refused in production, and field-error and safe-integer helpers

### Version 0.20.1
- `axa-mail` 0.1.2 required, for lettre 0.11.24 and RUSTSEC-2026-0560 to 0565

### Version 0.20.0
- Zstd behind an opt-in `zstd` feature, so the default build compiles no C zstd library

### Version 0.19.0
- The job queues on `jiff::Timestamp` rather than `chrono`, so a service on Postgres
  builds no `chrono` (RUSTSEC-2026-0543)

### Version 0.18.0
- `axa-http-client` on `reqwest` 0.13, with rustls on ring and the system's trust store
- `SessionOptions::create_table(false)`, for a session table made by migrations

### Version 0.17.0
- A review for security and stability, with the fixes in the CHANGELOG: an empty public
  prefix no longer opens every path, Keycloak refusals say only `invalid token`, shared
  rate limits purge by their own windows and hash keys alike on every build, job
  heartbeats are bounded and stop before another worker may take a run, and shutdown
  stops hung jobs
- Rust 1.99, Diesel 2.4 with `diesel-async` 0.10, and `axum_session` 0.23

### Version 0.16.1
- **`axa-minijinja-templates`**: MiniJinja (Jinja2) templates, behind the `minijinja`
  feature

### Version 0.16.0
- The rest of Stage 3, which the maintainer asked to go ahead on 2026-11-15 and
  2026-11-16:
  - **T-35**: Tri-state `Patch<T>`
  - **T-34**: Session deadline from sign-in
  - **T-32**: Static token or Basic credential guard for operator routes
  - **T-37**: `health` command for images without `curl`
  - **T-42**: Trailing-slash policy with `308` redirects
  - **T-28**: Retry jitter and job-chosen delays
  - **T-41**: Captured logs and mail in `axa-test`
  - **T-26**: Wake the Postgres queue with `LISTEN` and `NOTIFY`
  - **T-33**: Opaque API tokens with scopes and expiry, `axa-api-tokens`
  - **T-31**: Internal listener for health and metrics, `INTERNAL_PORT`
  - **T-36**: `extract::Form` and a form context for Tera pages
  - **T-30**: Background migrations for SQL that cannot run in a transaction
  - **T-25**: Rate limits shared across replicas in Postgres or Redis
  - **T-38**: Tokio runtime and task metrics, `prometheus-tokio`
  - **T-39**: PROXY protocol from `PROXY_PROTOCOL_FROM`
  - **T-40**: OpenAPI conformance checks in `axa-test`

### Version 0.15.0
- Four Stage 3 tasks that `crm`, `ppm`, and `wpm` asked for:
  - A job queued once per key while one is queued or running, `NewJob::unique` (T-27)
  - Cron schedules, `Schedule::cron`, over `croner` (T-29)
  - `axa-mail`, over `lettre` (T-23)
  - `axa-storage-with-apache-arrow-and-aws`, over `object_store` (T-24)

### Version 0.14.0
- `axa::webhooks::Verified` with `AppContext` as the state, taking the `Verifier` from
  `ctx.shared_store` and failing closed without one (WHK-6, WHK-7), with
  `axa-webhooks` 0.1.1
- The rest of multi-tenancy, which three services asked for (T-48 to T-53):
  - A limit per tenant (T-49)
  - A tenant on the request span, never a metrics label (T-51)
  - A suspended tenant refused with `403`, code `tenant_suspended` (T-53)
  - A cursor bound to the tenant (T-50)
  - A tenant on a job (T-48)
  - A tenant on an outbox event (T-52)
- MySQL session settings: a statement timeout and read-only mode (T-17)
- Stale plans retired in the SeaORM, Diesel, and Toasty Postgres pools (T-18)

### Version 0.13.0
- Stage 2 tasks (capabilities with a safety case):
  - Cross-site write guard in the standard stack (T-13)
  - Bounded multipart uploads, `axa::upload` (T-14)
  - Safe downloads, `format::download` (T-15)
  - A Postgres database per test in `axa-test` (T-16)
  - Postgres session settings (T-17), and MySQL's in 0.14.0
  - Recovery from stale prepared statements (T-18)
  - Readiness that waits for migrations (T-19)
  - Decoded compressed request bodies (T-20)
  - `config::Settings`, with `_FILE` secrets (T-21)
  - JSON Pointers in body errors (T-22)
  - `axa-http-client`, refusing private addresses (T-11)
  - `axa-webhooks`, Standard Webhooks signing and verifying (T-12)
- Multi-tenancy (T-43 to T-47): a `Tenant` extractor, row-level security
  transactions and boot checks, a tenant-scoped cache, and isolation test helpers

### Version 0.12.1
- MySQL and SQLite support for all database features
- Renamed database crates to database-specific names (e.g., `axa-postgres-sqlx`)
- Documentation restructuring into modular docs
- Visual architecture diagrams
- Podman-based development infrastructure

### Version 0.11.0
- Stage 1 tasks (closing holes):
  - `WWW-Authenticate` on every `401` from auth crates (T-1)
  - Readiness answers `503` during shutdown (T-2)
  - Body limit binds streamed bodies (T-4)
  - `503` with `Retry-After` for database outages (T-5)
  - Additional security headers: Permissions-Policy, COOP, CORP (T-6)
  - `no-store` on responses that set cookies (T-7)
  - Sensitive credential headers marked (T-9)
  - Request metrics by route template (T-10)

---

## Next

Stages 1 to 3 are done. T-54, SQL Server, is built as `axa-mssql` over the `mssql` driver
approved on 2026-11-28, and is released: `axa-mssql` 0.1.0, and `axa`'s `mssql` feature in
0.24.2.

---

## Future: Version 1.0.0

### Stage 3: Waiting for Two Consumers

Each item waits until two services request it, or one has a compelling safety case:

- **T-54**: SQL Server, as `axa-mssql` over `mssql`, a maintained fork of `tiberius`: released, as `axa-mssql` 0.1.0 and `axa` 0.24.2

---

## Principles Guiding Development

1. **Library, not framework** (P-1): axa remains a library. No hooks, macros, or
   code generation.
2. **Two consumers first** (P-2): Code is added only once two services need it,
   or one has a compelling safety case.
3. **Fail closed** (P-3): Production refuses unsafe configurations.
4. **Generic errors** (P-4): Internal failure text is never sent to clients.
5. **New dependencies raised first** (P-6): New dependencies are discussed before
   implementation.

---

## How to Influence the Roadmap

1. **Open issues** describing your use case
2. **Submit PRs** with implementations and tests
3. **Join discussions** (see [CONTRIBUTING.md](CONTRIBUTING.md))
4. **Provide feedback** on open RFCs

---

## Versioning Policy

- **Patch versions** (0.12.x): Bug fixes, non-breaking improvements
- **Minor versions** (0.x.0): Breaking changes, new features
- **Major version 1.0**: Stabilization of API, comprehensive feature set

## Stability and Support

This says what happens today, so that a service can decide whether to stay on a minor.

- **Each minor may break.** Before 1.0, Cargo treats `0.21` and `0.22` as incompatible,
  so `axa = "0.21"` never selects 0.22, and each move is by hand. Each minor has an
  upgrading guide in [`help/`](help), whose first lines say which services upgrade by
  changing the versions alone, and the changelog entry says the same.
- **Fixes go into the newest minor.** Security fixes and bug fixes are released as a new
  version of the newest minor, or in the next one. No earlier minor has had a backport.
  A service on an earlier minor gets a fix by upgrading, and the upgrading guides are
  how. The owner decided on 10 December 2026 to keep it so before 1.0, with no support
  window for an earlier minor (T-134), and to look again when 1.0 is near.
- **Releases are frequent.** In November 2026 a new minor came every day or two. A service
  with a minimum publish age, such as Cargo's `global-min-publish-age`, can stay on the
  previous minor until the new one is old enough. That minor keeps working, and gets no
  fixes.
- **1.0 has no date.** It waits on the items under "Future: Version 1.0.0" above. No
  crate in the family is at 1.0.
- **The minimum Rust version** is two releases behind stable, in every crate.

---

## See Also

- [plan.md](plan.md) - Strategic planning document
- [tasks.md](tasks.md) - Detailed task list with effort estimates
- [CHANGELOG.md](CHANGELOG.md) - Release history
- [spec/index.md](spec/index.md) - Technical specification
