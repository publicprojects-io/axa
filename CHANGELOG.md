# Changelog

All notable changes to this project are documented in this file. The format
is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

## [0.34.1] - 2027-01-02

This release covers `axa` 0.34.1 and `axa-oidc-auth` 0.1.2. It holds a security fix
for services that use OIDC (the `oidc` feature). To upgrade, run `cargo update` and
read [Upgrading to Axa 0.34](help/upgrading-to-0.34/index.md#id-and-logout-tokens-0341).

### Security

- `axa-oidc-auth`: `OidcVerifier` accepted an ID token as an access token when a
  configured audience was the id of the client that signs users in, and a back-channel
  logout token too when verified email was not required (`OIDC-9`). It now refuses a
  token that says it is an ID, refresh, offline, or logout token. Set
  `{PREFIX}_OIDC_AUDIENCES` to a name only your API has, added to access tokens only:
  not every provider marks its ID tokens.
- A service whose clients send ID tokens now answers them `401`. That includes Amazon
  Cognito ID tokens (`token_use` of `id`), though Cognito access tokens normally carry no
  `aud`, which `OidcVerifier` requires.

## [0.34.0] - 2027-01-01

This release covers `axa` 0.34.0, `axa-test` 0.25.0, and updates to
`axa-audit-log` 0.1.1, `axa-environment` 0.2.4, `axa-keycloak-auth` 0.5.9,
`axa-mail` 0.1.10, `axa-mssql` 0.3.1, `axa-mysql-job-queue` 0.6.7,
`axa-mysql-sqlx` 0.2.4, `axa-oidc-auth` 0.1.1, `axa-opentelemetry` 0.1.6,
`axa-paseto-auth` 0.8.3, `axa-postgres-diesel` 0.4.7,
`axa-postgres-job-queue` 0.8.4, `axa-postgres-seaorm` 0.5.2,
`axa-postgres-sqlx` 0.2.7, `axa-postgres-toasty` 0.4.4,
`axa-prometheus-metrics` 0.1.6, `axa-redis-cache` 0.3.8,
`axa-sqlite-job-queue` 0.4.5, `axa-storage-with-apache-arrow-and-aws` 0.1.7,
and `axa-web-session` 0.4.4. It holds security fixes. To upgrade a service,
read [Upgrading to Axa 0.34](help/upgrading-to-0.34/index.md).

### Security

Upgrade each of these crates that you use.

- `axa-web-session`: a sign-out or a second sign-in on one replica now holds
  against a write already on its way, and a request that changed nothing no
  longer writes over a newer copy of its session (`SES-19`). Each ended session
  identifier leaves a marker row, which `SessionStore::count` includes.
- `axa-oidc-auth`: a key refetch finishes even when the request that started it
  is dropped. `examples/multi-tenant` now keeps fetching the provider's keys.
- `axa-paseto-auth` and `axa-keycloak-auth`: a `POST` is destructive when its
  path ends in a destructive suffix as written or percent-decoded.
- `axa-audit-log`: with a key ring, every row needs a MAC that the ring can
  check, so a row signed with a key you have dropped no longer verifies. For a
  log that began before its key, say where MACs begin with
  `AuditLog::with_macs_required_from`. `setup` now also refuses `TRUNCATE` and
  keeps the guards on in replica mode, which needs ownership of the table.
- `axa`, `axa-opentelemetry`, and `axa-redis-cache`: redaction and `Debug`
  output hide more. Where a secret's end cannot be told, the rest of the string
  is hidden, and endpoint query values are never shown.

### Added

- `axa::worker`: `Queue::limit_for`, `every_for`, and `cron_for`, for a worker
  over an explicit `AppContext<D>` (`TSK-5`).
- `axa-postgres-sqlx`, `axa-postgres-seaorm`, `axa-postgres-diesel`,
  `axa-postgres-toasty`, and `axa::db`: `verify_transaction_locals` probes a
  `BEGIN ... ROLLBACK` transaction with an atomic canary (`axa.tx_canary`) to
  confirm `set_config(..., true)` survives across round-trips and clears on
  transaction end, catching statement-mode connection poolers
  (`pool_mode = statement`). `row_security` and `row_security_for_role` run it
  automatically (`SQX-17`, `SOR-9`, `DSL-11`, `TOA-9`, `DB-9`, `T-222`).
- `axa-oidc-auth`: `OidcVerifier::jwks_max_age` (parsed from JWKS
  `Cache-Control: max-age`, ignoring `no-store`/`no-cache`) and shutdown-aware
  background `OidcVerifier::spawn_refresh` (`OIDC-5`, `T-226`), plus
  `OidcSettings::redacted_settings` and `pub use jsonwebtoken`.
- `axa-paseto-auth`: `pub use authentication_verifier`, and with `key-fetch`,
  `KeySetSource::redacted_settings`.
- `axa-audit-log`: `MacKeyRing::redacted_settings`, `AuditLog::verify_since`
  for `O(delta)` incremental chain verification starting from a previously
  witnessed `ChainHead` anchor, re-verifying the anchor row's existence,
  linkage, hash, and MAC before streaming subsequent entries in bounded keyset
  pages, and a live `AuditLog` + `axa::outbox` witness checkpoint integration
  test (`tests/audit_outbox.rs`, `T-223`).
- `axa::cli`: `check_with_extra` and `check_report_with_extra` so services can
  append redacted subcrate settings into `service check` (`CLI-21`, `T-225`).
- `axa-prometheus-metrics`, `axa::server`, and `axa::db`: pull-based
  `ConnectionMetrics` and `PoolMetrics` Prometheus collectors
  (`ConnectionSnapshot`, `PoolSnapshot`) sampled live on every scrape, wired
  with `axa::server::register_prometheus_metrics` and
  `axa::db::{pool_snapshot, register_prometheus_metrics}` without wrapping pool
  handles. `axa::db::register_prometheus_metrics` takes a pool name, so several
  pools can be registered (`PRM-4`, `T-233`).
- `axa-mail`, `axa-opentelemetry`, `axa-redis-cache`, and
  `axa-storage-with-apache-arrow-and-aws`: `redacted_settings` helpers (plus
  `Mailer::transport_kind` and `Storage::backend_kind`) so every external-I/O
  subcrate participates uniformly in `axa::cli::check_with_extra` (`CLI-21`,
  `T-231`, `T-235`).
- Postgres four-adapter parity test (`tests/postgres_parity.rs`, `DB-12`,
  `T-230`), feature-hygiene and redaction contract check in
  `tests/metadata_sync.rs` (`T-229`, `T-235`), and deterministic stable-Rust
  fuzz-corpus replay (`tests/fuzz_corpus_replay.rs`, `T-234`) with committed
  `oidc_token` and `audit_canonical` seed corpora.
- `axa::server`: `ConnectionStats` and `connection_stats()` exposing process-wide
  atomic gauges for live `open` HTTP connections and cumulative
  `max_connections` `limit_waits` (`SRV-26`, `T-221`).
- Cross-crate auth parity conformance test (`tests/auth_parity.rs`, `KCK-25`,
  `T-218`), upgraded `examples/multi-tenant` with optional OIDC `Guard`
  integration and per-tenant same-transaction `AuditLog` chaining (`T-224`),
  and the workspace architectural review (`spec/architecture-review/index.md`).
- `axa`: `From<axa_environment::SecretError>`,
  `From<axa_audit_log::AuditError>` (preserving `Error::Sqlx` `503` with
  `Retry-After` on Postgres outages, including when `audit-log` is enabled
  without `postgres-sqlx`), `From<axa_oidc_auth::OidcError>` (`401` on
  `OidcError::Token`, logged `500` on `Config` and `Discovery`), and
  `From<axa_paseto_auth::key_fetch::KeyLoadError>` for `axa::Error`.
- `axa` and `axa-test`: explicit database pool parameter `<D = Db>` across
  `boot::TestApp<D = Db>`, `task::Task<D = Db>`, `task::Tasks<D = Db>`
  (`Tasks::with_db`), `worker::BackgroundWorker<A, D = Db>`,
  `queue::Queue::register_for`, `queue::job_for`, `queue::enqueue_on_for`, and
  `axa_test::{boot_test_for, boot_test_with_for, request_for, request_with_for}`
  so workspaces enabling multiple database features can use every test, task,
  and worker API with a non-default pool type (`T-115`).

### Changed

- `axa::server`: shutdown now waits for upgraded connections, such as
  WebSockets, up to `SHUTDOWN_TIMEOUT_SECONDS`, and `serve_until` waits as long
  as the socket is open. A handler that ignores `Shutdown` delays the stop.
  `connection_stats().open` counts upgraded connections too.
- Postgres and SQLite queues claim a job in a transaction, which adds round
  trips to each poll.
- `axa-postgres-sqlx`, `axa-postgres-seaorm`, `axa-postgres-diesel`, and
  `axa-postgres-toasty`: from Postgres 16, `row_security_for_role` also needs
  the right to `SET ROLE`, so a grant `WITH SET FALSE` fails at boot.
- `axa-oidc-auth`: `discover` and `ready` fail on a key set with no usable key.
- `axa-storage-with-apache-arrow-and-aws`: on the local store, a key that names
  no object is missing, as in the memory store: `head` and `get` return
  `None`, and `delete` succeeds.
- `axa-mssql`: `dangerously_recreate` also drops schema-bound objects, security
  policies, and constraints that depend on the tables, including a security
  policy in another schema that targets one of them.
- `axa-oidc-auth`: pre-decode JWKS entries into `PreparedJwks` behind a
  non-blocking `RwLock` separated from the coalesced `refresh_lock` mutex so
  outbound unknown-`kid` JWKS refetches never stall concurrent verification of
  cached valid tokens or re-parse JWK keys per request.
- `axa-audit-log`: run `AuditLog::setup` atomically inside one advisory-locked
  transaction with `SET search_path = pg_catalog` on the guard function and
  `CREATE OR REPLACE TRIGGER` (closing any rolling-deploy unguarded window and
  preventing multi-replica DDL races), and stream `AuditLog::verify_scope` in
  bounded keyset pages for constant memory usage on large tables.
- `spec/index.md` and `tests/metadata_sync.rs`: renumber `axa-audit-log`
  requirements to `ADL-1`–`ADL-5` (keeping `AUD-1` and `AUD-2` uniquely owned
  by `auth_refused` audit logging) and enforce requirement-ID uniqueness in
  `spec_requirement_tests_exist_in_tree`.

### Fixed

- A trailing-slash redirect under `Router::nest` keeps the prefix (`RTE-9`).
- An `Accept-Encoding` that the compression layer can meet no longer gets a
  `406` (`MID-32`).
- `axa-mysql-sqlx`: `DB_STATEMENT_TIMEOUT_MS` no longer ends a replica's wait to
  migrate (`DB-11`).
- Postgres and SQLite queues leave a job queued when its claim cannot be
  checked (`WRK-52`, `SQJ-5`).
- `axa-mysql-job-queue`: marking a lost run for review no longer overrides a
  retry that committed while it waited, on a `READ COMMITTED` pool (`WRK-9`,
  `MYQ-5`).
- `axa-oidc-auth`: a token with no `kid` that the cached key refuses triggers a
  rate-limited refetch.
- `axa::cli`: `service check` shows the public rows of crate summaries (`CLI-21`).
- `axa-paseto-auth`: with `key-fetch`, reject key-set JSON payloads that yield
  zero usable verification keys when `allow_empty_keys` is `false` (preserving
  inline boot fallback and preventing background refresh from wiping live keys)
  and reject URL fragments in `PASETO_KEYS_URL`.
- `tests/idempotency.rs`, `crates/axa-idempotency-key/tests/postgres.rs`, and
  `crates/axa-idempotency-key/tests/logging.rs`: widen sub-second lease windows
  (`200ms` -> `600ms`) on non-slow-commit tests so `IDM-18`'s `lease / 2`
  slow-commit guard does not flake under shared CI runner jitter.
- `tests/queue.rs`: synchronize `SlowWorker` start inside `perform()` in
  `zero_job_timeout_allows_completion_after_http_drains` so shutdown cannot
  fire between `claim` and `round`'s pre-execution refund check.

## Subcrates - 2026-12-31

`axa-web-session` 0.4.3, a security fix, with no new `axa`: `cargo update -p
axa-web-session` takes it.

### Security

- `axa-web-session` 0.4.3: fixes how `sign_in` behaves beside other requests of
  the same session. Upgrade. Under `layer`, only the request that calls
  `sign_in` gets the new identifier, after its handler returns, and a request
  dropped before then signs nobody in (`SES-18`).

### Changed

- `axa-web-session`: a process now runs the requests of a stored session that is
  not signed in one at a time, handlers and all. Keep those handlers short, and
  call `sign_in` in the handler's own task.

## [0.33.0] - 2026-12-30

This release covers `axa` 0.33.0, `axa-test` 0.24.0, first releases of
`axa-oidc-auth` 0.1.0 and `axa-audit-log` 0.1.0, and updates to
`axa-cursor-pagination` 0.1.8, `axa-environment` 0.2.3, `axa-mail` 0.1.9,
`axa-mysql-diesel` 0.3.5, `axa-mysql-job-queue` 0.6.6, `axa-mysql-seaorm` 0.3.1,
`axa-mysql-sqlx` 0.2.3, `axa-paseto-auth` 0.8.2, `axa-postgres-diesel` 0.4.6,
`axa-postgres-job-queue` 0.8.3, `axa-postgres-seaorm` 0.5.1,
`axa-postgres-sqlx` 0.2.6, `axa-postgres-toasty` 0.4.3, `axa-redis-cache` 0.3.7,
`axa-request-rate-limit` 0.3.10, `axa-sqlite-diesel` 0.1.2,
`axa-sqlite-job-queue` 0.4.4, `axa-sqlite-seaorm` 0.2.1, `axa-tracing` 0.1.4,
`axa-transactional-outbox` 0.6.1, and `axa-web-session` 0.4.2.

### Added

- `axa-oidc-auth` (feature `oidc`, as `axa::oidc`): OIDC JWT access-token
  verification with discovery, JWKS caching and cooldown-gated unknown-`kid`
  refetching, asymmetric-only algorithm allow-list (`jsonwebtoken` 12 on
  `aws-lc-rs`), parsed HTTPS/loopback URL checks, redirect refusal, 1 MiB
  bounded responses, dotted-path role extraction, `_FILE` `ROLE_MAP` loading,
  `unverified_jwt_issuer`, and `axa_paseto_auth::TokenVerifier` integration.
- `axa-paseto-auth`: async `TokenVerifier` trait, `Guard::with_verifier`,
  `verify_claims`, `authorize_async`, and `enforce_async` for multi-verifier
  dispatch (PASETO + OIDC) under one policy with zero fallthrough once a
  verifier matches; optional `key-fetch` feature (`axa` feature
  `paseto-key-fetch`) for `_PASETO_KEYS` / `_FILE` / HTTPS key-set loading and
  shutdown-aware `spawn_key_refresh`.
- `axa-environment`: zero-dependency `secret_from_lookup`, `secret_from_env`,
  and `SecretError` shared by `axa::config::Settings::secret`,
  `axa-paseto-auth`, `axa-oidc-auth`, and `axa-audit-log`.
- `axa-postgres-sqlx`, `axa-postgres-seaorm`, `axa-postgres-diesel`, and
  `axa-postgres-toasty`: `begin_with_role` (`set_local_with_role` in Diesel)
  for transaction-local `SET LOCAL ROLE` + `set_config` under forced RLS,
  `row_security_for_role`, and `axa::db::require_row_security_for_role`.
- `axa-audit-log` (feature `audit-log`, as `axa::audit_log`): tamper-evident
  per-scope SHA-256 hash-chained Postgres audit log with append-only
  `BEFORE UPDATE OR DELETE` triggers, same-transaction `append` under
  `pg_advisory_xact_lock`, deterministic `canonical_json`, optional
  domain-separated HKDF-SHA256 / HMAC-SHA256 `MacKeyRing` with active and
  retired key rotation and `_FILE` loading, and `verify_scope` with external
  `ChainHead` witness checkpoints.

### Fixed

- Postgres, MySQL and SQLite queues verify each stale recovery and schedule
  archive transition after triggers run. An unapplied or partial write rolls
  back to its savepoint so the row keeps its stale timestamp for a later
  pass, and the returned count matches the stored state under both MySQL
  row-count settings. Claim and result writes on Postgres and SQLite also
  read back stored state after `AFTER UPDATE` triggers finish.
- `axa-mail` walks nested `std::io::Error` causes when checking for
  `InvalidData` so wrapped TLS handshake and certificate failures stay
  permanent.
- Postgres, MySQL and SQLite workers check the heartbeat time stored on
  the running attempt. A skipped heartbeat now gets another try. Repeated
  skips stop the handler before stale recovery can take the job.
- Postgres, MySQL and SQLite queues verify the job and its audit record
  before reporting a cancellation, retry or release from review. A skipped
  change or a mismatch now rolls back both writes and returns an error.
  The caller needs read access to `axa_queue` and `axa_job_acts`.
- Slow outbox decisions and failed recovery records now get the full
  `hold_interval`. Rerun `SETUP_STATEMENTS` before using `connect_existing`
  to update the hold guard. Time spent waiting for the working row no
  longer shortens the retry delay after a rejection or broker outage.
- On Postgres, MySQL and SQLite, a scheduled job rolls back if the schedule
  fails to advance. A skipped first sync can retry immediately. Workers
  skip handlers for unclaimed jobs and retry skipped result and review
  writes without running handlers again.
- SMTP certificate and handshake errors wrapped in connection failures
  no longer tell callers to retry, for both STARTTLS and implicit TLS.
- The Postgres inbox verifies a previous note before reporting a duplicate.
  If the database skips a new note, the consumer gets an error and can retry.
- The Postgres outbox verifies that erasure blanked the payload and that a
  publish, hold, delay or attempt changed the working row, even when a
  trigger returns the previous row. Heartbeats count only renewed leases.
  Shutdown during the publishing mark returns the event without sending it.
- Outbox logs identify failures by SQLSTATE or category. Database and
  callback messages and the reason in an attempt's debug output could
  quote the event and are now omitted.
- The outbox rejects incomplete claims and detects skipped publishing marks,
  outcomes, retry delays and releases. A custom loop must use the claiming
  `Outbox` or a clone to report on the batch. Returning the same event twice
  in one batch writes one return.
- On all three job queues, a failed audit insert rolls back the cancellation,
  retry or release from review. An audit conflict returns an error. A job key
  occupied by another active job still returns `false`.
- `enqueue_all_on` uses a savepoint in a sqlx transaction. A failed batch
  leaves earlier work intact. Postgres and SQLite reject skipped inserts
  before returning a job id.
- The outbox rolls back an erasure interrupted between writes and preserves
  Postgres serialization errors. Retry the entire transaction on `40001`.
  Both sqlx and SeaORM report a payload insert skipped by the database.
- Rerun the outbox setup in a transaction, including after 0.6.0, to install
  the versioned time guards and verify that event and attempt writes update
  the working table. Older setup then fails with Postgres `42P13`
  and leaves active relays able to claim events.
- `BackgroundAsync` applies the worker timeout after any delay and logs
  failures and panics with the job id.
- Wrong-port 404s carry a request id and the default security headers, and
  appear in the request log.
- Multiple `SlowSpans` layers can observe one span. Nested entries count as
  busy until the last exit.
- SMTP readiness reports a failed NOOP as a retryable `Error::Noop`.
- Concurrent 401s leave the first refusal for the first 429. Shared client
  limits keep existing little-endian keys and use the same keys on big-endian
  hosts. On previously big-endian fleets, change versions at a window boundary
  because old address counts there use a different key.
- Waiting Postgres replicas release their snapshots between migration lock
  attempts so a concurrent index can finish on the replica holding the lock.
  The four Postgres adapters use Tokio timers for the wait.
- Diesel and SeaORM can check pending migrations from read-only connections
  on Postgres, MySQL and SQLite, even before the history table exists.
- SQLite Diesel pools share a named `mode=memory` database by default and
  honour an explicit `cache=private`.
- The in-process Redis substitute counts entry overhead toward its 32 MiB
  budget and returns false when deleting an expired key.
- Postgres, MySQL and SQLite workers can restore a schedule after the last
  replica running its replacement has been silent for `stale_minutes`.
- A request that finishes after sign-in replaced its session leaves the new
  session cookies intact, including when sign-in ran on another replica.
- The health probe rejects invalid control characters in the HTTP status line
  and reports invalid production settings even when a value is not UTF-8.
- Postgres and MySQL sqlx migration errors no longer leave locks on pooled
  connections.
- Nested validation failures reach models and forms, including list indexes.
  JSON response encoding errors follow the normal internal error path.
- Error logs keep request fields at warning and error levels.
- An unselected upload counts only as a part. Pagination links percent-encode
  raw UTF-8 paths and query strings.
- The service template checks each active image pin, so one valid digest cannot
  hide another image with a missing or malformed pin.

## [0.32.0] - 2026-12-27

This release covers `axa` 0.32.0, `axa-test` 0.23.0, `axa-mssql` 0.3.0,
`axa-postgres-job-queue` 0.8.2, `axa-mysql-job-queue` 0.6.5 and
`axa-sqlite-job-queue` 0.4.3.

### Changed

- SQL Server now uses `mssql` 5. Its public numeric conversions and connection
  string validation changed. See [Upgrading to 0.32](help/upgrading-to-0.32/index.md).
- Updated the lockfile, including Arrow 60.3, axum_session 0.23.3 and both
  curve25519-dalek patch lines. CI uses install-action 2.91.10, MySQL 26.7,
  RustFS 1.1.0 and SQL Server 2025. Compose gives each new database major its
  own volume.

### Fixed

- Readiness rechecks shutdown after asynchronous checks. The health CLI reads a
  bounded HTTP status line and accepts binary response bodies.
- Queue loop failures propagate immediately and cancel sibling loops in all three
  engines. The server reports worker failure even while HTTP is running.
- Preflight reports unsupported pool settings and validates template service secrets.
- Template builds use the selected package and lock, capture builder and timing
  evidence and check archive hashes. Weekly jobs verify released archives and
  reject incomplete digest comparisons. Runtime checks validate responses,
  diagnostics, permissions, DNS and volume contents.
- Database benchmarks isolate operations. HTTP benchmarks require the expected
  status and ignore ambient settings.
- A running job's shutdown timeout now starts at the stop signal even when HTTP drains.
- The service template refuses worker modes before binding when no queue is configured.
- Container scans require a valid CISA KEV catalog online and offline and reject
  incomplete or expired exceptions.
- Local publishing checks the exact main commit and CI result and verifies a signed
  tag before publishing. The tag is pushed after all crates succeed.

## [0.31.1] - 2026-12-26

This release covers `axa` 0.31.1 and `axa-test` 0.22.1. Every other crate keeps its
published version.

### Added

- **Rootless Podman `FROM scratch` containerization and policy enforcement**
  ([`spec/containerization-with-podman`](spec/containerization-with-podman/index.md),
  [`help/containerization-with-podman`](help/containerization-with-podman/index.md)):
  - Added multi-stage `templates/service-template/Containerfile` (digest-pinned Fedora 43
    builder -> static MUSL binary with `cargo-auditable` `.dep-v0` metadata -> `FROM scratch`
    runtime as `USER 65532:65532` with CA certificates, zoneinfo, executable-form
    `ENTRYPOINT` and `HEALTHCHECK`), `.containerignore`, `container-vuln-exceptions.json`,
    shared minimal Debian `mmdebstrap` + `buildah` recipe (`deploy/base/`), self-hosted
    replaceable `zot` OCI registry (`deploy/zot/`), lifecycle scripts
    (`bin/container-{build,test,scan,sign,verify,publish,cache,update-digests,test-independence}`),
    and weekly `container-rescan.yml` workflows.
  - Updated `templates/service-template/src/main.rs` to use `axa::cli::parse`,
    `axa::cli::answer`, `Command`, and `Settings::secret("SERVICE_API_KEY")` (`*_FILE`).
  - Added `bin/check-containers` (with `--selftest`), wired into `Makefile`, `justfile`,
    `.github/workflows/ci.yml`, and `tests/metadata_sync.rs`.

### Changed

- Hardened `podman-compose.yml` and `.devcontainer/` with fully qualified `@sha256:`-pinned
  images, human-readable version comments, loopback-only `127.0.0.1` port bindings,
  `no-new-privileges`, resource/PID limits, and removed unpinned devcontainer features.
- Eliminated `docker exec` from `.github/workflows/ci.yml`'s `sqlserver` job by auto-creating
  `axa_test` via `master` in `crates/axa-mssql/tests/mssql.rs` and
  `tests/other_databases.rs`, and added `docker`/`docker-compose` entries to
  `.github/dependabot.yml`.
- Dependencies and CI: updated `Cargo.lock` within the two-day publish age (`croner`
  5.1.2, `mssql` 4.2.0, `thiserror` 2.0.24, `uuid` 1.30.0, `zstd` 0.14.6) and bumped
  `taiki-e/install-action` to 2.91.5.

## [0.31.0] - 2026-12-25

**Run outbox setup before starting the new relay.** Services that manage
their own tables should also check the Postgres and SQLite queue indexes.
See [Upgrading to Axa 0.31](help/upgrading-to-0.31/index.md).

This release covers `axa` 0.31.0, `axa-test` 0.22.0, `axa-idempotency-key`
0.3.5, `axa-transactional-outbox` 0.6.0, `axa-postgres-job-queue` 0.8.1,
`axa-mysql-job-queue` 0.6.4 and `axa-sqlite-job-queue` 0.4.2.

### Fixed

- A claim for an idempotency key starts its lease after waiting for a release.
  A slow commit can no longer start a handler with an expired lease (A42).
- Postgres and SQLite queues refuse a broader unique index that can make an
  enqueue return the ID of a completed job (A43).
- Outbox leases start after decisions, and heartbeats continue during settlement
  and hand-back (A44, A45). A 24-hour hold survives clock changes (A49).
  The tenant ordering query now uses a matching expression index.
- Across all three queues a running replica skips a changed schedule (A46).
  Returning a job at shutdown respects the largest representable attempt
  number (A47). In the queues and outbox short retry delays keep doubling
  until the duration cap (A48).

## [0.30.0] - 2026-12-25

A fix for signed-in users being signed out, a faster Postgres job queue, `maud` 0.28, and
`cruet` 2. **A service whose migrations call
`axa::schema` must check its table names before it upgrades**, as some change.
[Upgrading to Axa 0.30](help/upgrading-to-0.30/index.md) says how, and what else to do.

This covers `axa` 0.30.0, `axa-test` 0.21.0, `axa-maud-templates` 0.2.0,
`axa-mysql-seaorm` 0.3.0, `axa-postgres-job-queue` 0.8.0, `axa-postgres-seaorm` 0.5.0,
`axa-sqlite-seaorm` 0.2.0, `axa-storage-with-apache-arrow-and-aws` 0.1.6, and
`axa-web-session` 0.4.1. Every other crate keeps its published version.

### Changed

- **The SeaORM schema helpers make other names from some words** (T-162, SEA-1, MYO-11,
  SLO-10), as they are on `cruet` 2. A reference to `people` makes `person_id`, where it made
  `people_id`; the table for `men` is `men`, not `mens`; and `Person` makes `people`, not
  `persons`. A database already migrated keeps its names, and a new one gets the others, so
  [compare the two schemas](help/upgrading-to-0.30/index.md#check-the-names-of-your-tables).
- **The Postgres job queue finds abandoned jobs through an index** (T-160, WRK-51).
  Recovery read the whole table three times every `maintenance_interval`, with every
  finished job kept for `retention_days`. `axa_queue_running` holds the running jobs alone,
  and takes each read from about 180 ms to under 1 ms on a million rows. Heartbeats stay as
  cheap as they were. `SETUP_STATEMENTS` is `[&str; 22]`, where it was `[&str; 21]`.
  `Queue::connect` makes the index. A service on `Queue::connect_existing` works without
  it, and gains it by [running the statements again](help/background-jobs/index.md#upgrading).
- **`axa-maud-templates` 0.2.0 is on `maud` 0.28** (T-162), which renames what this crate
  passes on. A service moves its own `maud` to 0.28 with it, and changes these names:

  | `maud` 0.27 | `maud` 0.28 |
  |---|---|
  | `Markup` | `Html` |
  | `PreEscaped("<b>")`, of a constant | `Html::from_already_escaped_const("<b>")` |
  | `PreEscaped(string)` | `Html::from_already_escaped(string)` |
  | `Render`, with `render_to(&self, buffer: &mut String)` | `ToHtml`, with `append_html_to(&self, output: &mut Output)` |

  `html_lazy!`, `HtmlLazy`, `Output`, and `display` are new, and passed on too. A value that
  is only `Display` can now be spliced in as it is, and is escaped (MAU-1).
- `axa-test` is on `jsonschema` 0.67, which is not in its interface.
- The minimum Rust is 1.99, two releases behind stable 1.101, in every crate, example, and
  the service template, and CI's minimum toolchain with it.

### Fixed

- **Requests sent at once with one session cookie no longer sign the user out** (SES-16).
  In `axa-web-session` 0.4.0, with sessions in a database, a page that sent several requests
  together could find its session gone, and its row deleted. `axum_session` counted requests
  that read the session at the same time as one, so the first to end took it from the others,
  and it emptied a session in use when another request joined. Requests with one cookie now
  take turns at reading and at writing the session, while their handlers run together, and
  keep each other's changes. **A service on 0.29 gets this by `cargo update`.** Sessions held
  in memory alone were not affected.
- The service template, nine guides, and two crates' READMEs ask for this version. They still
  named 0.28 or 0.27, so a new service began on an old version, and CI built the template
  against the published `axa` and not this repository's. A test now holds every
  requirement shown to this version. The guide from Loco names `validator` 0.21, which
  `axa` uses; a type deriving 0.20's `Validate` did not compile with `axa`'s extractors.
- `make ci-minimum-supported-rust-version` checks the versions it names where another cargo,
  such as Homebrew's, comes first on `PATH`. That one ignored the version asked for, and
  checked its own.

### Tests

- The table and column names that the SeaORM schema helpers make are held by a test in each
  crate (SEA-1, MYO-11, SLO-10), so that no later `cruet` changes one unseen. None failed
  when `cruet` 2 was tried (T-162).
- The MySQL and SQLite queues have the two heartbeat tests that only the Postgres one had
  (T-161): a run whose heartbeats hang, or all fail, stops two heartbeats before another
  worker may take its job. Both queues already did.
- The job queues are tested against a database that fails every statement for a while
  (WRK-52), a `LISTEN` connection that is dropped (WRK-42), a pool closed under a running
  job (WRK-47), and a retry that loses its unique key to a job being queued (WRK-33). None
  needed a change to the code (T-159).
- The same sweep of the Postgres and MySQL job queues and the Redis cache. Tests now hold
  that `Queue::connect` fails at once where the database refuses to make the tables, and
  waits only for a lock (WRK-50), and that the MySQL queue tells a missing unique index from
  a wrong one (MYQ-2) (T-163).
- The same sweep of nine crates that need Postgres or MySQL found one gap. Tests now hold
  that a connection URL's parameter names are compared once decoded, and that a malformed
  one is taken for the setting asked about (SQX-12, DSL-7, SOR-6, TOA-5) (T-163).
- The same sweep of `axa` itself: `check` is run as a process, with settings read from it
  (CLI-9), the refusal of `--environment` says the right thing for each command and name
  (CLI-17), and only an `accept-encoding` that nothing meets is dropped (MID-32) (T-163).
- A mutation sweep of the lines changed since 0.27.0, in the fifteen crates whose tests need
  no server, found 21 changes to the code that no test noticed. None was a fault. Tests now
  hold that the environment and Keycloak's settings are read from the process (ENV-1,
  KCK-21), that a mail server's answer that is not SMTP is never quoted (MAIL-10), that a
  finished request's session cookie is forgotten (SES-14), that a sign-in time may be 30
  seconds ahead and no more (SES-11), and that an in-memory SQLite queue keeps its
  connections (SQJ-8) (T-163).

## [0.29.0] - 2026-12-24

The last nine findings of the 22 December audit, named by their numbers there, and a way to
see a lost post-quantum key exchange. It is a minor version because a write that times out
answers `504`, where it was a `408` (A27).
[Upgrading to Axa 0.29](help/upgrading-to-0.29/index.md) says what to do.

This covers `axa` 0.29.0, `axa-test` 0.20.0, `axa-accepts-version-negotiation` 0.3.4,
`axa-cursor-pagination` 0.1.7, `axa-environment` 0.2.2, `axa-idempotency-key` 0.3.4,
`axa-keycloak-auth` 0.5.8, `axa-mysql-diesel` 0.3.4, `axa-mysql-job-queue` 0.6.3,
`axa-mysql-seaorm` 0.2.3, `axa-mysql-toasty` 0.4.3, `axa-opentelemetry` 0.1.5,
`axa-postgres-diesel` 0.4.5, `axa-postgres-job-queue` 0.7.5, `axa-postgres-seaorm` 0.4.4,
`axa-postgres-sqlx` 0.2.5, `axa-postgres-toasty` 0.4.2, `axa-redis-cache` 0.3.6,
`axa-sqlite-seaorm` 0.1.3, `axa-sqlite-sqlx` 0.1.3, and `axa-transactional-outbox` 0.5.5.
Every other crate keeps its published version.

### Added

- **`axa::tls::install_counting_provider` and `key_exchanges`** count the TLS key exchanges
  completed on each group, so that a connection that lost the hybrid `X25519MLKEM768` shows
  (SRV-25). A service calls the first one as the first line of `main` and publishes the
  second as a metric. Nothing changes for one that does not.

### Changed

- **`axa`: a write that times out answers `504`, not `408` (A27)** (MID-9). Chromium sends a
  request again, a `POST` too, when a `408` answers it on a connection it has used before, so
  the write could run twice. `GET`, `HEAD`, `OPTIONS`, and `TRACE` keep the `408`, and the
  `code` is `request_timeout` for both.
- **`migrate` and `revert` take turns (A23)** in the Diesel, SeaORM, and Toasty crates for
  Postgres and MySQL, as they did in the sqlx ones (DB-11). Replicas booting together could
  fail, each trying to make the same table. The lock is held on one connection beside the
  pool's.
- **`dangerously_recreate` drops the same things in every crate (A25)**: views too on MySQL,
  views and materialized views on Postgres, and enum types in `axa-postgres-toasty`. On
  Postgres it leaves what an extension owns, where it failed, and on SQLite it takes a
  full-text table with its shadow tables, where it failed.

### Fixed

- **`axa-postgres-job-queue`: a run that lost its job no longer undoes a retry made at the same
  moment (A33)** (WRK-9). A person's retry not yet committed was missed, and the job went
  back to `needs_review`.
- **`axa-mysql-job-queue`: sweeping stale or finished jobs no longer holds up new ones (A34)**
  (MYQ-5). The sweeps ran at MySQL's default isolation, which locks the gaps between rows.
- **`axa-transactional-outbox`: a claim whose decisions were slow is not taken for a dead
  relay's (A26)** (OBX-5).
- **Under `Router::nest`, version negotiation sees the whole path (A29)**, where a layer inside
  `nest("/api", ..)` checked nothing (VER-2), and an idempotency key tells `/v1/things` from
  `/v2/things` (IDM-3). `CursorPage::new` says to pass it `OriginalUri` there.
- **A setting that is not UTF-8 is a bad value, not an unset one (A35)** (CFG-13, ENV-1). An
  unreadable `APP_ENV` is now an unknown name, which is production-like, where a debug build
  took it for development.
- **`axa-postgres-sqlx`, `axa-postgres-seaorm`: a percent-encoded `options` or
  `application_name` in `DB_URL` is seen (A36)** (SQX-12), as in the Diesel and Toasty crates.

## [0.28.1] - 2026-12-23

Fixes for findings of the 22 December audit, named by their
numbers there. A service upgrades by changing the version, or with `cargo update`.

Two things that started before are now refused at boot: `--environment development` or
`test` where `APP_ENV` names a deployment (A19), and a Tera glob that matches no template
(A30).

This covers `axa` 0.28.1, `axa-mail` 0.1.8, `axa-mssql` 0.2.1, `axa-mysql-job-queue`
0.6.2, `axa-mysql-toasty` 0.4.2, `axa-openapi-docs` 0.1.5, `axa-opentelemetry` 0.1.4,
`axa-postgres-diesel` 0.4.4, `axa-postgres-job-queue` 0.7.4, `axa-postgres-sqlx` 0.2.4,
`axa-prometheus-metrics` 0.1.5, `axa-redis-cache` 0.3.5, `axa-request-rate-limit` 0.3.9,
`axa-sqlite-job-queue` 0.4.1, `axa-sqlite-seaorm` 0.1.2, `axa-sqlite-sqlx` 0.1.2,
`axa-storage-with-apache-arrow-and-aws` 0.1.5, `axa-tera-templates` 0.2.4,
`axa-transactional-outbox` 0.5.4, `axa-webhooks` 0.1.6, and `axa-test` 0.19.1. Every other
crate keeps its published version.

### Fixed

- **Job queues: a finished job's result is not lost to a database error that passes (A1).**
  It was written once, so a job that had finished while the database was busy stayed
  `running`, and was later marked for review or run again. It is now written until the
  database takes it, so `run_one` can wait as long as the database is away (WRK-47).
- **`axa-transactional-outbox`: one event that cannot be recorded no longer stops the relay
  (A2, A4).** A lost claim whose `record` failed was retried for ever ahead of every other
  event. When marking a publish as started failed, the rest of the batch stayed claimed and
  was charged an attempt (OBX-43).
- **Job queues: a job error holding a NUL byte is kept (A13)**, with U+FFFD in its place.
  Postgres refused it, and the job stayed `running` (WRK-47).
- **Job queues: a schedule that fails holds up no other (A14)**, and one whose job could never
  be queued is refused at boot (WRK-22, WRK-48).
- **Job queues: a service starts with a cron schedule that has run out (A15).** One limited to
  a year was refused at the first restart after its last time. It is now taken with a warning,
  and only a pattern that can never match is refused (WRK-39).
- **Job queues: a job claimed just as the process is told to stop is given back and not
  started (A41)** (WRK-49).
- **`axa-postgres-job-queue`: a booting replica cannot stop the queue (A12).** `connect` ran its
  DDL at every boot, and behind an open transaction it made every claim wait too. It now runs
  only where the setup changed, and never waits long for a lock (WRK-50).
- **`axa`: an `accept-encoding` nothing can meet no longer turns an answer into a `406` (A6)**
  after its handler ran (MID-32).
- **`axa`: a connection lost through Diesel answers `503`, not `500` (A7)** (DB-7).
- **`axa-mssql`: `command_timeout` no longer cuts off a migration (A8)**, which has a connection
  of its own, so the server must allow one beside the pool's (MSS-7).
- **`axa-postgres-sqlx`: `statement_timeout_ms` no longer cancels a background migration (A9)**
  (SQX-13).
- **`axa-sqlite-sqlx`, `axa-sqlite-seaorm`, `axa-sqlite-job-queue`: an idle in-memory database
  keeps its tables (A10)** (SLX-4, SLO-3).
- **`axa-postgres-diesel`: `sslmode=verify-full` and `verify-ca` connect (A11)** (DSL-9).
- **`axa-mail`: a conversation that breaks off part way is transient (A5)**, so a job tries
  again and does not drop the message (MAIL-9). A send the caller stops waiting for now runs
  to its end, where it could make the next message fail (MAIL-11). There is a new
  `Error::Stopped`, for one the runtime's shutdown cut off.
- **`axa-request-rate-limit`: a shared limit waits a second at most for its store (A3).** With
  Redis down, `WhenDown::Allow` held a request for over nine seconds. A store slower than
  `COUNT_TIMEOUT` now counts as down (RAT-19).
- **`axa-mysql-toasty`: the first TLS connection does not panic (A21)** in a build with both
  `ring` and `aws-lc-rs` (MYT-9).
- **`axa-test`: `Logs::assert_absent` finds a secret it used to miss (A18)**: one with a quote,
  a backslash, or a line break in it, and one on an outer span. A test may now fail that
  passed wrongly. Captured lines have a `spans` list (TST-8).
- **The background jobs guide and the skill said a `RetryAfter` delay is held in range (A20).**
  It is refused.
- **`axa`: a worker held back by a migrations check that keeps timing out says so (A24)**, once,
  as `migrations_check_timed_out`. It logged nothing (HLT-13).
- **`axa`: an `X-Forwarded-For` entry with a port is read (A28)**, as `203.0.113.9:51234` or
  `[2001:db8::1]:51234`. Every client behind a proxy that writes one shared the proxy's
  address, and so its rate limit (CLT-2).
- **`axa-redis-cache`: a very large TTL is stored (A31)**, for the longest Redis takes. It was
  accepted, and then every write failed (RDS-1).
- **`axa-openapi-docs`: `drift` does not report an `x-` extension as a route (A32)** (OAP-7).
- **`axa-storage-with-apache-arrow-and-aws`: local storage syncs a file to the disk before it
  takes the object's name (A37)**, so a power cut cannot leave an empty object. A `put` waits
  for the disk (STO-3).
- **`axa-webhooks`: the error for an id says that it may not hold a `.`** (WHK-1).
- **The service template's CI and dev container work (A22).** Its release job may write the
  release, its actions are pinned to a commit, `Cargo.lock` is committed and held to, and the
  dev container has an image that exists. A service made from the template should copy
  `.github/`, `.devcontainer/`, and `.gitignore` again. Axa's own dev container builds too.
- CI: a step that reads a list of features fails when the list is empty (A38), `axa-mssql`'s
  dependencies are checked for another TLS stack (MSS-1), and `zizmor` checks the service
  template's workflow.
- A GitHub release is made only once every crate is on crates.io (A39).
- `just` has the recipes the maintainer skill says it has (A40).

### Changed

- **`axa-tera-templates`: `Templates::from_glob` refuses a glob that matches no file (A30)**, as
  it does when the directory is missing, where every page then failed to render (TRA-6).
- Dependencies: the lockfile is updated within the two-day publish age, including `tokio`
  1.55.0, `mssql` 4.1.0, `object_store` 0.14.3, and `croner` 5.1.0. `humantime` is gone, and
  with it the exception for RUSTSEC-2026-0542.
- **`axa`: `--environment development` or `test` is refused where `APP_ENV` names a deployment
  (A19)**, such as `production` or `staging`, for `start`, `db`, `task`, and `check`. The flag
  turned off production's rules, such as TLS to the database. The message says what
  disagrees and how to fix it. Set `APP_ENV` itself to run such a build as a test (CLI-17).
- **`axa-prometheus-metrics`: requests with no answer are counted (A16)**, with a `status` of
  `cancelled` or `panic`. A query that adds up every status now includes them (PRM-2).
- **`axa-opentelemetry`: the request duration histogram has bounds in seconds (A17)**, from 0.005
  to 10. Its own were for milliseconds, so every request under five seconds fell in one
  bucket. A dashboard that names bucket bounds needs the new ones (OTL-6).

## [0.28.0] - 2026-12-23

This is a security release, and every service should take it. It covers `axa` 0.28.0,
`axa-web-session` 0.4.0, `axa-http-client` 0.2.5, `axa-keycloak-auth` 0.5.7,
`axa-mail` 0.1.7, `axa-paseto-auth` 0.8.1, `axa-redis-cache` 0.3.4,
`axa-request-rate-limit` 0.3.8, `axa-storage-with-apache-arrow-and-aws` 0.1.4,
`axa-transactional-outbox` 0.5.3, and `axa-test` 0.19.0. Every other crate keeps its
published version. One public type changed, what `axa_web_session::layer` returns:
[Upgrading to Axa 0.28](help/upgrading-to-0.28/index.md) says what to do.

### Security

- **`axa-web-session`: signing out ends the session on every replica.** With a database, a
  replica kept the sessions it had seen in memory, so one signed out or changed on another
  replica went on working there until that copy expired. A request the client dropped part
  way could also stop a later sign-out from deleting the row, and one still running at
  sign-out could write the session back. No session now stays in memory between requests,
  and a sign-out deletes the row itself (SES-4, SES-14). A session whose row cannot be read
  is kept and answers `503`, where it was replaced with an empty one, and so is a sign-out
  the database refuses (SES-15). A request with a session cookie costs about three short
  queries.
- **`axa`: `DB_URL` is refused in production unless every driver would read it as private.**
  `?hostaddr=127.0.0.1` or `?host=localhost` beside a remote address, or `sslmode` and
  `ssl-mode` that disagree, passed as local or as TLS though some drivers connect to the
  remote address in the clear. A `PGHOSTADDR` naming another machine is refused too, with a
  local Postgres `DB_URL` (CFG-24).
- **`axa-http-client`: an ISATAP address is judged by its prefix too.** A public IPv4 address
  in its last 32 bits let through a 6to4 prefix holding a loopback, link-local, or private
  address (OUT-1).
- **`axa-keycloak-auth`: the realm's keys are fetched over `https` alone.** A discovery
  document or a redirect could name an `http` address. Redirects are no longer followed,
  and a fetch has 30 seconds (KCK-23).
- **`axa-keycloak-auth`: a PASETO with a blank subject is refused**, as a Keycloak token with
  one already was, whatever the service's verifier says (KCK-6).
- **Passwords no longer reach errors and `Debug` text in these cases.** One holding `?` or
  `#` unescaped, in `axa`, `axa-redis-cache`, and `axa-keycloak-auth`; `pass` in a Redis
  `unix:` URL; and a secret set as `NAME_FILE` in place of `NAME`, whose error now names the
  variable and not its value (CFG-17, CFG-29, RDS-10, KCK-24).
- **`axa-request-rate-limit`: a lockout inside another limiter keeps its own answer.** The
  outer one overwrote the inner refusal's `Verdict` and `ratelimit-*` headers with ones that
  said the request was allowed, so an audit of refusals missed it (RAT-13).
- **`axa-request-rate-limit`: a shared count on Postgres cannot be set back.** A statement
  that waited for its row from one window into the next reset the new window to 1 (RAT-17).
- **`axa-transactional-outbox`: a temporary table cannot stand in for the attempts.** A
  database user able to update payloads could make its own `axa_outbox_attempts`, and
  so blank a payload never erased (OBX-30).
- **`axa-storage-with-apache-arrow-and-aws`: production refuses S3 with
  `AWS_ALLOW_INVALID_CERTIFICATES` on** (STO-2).
- **`axa`: an error is one line in the log.** A line break or control character inside one
  could forge a log line. It becomes a space (ERR-7).
- **`axa`: a client that leaves before it is accepted no longer holds others up.** Each one
  stopped the server accepting for a second (SRV-19).
- **`axa-mail`: an error shows a refusal's code and not what the mail server said**, which
  often quotes the recipient's address (MAIL-10).
- Lockfile: `rusty_paseto` 0.10.2, for RUSTSEC-2026-0714. `axa-paseto-auth` is not affected:
  `authentication-verifier` checks the claims itself and uses none of the parser at fault.

### Changed

- **`axa_web_session::layer` answers a `Stack` of `SignInDeadline` and `SessionScope`**, where
  the second was `SessionLayer`. A service that passes it to `Router::layer` changes
  nothing. One that names the type changes the name.
- `axa-web-session` depends on `tracing` directly. It was already in the tree.

### Upgrading

- **Outbox:** the fix is in a trigger function in the database. `Outbox::connect` replaces
  it at boot. A service that uses `connect_existing` runs the statements of its setup
  migration again, in a new migration.
- **Keycloak:** take any user and password out of the configured URL, which is now refused,
  and point it at the address the realm answers on, not one that redirects there.
- **`DB_URL`:** if production now refuses it, name the one address meant, or demand TLS.
- **Mail:** code that read an address or a server's words out of an error's text or its
  source matches `Error::Smtp` instead.

## [0.27.1] - 2026-12-20

This covers `axa` 0.27.1, `axa-mysql-job-queue` 0.6.1, and `axa-test` 0.18.1. Every other crate keeps its published version. Nothing in `axa`'s public Rust signatures changed: a service upgrades by changing the versions.

### Fixed

- Docs: [`help/post-quantum-cryptography`](help/post-quantum-cryptography/index.md) no longer lists `mssql` among features that build `ring` (`mssql` 4 moved to `aws-lc-rs` in 0.27.0), matching SRV-24.
- **`axa-mysql-job-queue`: a unique index of the right name and the wrong shape is refused
  at boot (T-151).** `Queue::check`, and so `connect_existing`, looked only for a unique
  index named `axa_queue_unique`, and setup makes none where that name is taken. One with a
  column more, such as the job's id, passed, and then one `NewJob::unique` key could be
  queued twice without an error. Now `check`, `connect`, and `connect_existing` ask for a
  unique index on the whole of `name` and `unique_slot` and nothing else (MYQ-2). A queue
  whose index is right sees no change. One whose index is wrong no longer starts:
  `Queue::check` documents how to find keys queued twice and make the index again.
- CI's checked-arithmetic step had no `rg` to run and passed regardless. The lint job now
  installs it, and the step fails if it cannot search (T-156). No library code was at fault.
- `bin/mutants-diff`, and so CI's mutation job, looked for mutants in `axa` alone, so a
  change to a subcrate was never tested, and failed the job when nothing in `axa` changed
  with it (T-157). It now covers the workspace, and leaves out, with a warning, the crates
  whose tests need a database or Redis server. A change to tests alone no longer fails.

### Added

- The multi-tenant example compares a reviewed table of its operations with the routes it
  mounts, both ways, and sends each as every kind of caller (T-147). Its Postgres test now
  checks that the owner's stored row is unchanged after another tenant's refused writes.
- Docs: the [deployment checklist](help/security-checklist/index.md) has a service with
  private and public route groups, saying which answers may be cached, and how a
  session-only route refuses a write that does not say where it came from (T-148).
- Docs: [Where the idempotency layer goes](help/idempotency-keys/index.md) shows how to
  issue a secret once, with no copy of it in the service's table or the layer's (T-149).
- Docs: the [examples](docs/examples/index.md) show field errors held to a budget when a
  caller chooses the fields (T-150). Each of these three listings is a file the tests run,
  and a test fails if the page and the file differ.

- A test records when the body limit applies (T-145): an extractor refuses one byte over
  before its handler runs, a handler reading the body itself is refused as it reads, and
  a handler that never reads the body answers whatever size it declares. MID-7 now says
  so, and that the limit cannot keep such a handler's side effects from happening.
- A test, `tests/panic_output.rs`, runs a panicking handler in a child process with
  stdout and stderr apart (T-146). The answer is a `500` with the request id and the
  security headers, the log has `handler_panicked` with the request id, and neither
  quotes the panic. Rust's default panic hook still writes the text to stderr, as Axa
  installs none: MID-6 now says so, and the [deployment checklist](help/security-checklist/index.md)
  asks a service to collect stderr as a log, or set its own hook, and to keep request
  values out of panic messages.

### Changed

- Docs: the guides for Actix Web, Loco, Poem, Rocket, and Topcoat users no longer send a
  reader elsewhere for what Axa now has, such as mail, storage, uploads, shared rate
  limits, and the cross-site write guard. Each page under `spec/compare/` says the date
  its view of Axa is from.

- **A request method outside the nine standard ones is logged as `_OTHER` (T-144).** The
  request span's `method` field, in both its forms, and the warning for a replaced
  plain-text answer (ERR-22) name `GET` to `PATCH` as before and any other method as
  `_OTHER`, as the metrics crates already label it. A method is any token a client
  sends, so before this a client could write text of its own into every line, and fill
  the 1,024 warnings ERR-22 remembers so a real one was never written. The handler still
  sees the method as sent. A log query that searched Axa's lines for a custom verb now
  finds `_OTHER`; the verb itself is in a proxy's access log.
- Dependencies and CI: `axa-test` takes `jsonschema` 0.66; lockfiles updated within the
  7-day cooldown (including `jiff` 1.1.1, `hyper-util` 0.1.22, `rustls` 0.23.49,
  `aws-lc-rs` 1.20.0, `tokio` 1.54.2, `redis` 1.8.5, and `croner` 5.0.2); CI and release
  workflows use `taiki-e/install-action` 2.91.0.
- Benchmarks and coverage reports refreshed in `docs/benchmarks/` and
  `docs/coverage/llvm-cov.json`.

## [0.27.0] - 2026-12-14

This covers `axa` 0.27.0, `axa-mssql` 0.2.0, `axa-paseto-auth` 0.8.0, and `axa-test` 0.18.0. Every other crate keeps its published version. It is a minor release because `mssql` 4 and `authentication-verifier` 0.10 are in these crates' APIs: see [Upgrading to Axa 0.27](help/upgrading-to-0.27/index.md).

### Added

- `axa::cli::exit_code` gives a `main` its exit status and writes a refused start as
  one line, `error: ` and the message, where a `main` that returns a `Result` prints
  Rust's debug form, `Error: Message("...")` (CLI-16). Every example, the quick start,
  and the service template now use it (T-137).
- Docs: a [tutorial](docs/tutorial/index.md) that reads through the to-do API example
  on Postgres part by part, for after the quick start. Its listings are held to the
  example by a test, and its responses are from a real run.
- Docs: [A FIPS 140 build](help/fips-140/index.md) says what a validated module would
  cover in a service on Axa (its outbound TLS), which features keep cryptography
  outside it, and what the build takes. Builds by hand on macOS and Linux kept the
  FIPS provider through `axa::tls::install_provider` and still offered
  `X25519MLKEM768`. Nothing in CI builds it.
- Docs: `axa-openapi-docs` shows how to serve the OpenAPI document alone, for a
  network that reaches no public CDN, where the Swagger UI page stays blank.
- `bin/docs-listings`, and a CI step that runs it, compiles every Rust listing in the
  pages under `docs/` and `help/` against this repository's `axa`, so a listing that
  names an API which is gone fails a build. `make docs-listings` runs the same.
  Twenty-nine listings in the guides that were marked as fragments are now compiled,
  with stand-ins for a reader's own code kept in comments the page does not show.
- **Releases are published from CI with crates.io trusted publishing, under a signed
  tag (T-133).** `bin/publish --tag <commit>` signs the tag with `git tag -s`, checks it
  against `.github/allowed_signers`, and pushes it. The new `publish.yml` workflow, in a
  `release` environment that waits for the owner's approval and admits only `v*` tags,
  checks the signature, that the commit is on `main` and passed CI, and the version,
  then publishes with a crates.io token that lasts for the job. No long-lived crates.io
  token is used. `bin/trusted-publishing` sets up each crate on crates.io, and
  `bin/publish --local` keeps the old way as a fallback. `SECURITY.md` says how to check
  a tag.

### Changed

- **`axa-mssql` takes `mssql` 4, and `axa-paseto-auth` and `axa-test` take
  `authentication-verifier` 0.10 (T-122).** Both are major versions of crates whose
  types are in these crates' APIs (`axa::mssql::Client`, the verifier and policy a
  `Guard` is built from), so `axa-mssql` 0.2.0, `axa-paseto-auth` 0.8.0,
  `axa-test` 0.18.0, and `axa` 0.27.0 are minor releases. Under `mssql` 4,
  `axa-mssql`'s `Manager` is also no longer `UnwindSafe` or `RefUnwindSafe`. A service that names either crate
  itself moves to the same version. Neither needed a change to Axa's code.
  - `mssql` 4 uses aws-lc-rs and builds no `ring`, so the `mssql` feature now
    builds none (SRV-24): only `keycloak`, `paseto`, and `postgres-toasty` do, and
    the CI check and `deny.toml` say so. It also makes its enums
    `#[non_exhaustive]`, lowers `Query::MAX_PARAMETERS` to 2098, counts
    `rows_affected()` only for statements that report a count, and refuses a
    malformed UTF-16 string instead of replacing the bad character. Below
    `Encrypt=strict` it still negotiates TLS 1.2, as the post-quantum guide says.
  - `authentication-verifier` 0.10 prefers `X25519MLKEM768` on its key-set fetch
    and no longer uses `ring` for the Keycloak client's TLS. Its token checks are
    unchanged.

### Fixed

- `bin/mutants-diff` failed a pull request whose Rust changes were only comments, as if
  the diff's paths were wrong, and one whose Rust changes were only in the examples or
  the template, which are outside the workspace. It now leaves out those projects, and
  fails only when added workspace code matches no mutant.
- Docs: the guide for moving from Loco told the reader to ask `/_health`, which is a
  `404`: the path is `/_health/live`. A listing in the SeaORM guide derived
  `Deserialize` without importing it.
- `bin/publish --allow-publish-age` now covers the whole run. In the 0.26.1 release it
  covered `axa` and `axa-test` alone, and the run stopped at the first subcrate that
  depends on `axa-problem`, whose asked-for version was 33 hours old. The script also
  waits and tries again when crates.io answers 429, which a release of every crate meets
  after about 35 crates.

## [0.26.1] - 2026-12-10

This covers `axa` 0.26.1 and every subcrate, each released for the licence change: `axa-accepts-version-negotiation` 0.3.3, `axa-api-tokens` 0.1.2, `axa-cursor-pagination` 0.1.6, `axa-environment` 0.2.1, `axa-http-client` 0.2.4, `axa-idempotency-key` 0.3.3, `axa-keycloak-auth` 0.5.6, `axa-mail` 0.1.6, `axa-maud-templates` 0.1.1, `axa-minijinja-templates` 0.1.3, `axa-mssql` 0.1.2, `axa-mysql-diesel` 0.3.3, `axa-mysql-job-queue` 0.6.0, `axa-mysql-seaorm` 0.2.2, `axa-mysql-sqlx` 0.2.2, `axa-mysql-toasty` 0.4.1, `axa-openapi-docs` 0.1.4, `axa-opentelemetry` 0.1.3, `axa-paseto-auth` 0.7.6, `axa-postgres-diesel` 0.4.3, `axa-postgres-job-queue` 0.7.3, `axa-postgres-seaorm` 0.4.3, `axa-postgres-sqlx` 0.2.3, `axa-postgres-toasty` 0.4.1, `axa-problem` 0.2.2, `axa-prometheus-metrics` 0.1.4, `axa-redis-cache` 0.3.3, `axa-request-rate-limit` 0.3.7, `axa-sqlite-diesel` 0.1.1, `axa-sqlite-job-queue` 0.4.0, `axa-sqlite-seaorm` 0.1.1, `axa-sqlite-sqlx` 0.1.1, `axa-storage-with-apache-arrow-and-aws` 0.1.3, `axa-tera-templates` 0.2.3, `axa-test` 0.17.1, `axa-tracing` 0.1.3, `axa-transactional-outbox` 0.5.2, `axa-web-session` 0.3.5, `axa-webhooks` 0.1.5. `axa-mysql-job-queue` 0.6.0 and `axa-sqlite-job-queue` 0.4.0 are minor releases, as their startup check now refuses tables made by older versions until they are migrated: see their entries under Fixed.

### Added

- Docs: [Axa in regulated services](help/regulated-services/index.md), for a clinical,
  hospital, or government service: the controls Axa gives with the requirement ids to
  cite, what stays with the service, hazards for a hazard log, and what Axa does not do.
  It claims no compliance (T-127).
- A CycloneDX bill of materials for `axa` with every feature: `bin/sbom` writes it, CI
  makes it on every change, and a release carries it from this version on. The service
  template's CI makes one for the service (T-132).
- `bin/publish` is the release script, in the repository: subcrates, then `axa`, then
  `axa-test`, then the tag, from the commit CI passed on (T-133).
- `axa-openapi-docs`: the Swagger UI page holds the viewer in a `main` landmark, and
  tells a reader whose browser runs no scripts where the OpenAPI document is (OAP-10,
  T-130).

### Security

- `axa-mail` requires `lettre` 0.11.26, for RUSTSEC-2026-0665 to 0669: path traversal in
  `FileTransport::read`, SMTP command injection, header-name injection, quadratic
  line-ending conversion, and predictable MIME boundaries on wasm. `axa-mail` uses the
  file transport and re-exports `lettre`'s message types, so a service that uses
  `axa-mail` should take this release. It brings `email-encoding` 0.4.4, which
  `lettre` 0.11.26 requires (T-121).

### Changed

- Licence: every crate now offers CC-BY-SA-4.0 in place of CC-BY-NC-SA-4.0, beside MIT,
  Apache-2.0, BSD-3-Clause, GPL-2.0-only, GPL-3.0-only, and OGL-UK-3.0. Commercial use
  is allowed under all seven.
- Postgres 19: CI, `podman-compose.yml`, and the service template run
  `postgres:19-alpine`. The image will not start on Postgres 18 data, so compose now
  mounts a new `postgres_19_data` volume and leaves `postgres_data` for `pg_upgrade` or
  removal. Postgres 19.0 still defaults `ssl_groups` to `X25519:prime256v1`, so it
  offers the hybrid key exchange only once set (SRV-23).
- Dependencies: `axa-test` takes `jsonschema` 0.65. The lockfile takes `serde` 1.0.230
  in place of 1.0.229, which was yanked (T-122).

- Docs: the rustdoc of `axa::boot`, `axa::worker`, `axa::task`, and `axa-test`, and the
  [Choosing a database](help/choosing-a-database/index.md) guide, now say which APIs take
  an explicitly named `AppContext<D>` and which take only the default database type,
  with a workaround for each. No signature changed (T-115).

### Fixed

- Docs: the [quick start](docs/quickstart/index.md) did not compile. Every Rust listing
  in it is now copied from `examples/basic-service`, and a test fails when they differ
  (T-126).
- Docs: the listings under `docs/` named APIs that do not exist, and few compiled. The
  [examples and recipes](docs/examples/index.md), [configuration](docs/configuration/index.md),
  [features](docs/features/index.md), [choosing features](docs/choosing-features/index.md),
  and [architecture](docs/architecture/index.md) pages are corrected against the code.
  The configuration reference gains `HTTP_HSTS`, `HTTP_PERMISSIONS_POLICY`,
  `PROXY_PROTOCOL_FROM`, and `SHUTDOWN_DRAIN_SECONDS`, and each diagram has a description
  in words (T-129).
- Docs: the [documentation index](docs/README.md) lists every guide, in the order a
  newcomer needs them (T-131).

- `axa-postgres-job-queue`, `axa-mysql-job-queue`, `axa-sqlite-job-queue`: a queue whose
  every shutdown sender is dropped while the value is still `false` now stops, before
  taking new work and while waiting between rounds, instead of polling its database with
  no delay; a job already running still finishes (WRK-46, T-113).
- `axa-postgres-job-queue`, `axa-mysql-job-queue`, `axa-sqlite-job-queue`: `Queue::limit`
  holds a limit to between one and `Semaphore::MAX_PERMITS`, so `usize::MAX` no longer
  panics at registration (WRK-2, T-118).
- `axa-transactional-outbox`: a relay whose every shutdown sender is dropped now stops
  before the next event of a batch as well as between rounds. With a backlog it finishes
  the publish in progress, gives the rest of the batch back charged nothing, and claims
  no more, where before it published the rest and kept claiming (OBX-17, T-114).
- `axa::health`: `Checks::add`, `Checks::migrations`, and `Checks::time_limit` now give
  the probes they affect fresh cached answers, so a configuration built from a shared base
  no longer reuses the base's readiness or startup success. A router whose migrations are
  pending answers `503` until its own callback succeeds. Request-time clones of a finished
  configuration still share their answers (HLT-12, T-117).
- `axa-mysql-job-queue`: tables made by 0.5.0 or earlier kept `utf8mb4_bin`, which pads
  with spaces, on every text column and index, so unique keys `invoice` and `invoice `
  returned one job id and two such schedule names were one schedule. The new
  `UPGRADE_COLLATION`, now the eleventh of `SETUP_STATEMENTS` (`[&str; 11]`), converts
  `axa_queue` (the generated `unique_slot` and its unique index included),
  `axa_schedule`, and `axa_job_acts` to `utf8mb4_0900_bin` where
  `information_schema` shows another collation, and `Queue::check` and
  `connect_existing` refuse a text column not yet converted (`MYQ-5`, `T-112`). To
  upgrade:
  - `Queue::connect` converts the tables at boot. A service on `connect_existing` runs
    `SETUP_STATEMENTS` again in a migration before it deploys. Converting copies each
    table, so it takes time on a long `axa_queue`.
- `axa-sqlite-job-queue`: files made by 0.3.0 or earlier kept the older declarations of
  `axa_queue` and `axa_job_acts`, without the checks that refuse a NUL character in a
  tenant id, a unique key, or an act's `by` and `reason`. The new `ADD_NUL_CHECKS`
  rebuilds both tables in one transaction, keeping their rows, the acts' ids and
  sequence, the indexes, and the append-only triggers; `Queue::connect` runs it in its
  setup transaction, and `Queue::check` and `connect_existing` refuse a file without
  the checks (`SQJ-2`, `T-116`). To upgrade:
  - A service on `connect_existing` runs `ADD_NUL_CHECKS` once in a migration, in order
    and in one transaction, after `ADD_SAFE_TO_REPEAT` where that was needed. A row that
    already holds a NUL character fails the rebuild, which then changes nothing.

## [0.26.0] - 2026-12-08

This covers `axa` 0.26.0 (now publishing the `sqlite-sqlx`, `sqlite-seaorm`, and `sqlite-diesel` features on crates.io), `axa-test` 0.17.0, the initial crates.io releases of `axa-sqlite-sqlx` 0.1.0, `axa-sqlite-seaorm` 0.1.0, and `axa-sqlite-diesel` 0.1.0, plus `axa-accepts-version-negotiation` 0.3.2, `axa-idempotency-key` 0.3.2, `axa-keycloak-auth` 0.5.5, `axa-mail` 0.1.5, `axa-minijinja-templates` 0.1.2, `axa-mysql-job-queue` 0.5.2, `axa-mysql-toasty` 0.4.0, `axa-openapi-docs` 0.1.3, `axa-paseto-auth` 0.7.5, `axa-postgres-job-queue` 0.7.2, `axa-postgres-toasty` 0.4.0, `axa-problem` 0.2.1, `axa-redis-cache` 0.3.2, `axa-request-rate-limit` 0.3.6, `axa-sqlite-job-queue` 0.3.2, `axa-storage-with-apache-arrow-and-aws` 0.1.2, `axa-tera-templates` 0.2.2, `axa-transactional-outbox` 0.5.1, `axa-web-session` 0.3.4, and `axa-webhooks` 0.1.4. To upgrade, read [Upgrading to Axa 0.26](help/upgrading-to-0.26/index.md).

### Added

- Published `axa-sqlite-sqlx`, `axa-sqlite-seaorm`, and `axa-sqlite-diesel` `0.1.0` on crates.io alongside `axa`'s `sqlite-sqlx`, `sqlite-seaorm`, and `sqlite-diesel` features now that `sqlx` `0.9.1` and `libsqlite3-sys` `0.40.0` retire `RUSTSEC-2026-0459`.

- `axa-request-rate-limit`: added `Store::connect_redis` installing the `aws-lc-rs` crypto
  provider for `rediss://` URLs and a `post-quantum-cryptography` feature wired from
  `axa`'s `post-quantum-cryptography` feature.
- `axa-web-session`: added `persist(&session)` for opt-in custom state that remains stored
  across `Session::renew()`.
- `axa-sqlite-job-queue`, `axa-postgres-job-queue`, `axa-mysql-job-queue`: added
  `ScheduleInfo::ended_at` for exhausted bounded cron schedules (plus
  `axa_sqlite_job_queue::ADD_SCHEDULE_ENDED`).
- Tooling: added `bin/test-ignored` covering all ignored DB/Redis/MSSQL/S3 suites,
  `--shard K/N` support in `bin/semver` (used across 3 shards in CI), workspace-wide
  40-package reporting in `bin/llvm-cov` (`SUMMARY_ONLY=1` and `WORKSPACE_FAIL_UNDER`),
  and `--all-features --profile=mutants` defaults in `bin/mutants-diff`.
- `axa::queue`: added `warn_if_unserved_for<D>(&AppContext<D>, ...)` alongside
  `warn_if_unserved` for services naming an explicit database pool type `D`.

### Changed

- `axa::tls` & docs: updated `SRV-23` and the post-quantum guide for `rustls` 0.23.48, whose
  `aws-lc-rs` provider now places `X25519MLKEM768` first in `DEFAULT_KX_GROUPS` even
  without `prefer-post-quantum`.
- `axa-postgres-toasty` & `axa-mysql-toasty` (`0.4.0`): upgraded `toasty` and `toasty-core`
  from `0.11` to `0.12` (unlocking `sqlx` `0.9.1` and retiring `RUSTSEC-2026-0459`, `T-60`).
- `axa-postgres-sqlx` & `axa-postgres-seaorm`: `sqlx` `0.9.1` automatically retries stale
  prepared statements (`0A000`) outside transactions, while transactional stale plans
  continue to retire older pooled connections and answer `503` (`SQX-11`, `SOR-7`,
  `DB-10`).
- `axa-web-session`: replaced linear fresh-ID scans with an O(1) bounded `FreshIds` set,
  and stopped calling `session.renew()` on expired requests in opt-in mode.

### Fixed

- `axa-idempotency-key`: kept heartbeat lease renewal active while collecting response
  bodies and settling the key in `settle` (`IDM-11`).
- `axa-sqlite-job-queue`, `axa-postgres-job-queue`, `axa-mysql-job-queue`: committed the
  final occurrence of bounded cron schedules (`TimeSearchLimitExceeded` -> `ended_at`) so
  sibling schedules keep running, supervised synchronous panics before returning a future
  in `handle` and `handle_with_tenant`, recovered out-of-band deleted schedule rows on the
  next tick, defaulted `due_at` via `COALESCE(..., UTC_TIMESTAMP(6))` in MySQL
  `SCHEDULE_SEEN` when switching a `cron` schedule back to `Schedule::every` without
  `first_at`, and guarded `MARK_LOST` against clobbering operator-released jobs.
- `axa-transactional-outbox`: moved publisher closure invocation inside the spawned task in
  `Outbox::run` (`OBX-11`), polled `HEARTBEAT` on a dedicated single-connection
  `heartbeat_pool` without blocking `publish_timeout` or starving `settle` (`OBX-12`),
  continued sealed-payload scanning past page 8 in `Outbox::run` and reset `scan_from` in
  `Outbox::opening` (`OBX-34`), rebuilt legacy 3-column `axa_outbox_owed_line` indexes in
  `OWED_LINE`, locked triggers safely to `TG_TABLE_SCHEMA` (`SET search_path = pg_catalog`)
  for non-`public` schemas (`OBX-39`), wrapped `erase` in `SAVEPOINT axa_outbox_erase`
  for `REPEATABLE READ`/`SERIALIZABLE` callers (`OBX-42`), and removed the sub-interval
  `acquire_timeout` from `Outbox::open`'s lazy `heartbeat_pool` so slower initial
  PostgreSQL connections can establish before reporting in (`OBX-5`).
- `axa` & `axa-webhooks`: returned complete `413` problem responses (`payload_too_large` /
  `webhook_body_too_large`) when compressed wire or decoded bodies exceed limits (`MID-29`,
  `WHK-5`).
- `axa-storage-with-apache-arrow-and-aws`: staged local writes as `#stage#{number}` and
  dropped the handle before renaming so 254- and 255-byte component names succeed (`STO-4`).
- `axa-paseto-auth`: rejected empty or whitespace-only `sub` claims in `Guard::claims`
  (`PST-3`).
- `axa-web-session`: preserved existing unsigned development session cookies across
  `Session::renew()` while still blocking bare `store=true` cookie persistence (`SES-11`).
- Dependencies: raised `serde_json = "1.0.157"` in all manifests and updated `Cargo.lock`
  for `RUSTSEC-2026-0649` and `RUSTSEC-2026-0650`; upgraded `sqlx` to `0.9.1` and
  `libsqlite3-sys` to `0.40.0` (retiring `RUSTSEC-2026-0459` from `.cargo/audit.toml` and
  `deny.toml`, `T-60`); updated `croner` to `5.0.1`, `jsonschema` to `0.63.2`, and
  `taiki-e/install-action` to `v2.90.11`.

## [0.25.0] - 2026-12-06

This covers `axa` 0.25.0, `axa-test` 0.16.0, and `axa-accepts-version-negotiation` 0.3.1, `axa-api-tokens` 0.1.1, `axa-cursor-pagination` 0.1.5, `axa-http-client` 0.2.3, `axa-idempotency-key` 0.3.1, `axa-keycloak-auth` 0.5.4, `axa-mail` 0.1.4, `axa-minijinja-templates` 0.1.1, `axa-mssql` 0.1.1, `axa-mysql-diesel` 0.3.2, `axa-mysql-job-queue` 0.5.1, `axa-mysql-seaorm` 0.2.1, `axa-mysql-sqlx` 0.2.1, `axa-mysql-toasty` 0.3.1, `axa-openapi-docs` 0.1.2, `axa-opentelemetry` 0.1.2, `axa-paseto-auth` 0.7.4, `axa-postgres-diesel` 0.4.2, `axa-postgres-job-queue` 0.7.1, `axa-postgres-seaorm` 0.4.2, `axa-postgres-sqlx` 0.2.2, `axa-postgres-toasty` 0.3.1, `axa-redis-cache` 0.3.1, `axa-request-rate-limit` 0.3.5, `axa-sqlite-job-queue` 0.3.1, `axa-storage-with-apache-arrow-and-aws` 0.1.1, `axa-tracing` 0.1.2, `axa-transactional-outbox` 0.5.0, `axa-web-session` 0.3.3, `axa-webhooks` 0.1.3. No other crate is published. To upgrade, read [Upgrading to Axa 0.25](help/upgrading-to-0.25/index.md). The published `axa` lacks the `sqlite-*` features, as the SQLite crates stay unpublished, except `axa-sqlite-job-queue`.

### Added

- `post-quantum-cryptography` feature, off by default: TLS 1.3 connections prefer the
  hybrid `X25519MLKEM768` (SRV-23). `axa-http-client`,
  `axa-storage-with-apache-arrow-and-aws`, `axa-postgres-diesel`, `axa-mysql-diesel`,
  and `axa-redis-cache` have a feature of the same name. SQL Server stays classical
  unless it is reached with `Encrypt=strict`. See `help/post-quantum-cryptography`.
- Parameterized `AppContext<D = Db>` and introduced `PingDb` in `axa::context` so
  services can hold an explicit database pool type without feature-unification
  conflicts while keeping existing `AppContext` signatures unchanged.

### Changed

- Upgrading, TLS: aws-lc-rs replaces ring as the provider of every connection, sqlx
  included (SRV-24). To upgrade:
  - Build with a C compiler: aws-lc-rs builds AWS-LC.
  - Replace `rustls::crypto::ring` where your own code installs or names a provider.
  - A `cargo deny` policy that bans `aws-lc-rs` or `aws-lc-sys`, as the service template's
    did, must drop those bans.
  - Dependencies of your own that turn on a `ring` TLS feature of sqlx, such as
    `sqlx/tls-rustls` or SeaORM's `runtime-tokio-rustls`, put sqlx back on ring.
  - `axa::storage::install_ring_provider` is deprecated for `install_provider`.
  `ring` is still built with the `keycloak`, `paseto`, `postgres-toasty`, and `mssql`
  features, whose dependencies name it.
- Upgrading, `axa-transactional-outbox` 0.5.0: `erase` fails with the new `Refused::InFlight`,
  writing nothing, while the event is being published, so that it no longer reports
  success while a publisher holds the payload (OBX-42). To upgrade:
  - Run `SETUP_STATEMENTS` again. They add `axa_outbox_owed.sending_since`, and
    `SETUP_STATEMENTS` is now `[&str; 37]`.
  - Handle `Refused::InFlight` where you erase, and in any exhaustive match on `Refused`.
  - In a relay loop of your own, call `Outbox::publishing` before each publish.
  - Relays of an earlier version set no mark, so an erasure waits for their publishes
    only once all of them are replaced.
- Upgrading, the job queues: a job lost with its worker, by a crash or a stop that cut
  it off, now waits in `needs_review` rather than being queued again or failed (WRK-45).
  To upgrade:
  - For each worker whose work may safely be done again, even while a lost run still
    goes on, return `true` from `BackgroundWorker::safe_to_repeat`, or call
    `NewJob::safe_to_repeat`. Its lost jobs recover as before. `max_attempts` alone no
    longer reruns a lost job.
  - Watch `counts().needs_review`, and release jobs with `queue::retry`.
  - Run `SETUP_STATEMENTS` again. They add `axa_queue.safe_to_repeat`; Postgres has 21
    statements and MySQL 10. On SQLite, `Queue::connect` adds the column, and a service
    on `connect_existing` runs `ADD_SAFE_TO_REPEAT` once in a migration.
  - Jobs queued before the upgrade, or by a process not yet replaced, did not say they
    are safe to repeat. Workers of an earlier version still recover as before, so this
    holds once all of them are replaced.
- Upgrading, `axa-storage-with-apache-arrow-and-aws`: the local store needs Unix, so
  `Storage::local` and a `file://` URL fail elsewhere; use S3 there. The store holds its
  directory open, so restart the service if the directory is renamed or made again
  (STO-4).
- Upgrading: `Http::timeout_overrides` matches the whole path, not a suffix (MID-11). An
  override for `/import` no longer covers `/api/import`, which falls back to
  `REQUEST_TIMEOUT_SECONDS` with no warning. Give the full path in `path_suffix`.

### Fixed

- `axa-storage-with-apache-arrow-and-aws`: the local store no longer checks for
  symlinks and then opens the path, which let another writer of its directory put one in
  between and have the service read or write outside it. It now opens each name from the
  directory above, following no symlink (STO-4). This adds `rustix`, and `tokio` as a
  direct dependency, on Unix.
- `axa-mysql-toasty`: a `truncate` or `dangerously_recreate` whose caller stopped
  waiting could return a connection to the pool with foreign key checks off. The work now
  runs to the end, and the connection is closed after it (MYT-6, MYT-8). This adds
  `tokio` as a direct dependency.
- A migrations check that panics before returning its future no longer ends the wait,
  and the worker startup with it (SRV-22).
- `axa-web-session`: `SessionOptions::production` refuses two keys that differ only
  past the 64 bytes used (SES-1).
- `axa-accepts-version-negotiation`: answers on `/api` paths carry
  `Vary: accepts-version`, so a cache cannot serve one version for another (VER-5).
- The job queues keep trying to mark a lost job for review through a graceful shutdown,
  so a database outage at shutdown cannot leave it to be run again (WRK-12). A job a
  forced exit leaves unmarked waits for review too, unless it is safe to repeat
  (WRK-45).
- The outbox relay no longer re-reads the same eight pages of sealed events it cannot
  open, which could stall every event behind them (OBX-34).
- New guides: a [deployment security checklist](help/security-checklist/index.md) and
  [rotating keys and credentials](help/key-rotation/index.md).
- CI's MySQL job no longer selects the SQL Server test.

### Security & Hardening

- Removed the unapproved transitive dependencies `subtle`, `zeroize`, `cookie`, and
  `futures-util` from `axa` and its subcrates, restoring `Cargo.lock` compatibility.
- `axa`: restricted Postgres `DB_URL` TLS settings in `config` to decoded `sslmode`
  values (`CFG-24`), tightened `sanitize_request_id` to ASCII alphanumeric plus
  `'-' | '_' | '@'` (`MID-2`), enforced single-header and scheme checks on CORS /
  cross-site checks (`MID-24`), ensured compressed bodies tripping `BodyLimit` answer
  with `413` (`MID-29`), rejected duplicate `Authorization` headers in `operator`, and
  validated `Location` values in `format::redirect` (`FMT-4`).
- `axa-web-session`: prevented unauthenticated session persistence from unsigned or
  percent-encoded `store` cookies in opt-in mode while preserving the existing layer type
  (`SES-11`).
- `axa-storage-with-apache-arrow-and-aws`: rejected keys containing `%` in `Key::new` so
  percent-encoding normalization cannot bypass key checks (`STO-1`), while preserving
  valid characters such as `~`, and switched `get_limited` to bounded range reads.
- `axa-http-client`: blocked ISATAP embedded private IPv4 addresses inside `2000::/3`
  and normalized bracketed IPv6 hosts in `Builder::allow_hosts`.
- `axa-paseto-auth` and `axa-keycloak-auth`: failed closed on invalid/percent-encoded
  path traversal in public prefixes, rejected duplicate/empty `Authorization` tokens,
  checked client IPs on `AUD-1`, and aligned `Problem::detail` omission on `5xx`.
- `axa-webhooks`, `axa-idempotency-key`, `axa-cursor-pagination`,
  `axa-accepts-version-negotiation`, `axa-request-rate-limit`, `axa-tracing`,
  `axa-minijinja-templates`, `axa-openapi-docs`, `axa-transactional-outbox`,
  `axa-mssql`, job queues, and database subcrates: fixed TOCTOU/constant-time key
  iteration, duplicate/non-ASCII header validation, symlink rejection in
  `from_dir` (`MJT-4`), CGNAT/link-local detection in `one_proxy`, percent-decoded JSON
  pointer ref checks in `dangling_refs`, connection setup/reset safety, and checked
  arithmetic (`ARI-12`, `OBX-39`).
- Synced `llms.json`, `llms.txt`, `src/lib.rs`, `README.md`, `skill/axa-skill/SKILL.md`,
  `templates/service-template`, and `spec/index.md` (`PAG-13`, `VER-2`, `WHK-5`, `STO-1`,
  `MJT-4`), and added `tests/metadata_sync.rs` (including spec requirement test-name and
  relative Markdown link checks).
- Added `proptest` property-based test suites across `axa` (`format`, `config`,
  `middleware`, `operator`, `conditional`) and 6 subcrates (`axa-mssql`, `axa-mail`,
  `axa-storage-with-apache-arrow-and-aws`, `axa-api-tokens`, `axa-paseto-auth`,
  `axa-openapi-docs`), and rejected leading `+`/`-` signs in percent-encoding hex
  decoders across `axa` and its auth, test, and database crates.
- Expanded standalone `fuzz/` with `mail_address`, `storage_key`, `paseto_guard_path`,
  and `openapi_refs` targets (12 targets total) and added workspace-aligned `[lints]`
  to all 6 `examples/*`.

## [0.24.2] - 2026-11-29

This covers `axa` 0.24.2, which adds the `mssql` feature over `axa-mssql` 0.1.0
(below). Nothing else a service calls changes: a service upgrades by changing the
version. The published `axa` still lacks the `sqlite-*` features, as their crates are
held for RUSTSEC-2026-0459.

### Added

- The `mssql` feature of `axa` re-exports `axa-mssql` (below) as `axa::mssql`, and
  answers its errors as for the other databases: `409` or `422` for a broken
  constraint, `503` with `Retry-After` when the database cannot serve for now (ERR-23).
  It is not a database feature: it adds no `axa::model` and is not `AppContext::db`.

## Subcrates - 2026-11-28

`axa-mssql` 0.1.0, a new crate, with no new `axa`: a service depends on it directly
until the `axa` release that adds the `mssql` feature.

### Added

- `axa-mssql` 0.1.0, SQL Server pooling, migrations, and test resets, over the
  `mssql` driver, a maintained fork of Tiberius, and a `deadpool` pool, with TLS
  through `rustls`. It has the shape of the other database crates, with migrations of
  its own: a list of T-SQL migrations, each in a transaction, `GO` splitting batches,
  under a lock so services booting together take turns. Each connection gets
  `XACT_ABORT ON` and, when asked, a `LOCK_TIMEOUT` (MSS-1 to MSS-18, T-54).

## [0.24.1] - 2026-11-27

This covers `axa` 0.24.1, `axa-http-client` 0.2.2, and `axa-test` 0.15.1, which change
nothing a service calls: a service upgrades by changing the versions. The published `axa`
still lacks the `sqlite-*` features, as their crates are held for RUSTSEC-2026-0459.

### Changed

- `axa` asks for `axa-cursor-pagination` 0.1.4, so `axa::cursor_pagination` always has
  `CursorPage::fill` and `next_link_at` (below), and for `axa-http-client` 0.2.2.
- `BackgroundWorker::perform_in` and `perform_later_for` run, queue, or spawn a job
  through one dispatch, where each had its own. What each does is unchanged.
- `axa-http-client` 0.2.2 reads the IPv4 address inside a NAT64 or 6to4 address from its
  bytes. The addresses it refuses are unchanged.
- `axa-test` 0.15.1 names a migration template from its digest's first eight bytes as
  before, read with `from_be_bytes`, so every template name is unchanged.
- Tests a `cargo mutants` sweep found missing, in `axa` and most subcrates. Among them,
  a Redis cache eviction test that passed without evicting, and the shared rate limit
  middleware, untested while its store answered.

## Subcrates - 2026-11-27

`axa-cursor-pagination` 0.1.4, with no new `axa`: `axa` 0.24.0 asks for
`axa-cursor-pagination` `0.1.3`, which 0.1.4 meets, so `cargo update` brings it to a
service that pages through `axa::cursor_pagination`.

### Added

- `axa-cursor-pagination` 0.1.4: `CursorPage::next_link_at`, a next link at any offset past
  the page, and `CursorPage::fill`, which fills a page from a list a record policy filters
  row by row, reading on in batches up to a read budget, so a page is not short for the
  rows the caller may not see. The next page starts right after the last row returned,
  and the cursor format is unchanged, so existing cursors still hold (PAG-16 to PAG-18).

## [0.24.0] - 2026-11-24

This covers `axa` 0.24.0 and `axa-test` 0.15.0. No other crate changed what it ships.
Nothing is removed or changed, so a service upgrades by changing the versions. See
[Upgrading to Axa 0.24](help/upgrading-to-0.24/index.md). The published `axa` still
lacks the `sqlite-*` features, as their crates are held for RUSTSEC-2026-0459.

### Added

- `Cli::environment`, `Cli::config`, `cli::answer`, and `Tasks::run_or_list`, which take
  in the command dispatch every service wrote by hand: the environment from the flag or
  `APP_ENV`, `check` and `health` answered before anything opens, `Config::for_task` for
  a task with the `start` flags applied, and the task list for `task` with no name
  (CLI-15, TSK-4).

## [0.23.1] - 2026-11-24

This covers `axa` 0.23.1, which only adds to 0.23.0: a service upgrades by changing the
version. `axa-test` 0.14.0 works with it unchanged. The published `axa` still lacks the
`sqlite-*` features, as their crates are held for RUSTSEC-2026-0459.

### Added

- `Settings::refuse`, a problem `finish` refuses in every environment, and
  `Settings::retired`, which refuses a service's own old setting name that way, for a
  service whose rule is that an old name never boots, in development and tests too.
  `Settings::renamed`, and `axa`'s own old names, still refuse only in production
  (CFG-34).

## [0.23.0] - 2026-11-24

This covers `axa` 0.23.0 and `axa-test` 0.14.0. No other crate changed what it ships.
The published `axa` lacks the `sqlite-*` features, as their crates are held for
RUSTSEC-2026-0459. A service that builds `Defaults` with
`..Defaults::default()` upgrades by changing the versions, with a database or without.
See [Upgrading to Axa 0.23](help/upgrading-to-0.23/index.md). The additions come from
the issues a service moving from Loco filed: #40 to #46.

### Breaking

- `Defaults` has four more fields, so a `Defaults { .. }` naming every field does not
  compile: add `..Defaults::default()`.

### Added

- `Defaults::request_timeout_seconds`, `cors_origins`, `hsts`, and `compression`, so a
  service states those in code; the variables still win, and production still refuses
  `*` (CFG-32, #41).
- `AppRoutes::into_app_with`, which puts a service's own layers inside the standard
  middleware, so a rate limit's `429` or a guard's `401` has a request id and the
  security headers (RTE-10, #42).
- `Error::with_detail`, a problem with a sentence as its `detail` (ERR-21, #43).
- A warning, once per method, route template, and status, when the standard stack drops
  a handler's plain-text answer (ERR-22, #43).
- `AppContext::for_test`, a `test` context in one call (SRV-21, #40).
- `Config::for_task` and `for_task_from_lookup`, which leave out the settings in
  `config::LISTENER_ONLY`, so a task is not refused for a server-only setting (CFG-33,
  #45).
- [A service with its own store](help/a-service-with-its-own-store/index.md) (#44), and a
  support section in `ROADMAP.md` (#46).
- CI has a `semver` job, and the `Makefile` a `semver` target, both through `bin/semver`:
  `cargo semver-checks` compares each published crate a change touched, and `axa` with
  every feature but the held `sqlite-*` ones, with its last release on crates.io. CI
  checks only what changed, as all of them take about 13 minutes. A change to a public API at a version that is
  still the published one fails. It cannot see a changed return type.

### Changed

- `bin/coverage` and `bin/benchmarks` are `bin/test-coverage` and `bin/test-benchmarks`,
  with `make test-coverage` and `make test-benchmarks` to run them.
- The lockfile is updated within the version ranges.
- CI's `taiki-e/install-action` is 2.90.5.
- `cookie` is 0.18.3, which fixes RUSTSEC-2026-0594 (private cookie nonces could repeat in
  forked processes). It was published under two days before the update, so the lockfile
  took it with the publish-age check off for that one crate.

## [0.22.0] - 2026-11-23

This covers `axa` 0.22.0, `axa-test` 0.13.0, `axa-postgres-job-queue` 0.7.0,
`axa-mysql-job-queue` 0.5.0, `axa-sqlite-job-queue` 0.3.0, `axa-redis-cache` 0.3.0,
`axa-idempotency-key` 0.3.0, `axa-accepts-version-negotiation` 0.3.0,
`axa-postgres-toasty` 0.3.0, `axa-mysql-toasty` 0.3.0, `axa-transactional-outbox` 0.4.1,
`axa-cursor-pagination` 0.1.3, `axa-http-client` 0.2.1, `axa-mysql-diesel` 0.3.1,
`axa-postgres-diesel` 0.4.1, `axa-openapi-docs` 0.1.1, `axa-prometheus-metrics` 0.1.3,
`axa-request-rate-limit` 0.3.4, `axa-tracing` 0.1.1, `axa-web-session` 0.3.2, and
`axa-webhooks` 0.1.2. No other crate is published. To upgrade, read
[Upgrading to Axa 0.22](help/upgrading-to-0.22/index.md). The published `axa` lacks the
`sqlite-*` features, as the SQLite crates stay unpublished.

### Changed

- Arithmetic follows [`spec/rust-checked-arithmetic`](spec/rust-checked-arithmetic/index.md):
  production code uses `checked_*` in place of bare operators, `saturating_*`, and
  `clamp`. Where a figure has a declared fallback (ARI-* in the spec), the code
  recovers with `unwrap_or` and cites it. Elsewhere it returns an error. New: the job
  queues' `Error::Overflow`, and `axa_redis_cache::Error::Overflow`, which makes that
  enum's `match` non-exhaustive for callers (breaking).
- Input out of range or malformed no longer has a fallback (RCA-DECL-5). A size, count,
  page size, age or elapsed time that does not compute is an error or an "unknown":
  uploads are refused as too large; a cursor or limit past what SQL holds is
  `PageError::BadCursor`; a counter that went backwards adds nothing to a metric; a
  session signed in at a later time than now is destroyed; an age below zero is `None`
  in the outbox's `Stats`; a slow-span warning leaves out a busy time that does not fit.
  Breaking: `backoff` and `retry_wait` in the three job queues return `Option<Duration>`
  (`None` below one attempt), and `Outbox::failed` and the job queues' `connect` return an
  error for a figure that does not fit.
- Breaking: `jittered` in the three job queues works in integers and returns `Option<Duration>`
  (`None` when the spread does not fit a `Duration`). `integer_division`, `modulo_arithmetic`,
  the float lints, `checked_conversions`, `unreachable`, `todo` and `unimplemented` are
  denied across the workspace, and so are `allow_attributes` and
  `allow_attributes_without_reason`: an exception is `#[expect]` with a reason.
  `default_numeric_fallback` is denied too: a number literal that no type fixes carries its
  suffix, as `0_i32` or `1.0_f64`.
- Toasty crates: a row read back in a shape it does not have (a table name that is not text, a
  migration id that is not a number, a missing count) is an error where it was skipped or read
  as zero, and `PoolConfig::builder` in `axa-postgres-toasty` and `axa-mysql-toasty` returns a
  `Result`, for a `max_connections` that does not fit the pool's size (breaking).
- CI: the one `check` job is eleven jobs that run side by side (lint, two for feature sets, two
  for tests, each other database alone, three for Postgres, MySQL, Redis and S3), with the same
  commands, and a final `check` job that passes when all of them do, so a required-status rule
  on `check` still works. Caches are saved on `main` only.
- Tests: `make test-fast` and CI's two workspace-wide test steps run the tests that need no server
  with cargo-nextest (`.config/nextest.toml`); doctests and `cli_exit` stay on `cargo test`.
- `axa-test`'s Postgres template name is the first eight bytes of a SHA-256 of the migrations, in place
  of a hand-written FNV hash (RCA-EXC-3), so existing templates are made again once. The
  `postgres-sqlx` feature now turns on `sha2`, which the `paseto` feature already used.
- Breaking: the job queues refuse a setting out of range, where they held it to a limit.
  `Queue::from_pool` returns `Result`, and `QueueOptions::check` (new) is what it and
  `connect` run: a `heartbeat_interval` under 20 ms or over a quarter of `stale_minutes`, a
  `stale_minutes` under one, or `workers` past a `u32` is `Error::OutOfRange` (new). So is a
  `RetryAfter` delay under a second or over an hour: `RetryAfter::new` returns `Result`, and
  `retry_wait` gives `None` for it. The give-up time of a run is exactly two heartbeats
  before it is stale, with no half-way fallback (ARI-1 is removed).
- Breaking: boot-time mistakes in code return an error instead of panicking.
  `Schedule::every`, `Schedule::cron` and `Queue::schedule` in the three job queues, and
  `axa::queue::Queue::schedule`, return `Result`, with a new `Error::Schedule` for a
  bad name, an interval under a second, a bad or empty cron pattern, and a name added
  twice. `Idempotency::ttl` and `rerun_abandoned_after` return `Result<_, ConfigError>`,
  and are no longer `const`. `ApiVersions::new` returns `Result<_, CurrentNotSupported>`.
  Add a `?` to each call (WRK-22, WRK-39, IDM-32, VER-4).
- `logger::init_env_filter` and `init_with` no longer panic on an invalid override
  filter or extra directive: the override is passed over, as a bad `RUST_LOG` is, and the
  directive dropped (LOG-7).
- `server::shutdown_signal` no longer panics when a signal handler cannot be installed:
  it logs the error and that signal never fires (SRV-20).
- `axa-webhooks`, `axa-request-rate-limit`, `axa-openapi-docs` and `axa-idempotency-key`
  lose their `expect` and `unreachable!` calls. `axa_openapi_docs::spec_of` answers
  `null` for a document that cannot be encoded, where it panicked.

## [0.21.0] - 2026-11-21

This covers `axa` 0.21.0, `axa-test` 0.12.0, `axa-keycloak-auth` 0.5.3, `axa-mail` 0.1.3,
`axa-paseto-auth` 0.7.3, and `axa-redis-cache` 0.2.1. No other crate changes. To upgrade,
read [Upgrading to Axa 0.21](help/upgrading-to-0.21/index.md). The published `axa`
lacks the `sqlite-*` features, as the SQLite crates stay unpublished.

### Added

- `axa::tls::install_provider()` installs ring as the process's rustls crypto provider,
  and is safe to call again. `db::connect`, `AppContext::new`, and `axa-test`'s
  `boot_test` and `request` call it, so a reqwest client built with
  `rustls-no-provider` no longer panics in a test or after boot (SRV-18). `axa` now
  depends on `rustls` directly, already in the build through `sqlx`.
- `TestApp::boot_test_with(lookup)`, with `axa_test::boot_test_with`, `request_with`, and
  `lookup`, boots a service with the settings a test names, so tests set no process
  environment. A service that does not implement it is refused (TST-11).
- `axa_test::own_process!()` runs one test alone in a fresh process of the same binary,
  for state a service reads once (TST-12).
- `axa-mail`: `Error::is_transient` says whether sending again later may work, as a job's
  retry needs, and `address_is_safe` refuses an address that would add a header or a
  second recipient (MAIL-9).
- `Http::cross_site_paths` takes a prefix ending `/*`, such as `/forms/*`, for routes
  added at run time. `/*` alone is refused (MID-27).
- `axa::error::Problems` gathers field errors into one `422` with a JSON Pointer each, and
  `axa::extract::SafeInt` refuses an integer a JSON client cannot hold exactly, such as
  an amount in minor units past 2^53 - 1 (ERR-19, ERR-20).
- `axa-keycloak-auth`: `ReloadablePolicy::watch_file` reloads the ABAC policy when its
  file changes, and `reload_from` reloads it once. A file that does not parse keeps the
  last good policy (KCK-22). The crate now depends on `tokio`, for the watch's timer.
- `cli::health_from` is `health` reading its settings through a lookup.
- `cli::check_with` and `cli::health_with` take their inputs rather than reading the
  process environment (CLI-14).

### Changed

- **A setting `axa` renamed is refused in production.** `DATABASE_URL`,
  `BODY_LIMIT_BYTES`, `HEADER_READ_TIMEOUT_SECONDS`, `HTTP_CSP`, and `LOCO_ENV` were
  ignored, so a deploy config that still set one ran on a default. Production now fails
  to boot, naming the name to set, and elsewhere each is a warning that `check` prints.
  `Settings::renamed` does the same for a service's own (CFG-31).

### Fixed

- Upload and download filenames now strip U+061C ARABIC LETTER MARK along with the
  other Unicode bidirectional controls. Arabic letters and digits are preserved (FMT-6).
- `axa-redis-cache`: the `Debug` text of `CacheConfig` no longer shows the Redis
  password. Whatever the URL names before `@` is shown as `REDACTED` (RDS-10).
- `axa-test`: `isolation::Probe::post`, `put`, and `patch` send their body as
  `application/json`. They sent `text/plain`, so a handler reading JSON answered `415`
  and `assert_hidden` failed on routes that keep tenants apart (TST-3).
- `axa-redis-cache`: a Redis that is down at boot no longer stops the service.
  `Cache::connect` waits for no answer, so each call fails within `timeout` until Redis
  answers, and `ping` says so for readiness. A bad URL is still refused (RDS-5).
- `axa-paseto-auth` and `axa-test` require `authentication-verifier` 0.9.4. The range
  `0.9` allowed 0.9.0 and 0.9.1, from before the Keycloak verifier checked a token's
  audience, and 0.9.3, whose key fetch panics with no TLS provider installed.

## [0.20.1] - 2026-11-18

This covers `axa` 0.20.1 and `axa-mail` 0.1.2. `axa`'s `mail` feature now requires
`axa-mail` 0.1.2, so a service on it cannot resolve the vulnerable lettre. Nothing else
changes, and no code changes for a service.

### Security

- **`axa-mail` 0.1.2 requires lettre 0.11.24**, which fixes RUSTSEC-2026-0560 to 0565:
  SMTP command injection through a bare LF or CR (0561), STARTTLS reply forgery by a
  man in the middle (0560), mail for a quoted local part sent to another address
  (0563), panics on an `EHLO` line of white space and on a display name holding CR or
  LF (0562, 0564), and unbounded buffering (0565). A service on `axa-mail` 0.1.1 gets
  the fix with `cargo update -p lettre`. lettre 0.11.24 is under the 2-day minimum
  publish age, which the maintainer waived for it.

## [0.20.0] - 2026-11-17

This covers `axa` 0.20.0 and `axa-test` 0.11.0. No other crate changes. To upgrade, read
[Upgrading to Axa 0.20](help/upgrading-to-0.20/index.md).

`axa-sqlite-job-queue` 0.2.0 is published, unchanged from the 0.19.0 commit. It builds
`libsqlite3-sys` 0.37, which has RUSTSEC-2026-0459 until sqlx raises its cap, and its
README says what that exposes. The other SQLite crates stay unpublished.

### Changed

- **Breaking**: **Zstd is an opt-in `zstd` feature** (MID-31). Compression and request decompression
  keep gzip, Brotli, and deflate by default, and Zstd needs `features = ["zstd"]`, as it
  builds the C zstd library. Without it, a `zstd` request body is a `415` problem, and a
  caller asking only for `zstd` gets an uncompressed answer. A service that takes or sends
  Zstd turns the feature on.

## [0.19.0] - 2026-11-17

This covers `axa` 0.19.0, `axa-test` 0.10.0, `axa-postgres-job-queue` 0.6.0, and
`axa-mysql-job-queue` 0.4.0, whose public types change, and `axa-sqlite-job-queue`
0.2.0, which stays unpublished. To upgrade, read
[Upgrading to Axa 0.19](help/upgrading-to-0.19/index.md).

### Changed

- **Breaking**: the three job queues take and give times as `Timestamp`, re-exported
  `jiff::Timestamp`, an instant in UTC, in place of `chrono`'s `DateTime<Utc>`:
  `NewJob::run_at`, `Schedule::first_at`, the times of `JobInfo` and `ScheduleInfo`, and
  `Act::at`. `axa::queue::{DateTime, Utc}` and the crates' own are gone, and
  `axa::queue::Timestamp` is new. So a service on Postgres no longer builds `chrono`,
  and can clear RUSTSEC-2026-0543 (chrono unmaintained).
- `axa`'s own `sqlx` no longer enables sqlx's `chrono` feature, which no code in `axa`
  used. A service that decodes sqlx columns as `chrono` types enables it on its own
  `sqlx` dependency.
- `croner` is built with no time-library feature. Its `jiff` feature is for `jiff` 0.2,
  so each queue gives `croner` a wall clock in UTC of its own, through
  `croner::CronDateTime`, and cron times stay UTC as before (WRK-35).
- Postgres binds and reads times through `jiff-sqlx`. SQLite already kept microseconds
  since the epoch, and needs only `jiff` (SQJ-7). `jiff-sqlx` has no MySQL support, so the
  MySQL queue converts in SQL, with `TIMESTAMPDIFF(MICROSECOND, '1970-01-01 00:00:00',
  ...)` and `CAST('1970-01-01' AS DATETIME(6)) + INTERVAL ? MICROSECOND`, which keep
  microseconds exactly whatever the session's `time_zone`; `UNIX_TIMESTAMP` and
  `FROM_UNIXTIME` would apply it (MYQ-5). No queue depends on `chrono`.
- CI checks that `axa` with `queue`, `postgres-sqlx`, `outbox`, `idempotency`,
  `ratelimit`, `cursor-pagination`, and `openapi`, and `axa-postgres-job-queue`, build no
  `chrono`.

### Dependencies

- New: `jiff` 1.0.0 (Unlicense OR MIT), in all three queues, with `default-features =
  false` and `std`; and `jiff-sqlx` 1.0.0 (Unlicense OR MIT), with `postgres`, in
  `axa-postgres-job-queue`. Both were approved by the user.
- Removed: `chrono`, from the queues and their tests, and from `croner`'s features.

### Not done or not verified

- `jiff` 1.0.0 was published 2026-11-15T21:48:13Z and `jiff-sqlx` 1.0.0 at
  2026-11-15T21:48:44Z, under the 2-day minimum publish age. The user waived it for
  these two crates alone, and the lockfile gained only them and their `jiff-core` and
  `jiff-static`.
- RUSTSEC-2026-0543 (chrono) and RUSTSEC-2026-0542 (humantime), both unmaintained and
  neither a vulnerability, are ignored in `deny.toml`. With every feature on, chrono
  still comes in through SeaORM, `object_store`, and `axum-test`'s `expect-json`, which
  Axa does not control; the Postgres path above builds none.
- `docs/quickstart/index.md` calls `chrono::Utc::now()` in a handler without listing
  `chrono` in the example's dependencies. That was already so, and is left alone.


## [0.18.0] - 2026-11-17

This covers `axa` 0.18.0, `axa-test` 0.9.0, and `axa-http-client` 0.2.0, which
re-exports `reqwest` a major version on, and `axa-web-session` 0.3.1, which adds to it.
To upgrade, read [Upgrading to Axa 0.18](help/upgrading-to-0.18/index.md).

### Changed

- `axa-http-client` 0.2.0 is on `reqwest` 0.13, which it re-exports. TLS is rustls on
  ring, as in the other crates, installed as the process's provider unless the service
  installed one first, and no `aws-lc-rs` (OUT-7). Certificates are now checked against
  the system's trust store rather than a list built into the binary, so a container
  image needs its CA certificates, as `ca-certificates`, and a private CA the host
  trusts is trusted.

### Added

- `axa-web-session` 0.3.1: `SessionOptions::create_table(false)` starts a store without
  making its table, for a role that may not create tables or a schema changed only by
  migrations, and `postgres_table_sql` gives the table to make there (SES-12).

## [0.17.0] - 2026-11-17

This covers `axa` 0.17.0, `axa-test` 0.8.0, `axa-postgres-diesel` 0.4.0,
`axa-mysql-diesel` 0.3.0, and `axa-web-session` 0.3.0, which re-export dependencies a
major version on, and the patches `axa-paseto-auth` 0.7.2, `axa-keycloak-auth` 0.5.2,
`axa-request-rate-limit` 0.3.3, `axa-idempotency-key` 0.2.3, `axa-postgres-job-queue`
0.5.1, and `axa-mysql-job-queue` 0.3.3. Rust 1.98 is the minimum. `axa-sqlite-job-queue`
has the queue fixes too, but stays unpublished with the other SQLite crates. To upgrade,
read [Upgrading to Axa 0.17](help/upgrading-to-0.17/index.md).

### Fixed

- `server::Shutdown::never`, which the extractor falls back to for a request served
  other than by `axa::server`, leaked a channel's sender on every call. Every one now
  shares one sender (SRV-16).
- `store::Store` no longer panics on every later call once something panicked while
  holding its lock. Its changes are whole, so it goes on with what it holds (STR-2).
- **Security**: in `axa-paseto-auth` and `axa-keycloak-auth`, an empty public prefix, as
  a trailing comma in a configured list leaves, made every path public, so every route
  ran with no token. An empty prefix now matches nothing (PST-2).
- **Security**: `axa-keycloak-auth` told a refused caller whether the header was
  missing, was not a bearer token, or the route had no middleware. Each is now
  `invalid token`, as a bad token is, with the reason in the log (KCK-4).
- `axa-request-rate-limit`: `shared::Store::purge` deleted every count whose window
  index was below the given window's, across every limit in the table, so purging with
  a one-minute window reset an hourly limit, such as for sign-ins, at each purge. Each
  row now keeps its own window length, added to an existing table at connect, and is
  purged by it (RAT-18).
- `axa-idempotency-key` kept and replayed only the first value of a header sent more
  than once, such as two `link`s. Every value now is (IDM-2).
- `axa-postgres-job-queue`: a notice that came while a loop was finding nothing was
  lost, so the job waited for the next poll. The loop now listens before it looks
  (WRK-42).
- `server::run` dropped the job loops at the shutdown time limit, which left a hung job
  running detached. It is now stopped (SRV-5).
- A `SHUTDOWN_DRAIN_SECONDS` too large to add to the clock panicked at shutdown, cutting
  off requests in flight. It now drains for ever, as a shutdown limit that large waits
  (SRV-15).
- `axa-request-rate-limit`: a shared limit counted a client under `DefaultHasher`, whose
  algorithm may change between Rust releases, and with integers in the machine's width
  and order, so replicas from other builds could count one client apart. It is now
  HMAC-SHA256 under the secret, with integers fixed. Stored keys change, so counts
  start again for one window after the upgrade (RAT-18).
- In all three job queues, a heartbeat that hung held up the job's time limit and giving
  up, and a worker gave up only at the moment another may take the job, so it could
  run twice. A heartbeat now waits at most `heartbeat_interval`, runs beside the job,
  and a worker stops two heartbeats before `stale_minutes`, or at half of it (WRK-12).
- With `PROXY_PROTOCOL_FROM` covering the probes' addresses, the internal port refused
  them for want of a PROXY header. It takes none, as nothing reaches it through the
  balancer (SRV-17).

### Changed

- `MAX_CONNECTIONS` is the limit on each listener, as it always was: with
  `INTERNAL_PORT`, the internal port has its own, so a full main port never starves the
  probes (SRV-8).
- The minimum Rust is 1.98, two releases behind stable 1.100, in every crate, example,
  and the service template, and CI's minimum toolchain with it. `Option::map_or_default`,
  new in 1.98, replaces `map(..).unwrap_or_default()`.
- Diesel 2.4, `diesel-async` 0.10, and `diesel_migrations` 2.4 in the three Diesel
  crates, and `mysql_async` 0.37 in `axa-mysql-diesel`, which `diesel-async` 0.10 also
  builds, so one `mysql_async` is linked.
- `axum_session` 0.23 and `axum_session_sqlx` 0.13 in `axa-web-session`. 0.23 no longer
  makes its table by default; `axa-web-session` asks it to, as its stores promise.
- Every other dependency at its newest compatible version. `reqwest` stays at 0.12 in
  `axa-http-client`: 0.13 trusts the system's roots rather than its own and brings
  `aws-lc-rs` with its default TLS, so it waits for a choice of its own.
- Publishing `axa` warns no more. Its integration tests are in the package, and the
  `sqlite-*` features, left out of the published manifest, are declared expected
  `cfg` values in the workspace lints, which publishing copies into it.
- CI refuses `unwrap`, `dbg!`, `todo!`, `unimplemented!`, and `mem::forget` in library
  code, and `cargo machete` is told which dependencies are there only for their features.

## [0.16.1] - 2026-11-16

This covers `axa` 0.16.1, which adds the `minijinja` feature for the new
`axa-minijinja-templates` 0.1.0. Nothing else changes, and nothing needs upgrading. As
since 0.13, the `sqlite-*` features are left out of the published `axa`.

### Added

- **`axa-minijinja-templates` 0.1.0, behind the `minijinja` feature, as `axa::minijinja`**:
  MiniJinja (Jinja2) templates, with what `axa-tera-templates` gives Tera. HTML templates
  escape values unless a template says `safe`, a missing value is an error rather than
  blank output, though `{% if %}` and `default` may test one, every template under a
  directory is parsed at boot, a failed render answers a generic `500`, and a `Page`
  sends its own content security policy (MJT-1 to MJT-5).

## Subcrates - 2026-11-16

`axa-request-rate-limit` 0.3.2 and `axa-mysql-job-queue` 0.3.2, with no new `axa`:
`axa` 0.16.0 asks for `axa-request-rate-limit` `0.3.1`, which 0.3.2 meets, and does not
use the MySQL queue.

### Fixed

- `axa-request-rate-limit` 0.3.2 builds `thiserror` only with its `postgres` or `redis`
  feature, which `shared` needs it for, where 0.3.1 built it always. With `redis` alone,
  `Store::purge` no longer warns that `window` is unused.
- `axa_mysql_job_queue::cancel`, in 0.3.2, says that a cancel meeting a worker's claim of the same
  job can fail with a deadlock, SQLSTATE `40001`, to roll back and try again (WRK-8).
  Its test does so, where it failed when MySQL ended the cancel.

## [0.16.0] - 2026-11-16

This covers `axa` 0.16.0, `axa-test` 0.7.0, `axa-postgres-job-queue` 0.5.0,
`axa-web-session` 0.2.0, the new `axa-api-tokens` 0.1.0, and `axa-mail` 0.1.1,
`axa-mysql-job-queue` 0.3.1, `axa-postgres-sqlx` 0.2.1, `axa-prometheus-metrics` 0.1.2,
and `axa-request-rate-limit` 0.3.1. `axa-sqlite-job-queue` has retry jitter too, but stays
unpublished with the other SQLite crates, and as since 0.13 the `sqlite-*` features are
left out of the published `axa`. To upgrade, read
[Upgrading to Axa 0.16](help/upgrading-to-0.16/index.md).

### Added

- `axa::extract::Patch<T>` (T-35, ERR-16): a field of a `PATCH` body that tells a field
  left out (`Missing`) from one set to `null` (`Null`) and from one set (`Value`), with
  `apply` to change an `Option` to match.
- `SessionOptions::sign_in_lifetime` in `axa-web-session` (T-34, SES-11): `layer`
  ends a session that long after `sign_in`, a week by default, however busy it has
  been, as each request extends a session's idle lifetime.
- `axa::operator` (T-32, OPR-1 to OPR-3): `protect(router, &operator)` refuses each route
  of a router without one of the `Operator`'s bearer tokens or Basic credentials, with a
  `401` and `WWW-Authenticate`, comparing in constant time. `Operator::or` holds more
  than one while one is rotated.
- `service health [--ready] [--port PORT]`, as `Command::Health` and `cli::health`
  (T-37, CLI-13): asks the server on this machine for `/_health/live` or
  `/_health/ready` and exits non-zero unless it answers `2xx` in 5 seconds, for an image
  with no `curl`.
- A trailing slash on a mounted path, `/api/folders/`, is a `308` to `/api/folders`,
  keeping the query, method, and body (T-42, RTE-9). It runs no handler, and a path with
  nothing mounted behind it is still the `404`.
- Retry jitter, and a delay a job chooses, in all three job queues (T-28, WRK-40,
  WRK-41): a retry's doubling backoff is spread at random over its upper half, and a
  handler failing with `RetryAfter`, or a worker with `axa::Error::RetryAfter`, is tried
  again after its own delay, held between a second and an hour.
- Captured logs and mail in `axa-test` (T-41, TST-8, TST-9, MAIL-6): `logs::capture`
  keeps a test's logs as JSON lines, with `assert_absent` for a secret, and the `mail`
  feature's `mail::outbox` reads the memory `Mailer` a service keeps in its store,
  through the new `Mailer::outbox`.
- `LISTEN` and `NOTIFY` in the Postgres job queue (T-26, WRK-42): a trigger announces a
  queued job on `axa_queue` as its transaction commits, and `run` listens on one
  connection of its pool, so an idle loop starts the job at once. Polling stays as the
  fallback. `SETUP_STATEMENTS` has two more, which a service on `connect_existing` runs
  in a migration; without them the queue polls as before. `Queue::connect` opens one
  more connection for the listener.
- `axa-api-tokens` 0.1.0, and the `api-tokens` feature as `axa::api_tokens` (T-33, TOK-1
  to TOK-4): `issue` makes `<prefix>_<id>_<secret>` tokens, kept only as the secret's
  SHA-256 hash, and `Record::verify` checks one in constant time against its scopes,
  expiry, and revocation, saying when to record its last use. It keeps no table of its
  own, and needs no new dependency: `sha2`, `uuid`, and `thiserror` are in the
  workspace.
- `axa::extract::Form` and `FormContext` (T-36, ERR-17, ERR-18): a form body rejected
  with a `415` or `422` problem quoting nothing, and the values and field errors of a
  form sent back to be fixed, for a Tera page, with secret fields hidden.
- Limits shared across replicas in `axa-request-rate-limit` (T-25, RAT-17 to RAT-19):
  with its `postgres` or `redis` feature, or `axa`'s `ratelimit-postgres` or
  `ratelimit-redis`, `shared::SharedLimiter` counts each request in one upsert on
  Postgres, or one atomic `INCR` and `EXPIRE NX` on Redis, keyed by a hash under the
  service's secret. `WhenDown` is the service's choice of what a store outage does. The
  crate gains optional `sqlx` and `redis`, already in the workspace, and `thiserror`.
- Background migrations in `axa-postgres-sqlx` (T-30, SQX-13, SQX-14): `Background`
  names statements that cannot run in a transaction, such as `CREATE INDEX
  CONCURRENTLY`, and `run_background` runs those not yet recorded in
  `axa_background_migrations`, one process at a time under an advisory lock.
  `pending_background` names them for `Checks::migrations`.
- `INTERNAL_PORT` (T-31, HLT-14, HLT-15): a second listener for the health routes and
  `/metrics.prom` alone, which the main port then answers `404`. `service health` asks
  it. Unset, nothing changes.
- Tokio runtime and task metrics (T-38, PRM-3): the `tokio` feature of
  `axa-prometheus-metrics`, or `axa`'s `prometheus-tokio`, adds
  `runtime::TokioMetrics`, read at each scrape, with `task(name)` for a `TaskMonitor`
  whose polls, scheduling delay, and idle time are counted under that name. It adds the
  `tokio-metrics` dependency.
- `PROXY_PROTOCOL_FROM` (T-39, SRV-17): a connection from one of these ranges starts with
  a PROXY protocol header, version 1 or 2, and the client it names is the address a
  handler sees. A connection from them without one is closed, and one from anywhere else
  is served as before. It adds the `ppp` dependency, which brings `thiserror` 1 beside
  the workspace's `thiserror` 2.
- OpenAPI conformance in `axa-test` (T-40, TST-10): with the `openapi` feature,
  `openapi::Conformance::assert` fails a test unless a real response's status, content
  type, and JSON body are what the OpenAPI 3.1 document says for its operation. It adds
  the `jsonschema` dependency to `axa-test` alone, without its features that fetch
  schemas.

### Changed

- `config::Server` has `internal_port` and `proxy_protocol_from`, so a service that
  builds a `Server` field by field adds `internal_port: None` and
  `proxy_protocol_from: Vec::new()`.
- `config::Config::settings` lists `MAX_CONNECTIONS` once, where it listed it twice.
- `cli::Command` has a `Health` variant, so a `match` on it adds an arm, answering it
  with `axa::cli::health` before connecting to anything.
- `axa_web_session::layer` takes the `SessionOptions` too, `layer(store, &options)`, for
  the sign-in lifetime, and answers a `Stack` of `SignInDeadline` and `SessionLayer`. A
  session signed in before the upgrade has no time of sign-in, so it runs on to its
  idle lifetime as before.

## [0.15.0] - 2026-11-15

This covers `axa` 0.15.0, `axa-test` 0.6.0, `axa-postgres-job-queue` 0.4.0,
`axa-mysql-job-queue` 0.3.0, and two new crates, `axa-mail` 0.1.0 and
`axa-storage-with-apache-arrow-and-aws` 0.1.0. `axa-sqlite-job-queue` has unique jobs and
cron schedules too, but stays unpublished with the other SQLite crates, and as in 0.13
and 0.14 the `sqlite-*` features are left out of the published `axa`. To upgrade, read
[Upgrading to Axa 0.15](help/upgrading-to-0.15/index.md).

### Added

- `NewJob::unique(key)` in all three job queues (T-27, WRK-31 to WRK-34): while a job of
  the same name, tenant, and key is queued or running, enqueuing another adds nothing and
  answers that job's id. A unique index holds it, across replicas and against a job in a
  transaction not yet committed. `retry` leaves a failed job alone while another of its
  key is queued or running. `JobInfo::unique_key` shows the key. Setup adds a
  `unique_key` column and the `axa_queue_unique` index, and `check` requires both, so a
  service on `connect_existing` runs the new `SETUP_STATEMENTS` in a migration first.
- `Schedule::cron(name, pattern, job)` in all three job queues, and `Queue::cron` in
  `axa::queue` (T-29, WRK-35 to WRK-39): a job at each time a cron pattern names, such
  as `"0 2 * * *"`, in UTC on the database's clock, each due time queued once across
  replicas, missed times queued once, and a due time skipped while the last job runs.
  `ScheduleInfo::cron` and `Schedule::cron_pattern` give the pattern. Setup adds a `cron`
  column to `axa_schedule`, which `check` requires. The queues depend on `croner` 4,
  with its `chrono` feature only.
- `axa-mail` 0.1.0, and the `mail` feature as `axa::mail` (T-23, MAIL-1 to MAIL-5):
  `Mailer::from_url` sends over `smtps://`, `smtp://` with `tls=required`, a `file://`
  directory, or `memory:`, and with `production` refuses SMTP without TLS and the file
  and memory transports. `Mailer::memory` gives a test the `Outbox` it keeps messages
  in. It does not queue mail. It depends on `lettre` 0.11, with rustls on ring and the
  web's root certificates, and no native TLS.
- `axa-storage-with-apache-arrow-and-aws` 0.1.0, and the `storage` feature as
  `axa::storage` (T-24, STO-1 to STO-6): `Storage::from_url` keeps objects on S3, on
  local disk, or in memory, with production refusing memory and S3 over plain `http`.
  Every object is named by a `Key`, which refuses one that could climb out of the store.
  `get_limited` refuses an object past its limit before reading it, and
  `presigned_get` and `presigned_put` sign a URL for one S3 object. It depends on
  `object_store` 0.14 with `fs`, `aws-base`, and `ring`, and on `reqwest` 0.13 and
  `rustls` with ring alone: `object_store`'s `aws` feature would build rustls with
  `aws-lc-rs` beside ring, and rustls would then panic at the first TLS connection in a
  service with any other TLS feature. `install_ring_provider` installs ring's provider
  for an S3 store a service builds itself.

### Changed

- `axa_mysql_job_queue::enqueue_on` takes a `&mut MySqlConnection`, such as
  `&mut transaction`, rather than any executor, as a unique job needs two statements on
  MySQL (MYQ-7). `Queue::enqueue_job` is unchanged.

## [0.14.0] - 2026-11-15

This covers `axa` 0.14.0, `axa-test` 0.5.0, `axa-webhooks` 0.1.1,
`axa-paseto-auth` 0.7.1, `axa-keycloak-auth` 0.5.1, `axa-cursor-pagination` 0.1.2,
`axa-postgres-seaorm` 0.4.1, `axa-postgres-diesel` 0.3.1, `axa-postgres-toasty` 0.2.1,
`axa-postgres-job-queue` 0.3.0, `axa-mysql-job-queue` 0.2.0,
`axa-transactional-outbox` 0.4.0, and `axa-mysql-sqlx`, `axa-mysql-seaorm`,
`axa-mysql-diesel`, and `axa-mysql-toasty` 0.2.0. `axa-request-rate-limit` changed only
in its tests and docs, so it is not republished. `axa-sqlite-job-queue` has the tenant
column too, but stays unpublished with the other SQLite crates, and as in 0.13 the
`sqlite-*` features are left out of the published `axa`. To upgrade, read
[Upgrading to Axa 0.14](help/upgrading-to-0.14/index.md).

### Changed

- **The outbox writes a `tenant` column**, and `Event`, `Claimed`, and `Refused` grow
  with it. A service on `Outbox::connect_existing` runs `SETUP_STATEMENTS` again.
- **The job queues write a `tenant` column**, which `Queue::connect` adds. A service on
  `Queue::connect_existing` runs `SETUP_STATEMENTS` again before it deploys.
- **`config::Http` has `log_tenant`**, so a service that builds one by hand adds
  `log_tenant: false`. See [Upgrading to Axa 0.14](help/upgrading-to-0.14/index.md).
- **Each MySQL crate's `PoolConfig` has `statement_timeout_ms` and `read_only`**, so
  code that builds one field by field adds them.
- **`DB_STATEMENT_TIMEOUT_MS` and `DB_READ_ONLY` work on MySQL** (CFG-27), where
  production refused them before. SQLite still refuses both.
- **A stale plan through SeaORM, Diesel, or Toasty is a `503`** (DB-10) to try again,
  rather than a `500`, as it was already through sqlx.

### Added

- **`Verified` with `AppContext`** (WHK-7): with the `webhooks` feature, the
  `axa::webhooks::Verified` extractor works on Axa's own state, taking the `Verifier`
  from `ctx.shared_store`. In 0.13.0 a service had to call `verify` itself. With no
  verifier there, every delivery is refused with a `500`, code
  `webhook_verifier_missing`, and an error is logged.
- **A limit per tenant** (T-49, TN-7, RAT-16): `Tenant::from_extensions` in
  `axa-paseto-auth` and `axa-keycloak-auth` (PST-16, KCK-16) reads the verified tenant
  from a request's extensions, for a `ratelimit::by_key` key of `(tenant, class)`
  layered inside the guard. `examples/multi-tenant` limits each tenant's reads and
  writes apart.
- **The tenant on the request span** (T-51, TN-9, MID-30, PST-17, KCK-17): with
  `HTTP_LOG_TENANT=true`, the request span has a `tenant` field, which the auth crates'
  guards fill with the tenant they verified, so every log line for a request carries
  it. Off by default. No metric is labelled by tenant.
- **A suspended tenant refused** (T-53, TN-11, PST-18, KCK-18): `refuse_suspended` in
  both auth crates, layered inside the guard, asks a `SuspendedCheck` the service
  passes in, and refuses a suspended tenant's callers with `403`, code
  `tenant_suspended`, from their next request, with an audit line.
- **A cursor bound to the tenant** (T-50, TN-8, PAG-15): `CursorPage::new_in` in
  `axa-cursor-pagination` signs a cursor over a context, such as the tenant, so a
  cursor made in one tenant is refused in another. `CursorPage::new`'s cursors are
  unchanged.
- **A tenant on a job** (T-48, TN-5, WRK-29, WRK-30, JOB-5, MYQ-6): in all three job
  queues, `NewJob::tenant` keeps a job's tenant in a new nullable `tenant` column,
  checked as a tenant id, and `Queue::handle_with_tenant` hands it to the handler
  beside the arguments. A handler registered with `handle` fails a tenant's job rather
  than run it with no tenant. In `axa`, `BackgroundWorker::perform_later_for` queues a
  job for a tenant, and `perform_for` runs it, refusing it by default.
- **A tenant on an outbox event** (T-52, TN-10, OBX-40, OBX-41): `Event::for_tenant` in
  `axa-transactional-outbox` keeps the event's tenant, which the relay gets as
  `Claimed::tenant`. Order is kept per tenant, topic, and key, and the fingerprint
  covers the tenant, while an event with none keeps its old fingerprint.
- **MySQL session settings** (T-17, MYX-15, MYO-13, MYD-12, MYT-10): in all four
  MySQL crates, `statement_timeout_ms` sets `max_execution_time`, which stops only a
  read-only `SELECT`, and `read_only` sets `transaction_read_only`, in one
  `SET SESSION` on each connection. MySQL has no application name a session can set.
- **Stale plans retired in every Postgres pool** (T-18, SOR-7, DSL-8, TOA-6):
  `is_stale_plan` and `note_stale_plan` in `axa-postgres-seaorm`,
  `axa-postgres-diesel`, and `axa-postgres-toasty`, as `axa-postgres-sqlx` has had, so
  a connection whose cached plan a migration made stale is retired and the next
  attempt prepares it afresh. Toasty's pool records each one itself.
- **`Verifier::without_keys`, `Verifier::has_keys`, and `Refusal::NoKey`** in
  `axa-webhooks` 0.1.1 (WHK-6): a verifier with no key refuses every delivery, as a
  `500`, rather than letting one through.

## [0.13.0] - 2026-11-14

This covers `axa` 0.13.0, `axa-postgres-sqlx` 0.2.0, `axa-postgres-seaorm` 0.4.0,
`axa-postgres-diesel` 0.3.0, `axa-postgres-toasty` 0.2.0, `axa-paseto-auth` 0.7.0,
`axa-keycloak-auth` 0.5.0, `axa-redis-cache` 0.2.0, and `axa-test` 0.4.0, and the new
`axa-webhooks` 0.1.0 and `axa-http-client` 0.1.0. As in 0.12, the `sqlite-*` features
are left out of the published `axa` until the SQLite crates can be published. To
upgrade, read [Upgrading to Axa 0.13](help/upgrading-to-0.13/index.md).

### Added

- **Two new examples**: [`examples/webhooks`](examples/webhooks), verifying signed
  webhooks and sending them to a subscriber that may not be a private address, and
  [`examples/file-drop`](examples/file-drop), bounded uploads and safe downloads. CI
  builds and tests both, and now builds each feature alone without dev-dependencies.
- **`axa-http-client`, as `axa::http_client` behind the new `http-client` feature**
  (OUT-1 to OUT-6): an outbound client, over `reqwest` with rustls, that refuses any
  address that is not public, in the URL in any form, after its own DNS lookup, and on
  every redirect, with `allow_hosts`, `allow_nets`, `https_only`, no proxy, and
  `bytes_limited` for a body. The spec has its threat model.
- **`axa-webhooks`, as `axa::webhooks` behind the new `webhooks` feature** (WHK-1 to
  WHK-5): Standard Webhooks signing and verifying, with HMAC-SHA256 `whsec_` secrets and
  Ed25519 `whsk_` and `whpk_` keys, one signature per key while a key rotates, a
  five-minute timestamp window, and a `Verified` extractor answering a problem.
- **`axa_test::postgres::TestDatabase`**, behind `axa-test`'s new `postgres-sqlx`
  feature (TST-5 to TST-7): a Postgres database for each test, cloned from a template
  migrated once and named for its migrations, dropped by `close` or by the guard, with
  any left by an ended run swept by the next.
- **`axa::upload`, behind the new `upload` feature** (UPL-1 to UPL-4): `upload::read`
  takes Axum's `Multipart` and holds it to `Limits` on the total, each file, each text
  field, text in memory, and the number of parts and files, as `413` problems naming
  the limit, with `415` for a file type `accept` does not list. Files go to temporary
  files, deleted on drop unless `File::persist` keeps them, with cleaned names. It adds
  `tempfile`.
- **A JSON Pointer in a rejected JSON body's problem** (ERR-15): a body that parses but
  has a value that does not fit gets `errors: [{"pointer": "#/items/1/count"}]`,
  naming where and never what. It uses `serde_path_to_error`, which Axum already uses.
- **`config::Settings`** (CFG-28 to CFG-30): a service reads its own variables with
  Axa's rules, a blank value unset, every problem named at once, no secret quoted, and
  `finish` refusing a production boot with any problem. `secret` and `required_secret`
  read `NAME` or a file `NAME_FILE` names, refusing both, and `DB_URL` may come from
  `DB_URL_FILE`.
- **A cross-site write guard in the standard stack** (MID-23 to MID-28): an unsafe
  method or a WebSocket upgrade with `sec-fetch-site: cross-site` is `403`, code
  `cross_site_write_refused`, and with no `sec-fetch-site`, an `origin` that is not the
  request's host is `403`, code `origin_mismatch`. A request with neither header passes.
  An origin `CORS_ALLOWED_ORIGINS` lists passes and gets its CORS headers, and the
  refusal carries the request id and security headers.
- **`Http::cross_site_paths`**, set in code, for a route that takes a cross-site write
  by design, such as an identity provider's `form_post` callback.
- **A `Tenant` extractor in `axa-paseto-auth` and `axa-keycloak-auth`** (PST-13 to
  PST-15, KCK-14, KCK-15): exactly one value of the token's `tenant` attribute, or the
  one `GuardConfig::tenant_attribute` names, read only from a caller the guard verified
  and allowed. No verified caller is `401`, and no tenant, two, or one that is not a
  lower-case DNS label is `403`, code `no_tenant`, with an `auth_refused` line.
- **`axa_postgres_sqlx::begin_with`** (SQX-8, SQX-9): a transaction with settings such
  as `app.tenant` set for its length only, bound, for Postgres row-level security. It
  sets only custom dotted names, and refuses `role`, `search_path`, and the like.
- **`axa_test::paseto::TestKeys`**, behind `axa-test`'s new `paseto` feature (TST-4):
  PASETO tokens for tests, signed under a published throwaway key, with
  `.attr("tenant", ["acme"])` and the rest, and the verifier that accepts them.
- **`axa_test::isolation`** (TST-3): `assert_hidden` sends probes of a resource as
  another tenant and fails, naming each, on any answer but `404`, a `403` among them,
  or a list that shows the owner's text.
- **`axa_redis_cache::Cache::for_tenant`** (RDS-8, RDS-9): a cache whose every key is
  one tenant's, under `prefix#tenant:`, which no key of the service's own or of another
  tenant can equal, so one tenant's cached answer is never served to another.
- **Row-level security settings and checks in the other Postgres crates** (SOR-5,
  DSL-6, TOA-4): `axa_postgres_seaorm::begin_with` and `axa_postgres_toasty::begin_with`
  give a transaction with the settings, and `axa_postgres_diesel::set_local` sets them
  inside a Diesel transaction, refusing a connection with none open. Each has
  `row_security`, so `require_row_security` works with any Postgres database feature.
  MySQL and SQLite have no row-level security, so their crates have neither.
- **`axa::db::require_row_security`** (DB-9, SQX-10), with any Postgres database feature: at boot,
  production refuses a role that is a superuser or has `BYPASSRLS`, and any named table
  without row-level security forced, as each would let a policy silently do nothing.
  Development warns. `axa_postgres_sqlx::row_security` gives the report.
- **Safe downloads in `axa::format`** (FMT-5 to FMT-8): `download` sends a body as a
  file, and `content_disposition` makes its header, `inline` only for a raster image,
  audio, video, or plain text, which cannot run script, and `attachment` for HTML, SVG,
  PDF, and anything else. `clean_file_name` strips the path, control and bidirectional
  characters, and quotes, and a name that is not ASCII is sent as `filename*` too.
- **Postgres session settings** (SQX-12, SOR-6, DSL-7, TOA-5, CFG-27):
  `DB_STATEMENT_TIMEOUT_MS`, `DB_APPLICATION_NAME`, and `DB_READ_ONLY` reach every
  connection the Postgres crates open, as libpq's `options` and `application_name`.
  The application name is the database name stem unless set, so `pg_stat_activity`
  names the service. Production refuses either of the others with another database.
- **Readiness that waits for migrations** (HLT-12, HLT-13): `Checks::migrations` takes a
  function naming the pending migrations, and while any is pending, `/_health/ready` and
  `/_health/startup` answer `503` naming `migrations`, so a new pod gets no traffic
  against an old schema. `server::run_once_migrated` serves at once and starts the job
  loops only once nothing is pending.
- **Recovery from stale prepared statements** (SQX-11, DB-10): after a migration
  changes what a query returns, each pooled connection that cached it failed once with
  SQLSTATE `0A000`. `axa_postgres_sqlx::note_stale_plan` now has the pool retire every
  connection opened before it, and `axa::Error` calls it and answers `503` with
  `Retry-After`, so the retry runs on a fresh connection.

### Changed

- **The standard stack decodes a compressed request body** (MID-29): `gzip`, `deflate`,
  `br`, and `zstd`, with the body limit counted on decoded bytes, so a small body that
  expands past it is a `413`. An encoding it cannot decode is a `415`. A handler that
  read a compressed body itself now gets it decoded, without `content-encoding`.
- **Each Postgres crate's `PoolConfig` and `config::Database` have new fields**,
  `statement_timeout_ms`, `application_name`, and `read_only`, so code that builds one
  by hand, rather than with `PoolConfig::new` or `Config::from_env`, adds them.
- **`axa_redis_cache::Error` has a new variant, `TenantScope`**, so a `match` on it
  without a wildcard arm adds one.
- **`GuardConfig` in both auth crates has a new field, `tenant_attribute`**, so a
  service that builds one by hand, rather than with `GuardConfig::new`, adds it.
- **`config::Http` has a new field, `cross_site_paths`**, so a service that builds an
  `Http` by hand adds `cross_site_paths: Vec::new()`.
- **The standard stack refuses a cross-site write** (MID-23 to MID-28), where it let
  one through before. A route that takes one by design, such as an identity provider's
  `form_post` callback, is listed in `Http::cross_site_paths`, and a browser origin
  that writes from another site is listed in `CORS_ALLOWED_ORIGINS`.
- **`DB_URL` and `DB_URL_FILE` both set, or a `DB_URL_FILE` that cannot be read, stops
  the boot** in every environment (CFG-30).
- **`axa-test` 0.4.0 depends on `axa` 0.13**, so a service moves both together.

## [0.12.1] - 2026-11-10

This covers `axa` 0.12.1 and the new `axa-maud-templates` 0.1.0. As in 0.12.0, the
`sqlite-*` features are left out of the published `axa` until the SQLite crates can be
published.

### Added

- **`axa-maud-templates` 0.1.0, behind the `maud` feature, as `axa::maud`**: Maud
  compile-time HTML templates, with what `axa-tera-templates` gives Tera. Values are
  escaped unless wrapped in `PreEscaped`, a `Page` sends its own content security policy,
  and a handler's `Error`, from any error through `?`, answers a generic `500`. Maud's
  `html!` names the `maud` crate, so a service adds `maud = "0.27"` beside `axa`.

## [0.12.0] - 2026-11-10

This covers `axa` 0.12.0; the Postgres crates under their new names, `axa-postgres-sqlx`
0.1.3, `axa-postgres-seaorm` 0.3.0, `axa-postgres-diesel` 0.2.1, and `axa-postgres-toasty`
0.1.0; the new `axa-mysql-sqlx`, `axa-mysql-seaorm`, `axa-mysql-diesel`, and
`axa-mysql-toasty`, all 0.1.0; and new versions of `axa-transactional-outbox` 0.3.0 and
`axa-test` 0.3.0. `axa-sqlx` 0.1.4, `axa-seaorm` 0.3.1, `axa-diesel` 0.2.2, and
`axa-toasty` 0.1.1 are the last under those names, published only to say where each went.

The SQLite crates are in the repository and not published, and the `sqlite-sqlx`,
`sqlite-seaorm`, and `sqlite-diesel` features are left out of the published `axa`
0.12.0, as crates.io takes no feature that names an unpublished crate. Both come once sqlx
releases its fix for RUSTSEC-2026-0459.

Read [Upgrading to Axa 0.12](help/upgrading-to-0.12/index.md): for a service on Postgres,
the upgrade is renaming.

### Added

- **Database crates for MySQL and SQLite**, each with the shape of its Postgres sibling:
  `axa-mysql-sqlx`, `axa-mysql-seaorm`, `axa-mysql-diesel`, `axa-mysql-toasty`,
  `axa-sqlite-sqlx`, `axa-sqlite-seaorm`, and `axa-sqlite-diesel`, all 0.1.0, each behind
  the `axa` feature of its own name. Each makes `AppContext::db` its pool, and a violated
  constraint and a database that cannot serve for now answer as they do on Postgres.
  `axa-mysql-diesel` is pure Rust, with no `libmysqlclient`, and every MySQL crate reads
  TLS from the URL's `ssl-mode`. There is no SQLite Toasty crate, as Toasty's SQLite
  driver needs a newer `libsqlite3-sys` than sqlx allows in one build. The SQLite crates
  build `libsqlite3-sys` 0.37, which has RUSTSEC-2026-0459, so they are not published
  until sqlx raises its cap on it.
- **Production checks a MySQL `DB_URL` for TLS too**: `ssl-mode` of `REQUIRED`,
  `VERIFY_CA`, or `VERIFY_IDENTITY`, unless it stays on this machine. A SQLite `DB_URL`
  is a file on this machine, and a database `axa` does not know fails closed.
- **A development build with no `DB_URL` uses a local database of the kind
  `AppContext::db` holds**: Postgres, MySQL, or a SQLite file.

### Changed

- **The Postgres database crates are named for their database**: `axa-sqlx` is
  `axa-postgres-sqlx`, `axa-seaorm` is `axa-postgres-seaorm`, `axa-diesel` is
  `axa-postgres-diesel`, and `axa-toasty` is `axa-postgres-toasty`, each at the version
  it had. Rename them in `Cargo.toml`, and `axa_sqlx::` and the like in code.
- **The database features are named for their database and library**: `sqlx` is
  `postgres-sqlx`, `sea-orm` is `postgres-seaorm`, `diesel` is `postgres-diesel`, and
  `toasty` is `postgres-toasty`, and their modules are `axa::postgres_sqlx` and the like.
  `axa-transactional-outbox` 0.3.0's `sea-orm` feature is `seaorm`, and `axa-test` 0.3.0
  is for `axa` 0.12. With more than one
  database feature on, Postgres wins, then MySQL, then SQLite, and for each, sqlx, then
  SeaORM, Diesel, and Toasty.
- **`axa::Error::Diesel` holds a `DieselError`**, the same for each database's Diesel
  crate, with `Query`, `Pool`, and `Other`. `?` still turns a Diesel crate's error, and
  Diesel's own query error, into it.
- **A SeaORM feature builds sqlx too**, which SeaORM builds anyway, so that its errors are
  read as sqlx's are, on every database.
- **The crate description is "Accessories library for Axum websites, databases,
  microservices, and more."**


This covers `axa` 0.11.0, `axa-problem` 0.2.0 under its old name again, the new
`axa-mysql-job-queue` 0.1.0 and `axa-toasty` 0.1.0, and new versions of `axa-seaorm`
0.3.0, `axa-environment` 0.2.0, `axa-paseto-auth` 0.6.0, `axa-keycloak-auth` 0.4.0,
`axa-request-rate-limit` 0.3.0, `axa-test` 0.2.0, `axa-sqlx` 0.1.3, `axa-diesel` 0.2.1,
`axa-idempotency-key` 0.2.2, `axa-accepts-version-negotiation` 0.2.1, and
`axa-prometheus-metrics` 0.1.1. `axa-sqlite-job-queue` 0.1.0 is in the repository and
not yet published. It breaks 0.10 in its settings, health routes, and more, so read
[Upgrading to Axa 0.11](help/upgrading-to-0.11/index.md) before deploying it.

### Added

- **`server::Shutdown`**, an extractor that says when shutdown has begun, and waits for
  it, so a WebSocket or a stream of server-sent events ends itself rather than being cut
  off at `SHUTDOWN_TIMEOUT_SECONDS`.
- **`SHUTDOWN_DRAIN_SECONDS`**, 0 by default: told to stop, the server keeps accepting for
  that long while `/_health/ready` answers `503`, so that Kubernetes takes the pod out of
  the Service before it stops listening. `SHUTDOWN_TIMEOUT_SECONDS` counts from its end.
- **`RequestMetrics` in `axa-prometheus-metrics`**: request durations by method, route
  template, and status, with one `unmatched` label for requests that match no route.
- **`HTTP_PERMISSIONS_POLICY`**, the `permissions-policy` the stack sends.

- **`axa-mysql-job-queue` 0.1.0**, the MySQL twin of `axa-postgres-job-queue`: the same
  job loops, limits, delays, priorities, status, schedules, and acts, on MySQL 8.4 or
  later, with the same API and tables. It is a crate on its own, and not yet a feature
  of `axa`. Setup creates two triggers, which with binary logging on needs `SUPER` or
  `log_bin_trust_function_creators`, so run `SETUP_STATEMENTS` in a migration as such a
  role. MySQL has no `TRUNCATE` trigger, so give the service's role no `DROP` on
  `axa_job_acts`.
- **`axa-sqlite-job-queue` 0.1.0**, the SQLite twin of `axa-postgres-job-queue`, for a
  service on one machine: the same API, tables, and states, on a file. A claim is one
  `UPDATE ... RETURNING`, and a schedule's tick a `BEGIN IMMEDIATE` transaction, so
  each job and each due time goes out once across processes. Its tests need no server.
  It is not published until sqlx releases the raised cap on `libsqlite3-sys`, as the
  copy sqlx 0.9.0 builds has CVE-2026-119375.
- **`axa-toasty` 0.1.0 and the `toasty` feature**, for Postgres over
  [Toasty](https://github.com/tokio-rs/toasty) 0.11. `AppContext::db` becomes a
  `toasty::Db`, and `axa::db::connect` takes the models as well as the configuration.
  Toasty migrations go forward only, so there is no `revert`.
- **The four database crates have the same shape**: `Pool`, `Error`, `PoolConfig`,
  `connect`, `ping`, `migrate`, `pending`, `truncate`, `dangerously_recreate`,
  `is_unique_violation`, and `quote_identifier`, and `revert` but for Toasty.
  `axa-sqlx` gains `Pool`, `Error`, and `pending`. `axa-seaorm` gains `Pool`, `Error`,
  `ping`, `migrate`, `revert`, `pending`, `truncate`, `dangerously_recreate`,
  `is_unique_violation`, and `quote_identifier`. `axa-diesel` makes `web_tls` public.
- **The `diesel` feature makes `AppContext::db` a Diesel pool**, which readiness
  checks, and `axa::db::connect` opens from configuration. `axa::Error` takes a Diesel
  error with `?`, and a broken constraint answers `409` or `422` as it does for sqlx.

### Changed

- **A `401` from `axa-paseto-auth` and `axa-keycloak-auth` carries
  `WWW-Authenticate: Bearer`**, as RFC 9110 requires. It has no `error` parameter, which
  would say why.
- **`/_health/ready` answers `503`, `code` `shutting_down`, from the moment shutdown
  begins**, whatever its checks say.
- **The body limit binds a handler that reads the body itself**, not only the extractors.
  `middleware::body_limit` now wraps a route, `body_limit(post(upload), bytes)`, in place
  of `post(upload).layer(body_limit(bytes))`, and raises both.
- **A database that cannot serve for now answers `503`**, `code` `unavailable`, with
  `Retry-After: 5`, in place of `500`: a pool with no free connection, a lost connection,
  or a read-only, shutting-down, or full server, through any of the four database crates.
- **The stack sends `cross-origin-opener-policy` and `cross-origin-resource-policy` of
  `same-origin`, and a `permissions-policy`** that turns off the camera, microphone,
  location, payment, USB, sensors, and ad topics. A handler's own values win. A service
  whose images or fonts another site loads sets its own `cross-origin-resource-policy`
  on those routes.
- **A response that sets a cookie is `no-store`** unless its handler said how to cache
  it, and compression skips any response that sets a cookie or is `no-store`, against
  BREACH.
- **`authorization`, `proxy-authorization`, `cookie`, and `set-cookie` are marked
  sensitive** in the standard stack, so no layer records them.
- **`config::Server` has `shutdown_drain_seconds`, and `config::Http` has
  `permissions_policy`**, so a service that builds either by hand adds the field.
- **The health routes follow Kubernetes' three probes**: `/_health/live`,
  `/_health/ready`, and `/_health/startup`, in place of `/_ping`, `/_health`, and
  `/_readiness`, which now answer `404`. Point each liveness, readiness, and startup
  probe, load balancer, and uptime check at its new route before upgrading.
  `/_health/live` asks nothing. `/_health/ready` asks what `/_readiness` asked: the
  database, the queue, and the named checks. `/_health/startup` is new, asks only the
  database, and once it passes, passes for good, answering `not_started` until then.
  `axa-paseto-auth` and `axa-keycloak-auth` leave the three paths public, and
  `axa-request-rate-limit` exempts them, in place of the old ones.
- **`axa::model` and `axa::validation` work with every database**, and come with any
  of `sqlx`, `sea-orm`, `diesel`, or `toasty`, through a new `model` feature they turn
  on. `ModelError` has a variant for each database's error: `DbErr`, as before, and
  `Sqlx`, `Diesel`, and `Toasty`. Code that names `axa::model` or `axa::validation`
  does not change.
- **`axa-seaorm` 0.3.0 no longer has `model` or `validation`**, which moved to `axa`.
  A service that depends on `axa-seaorm` alone and names `axa_seaorm::model` or
  `axa_seaorm::validation` uses `axa::model` and `axa::validation` instead.
- **With both `sqlx` and `sea-orm` on, `AppContext::db` is now the `PgPool`**, not the
  SeaORM connection, because sqlx is not an ORM. With more than one database feature
  on, `sqlx` wins, then `sea-orm`, `diesel`, and `toasty`. A service that turns on
  both and uses `ctx.db` as a `DatabaseConnection` turns off `sqlx`, or keeps its own
  SeaORM connection.
- **`axa-diesel`'s `PoolConfig` leaves the connection string out of its `Debug`
  text**, as the sqlx and SeaORM ones do. It printed the password before.
- **`AppContext`'s `Debug` text names the database by its type**, as a Diesel pool has
  no `Debug` text of its own.
- **`axa-problem-details-for-http-apis` is `axa-problem` again**, at 0.2.0, with the
  same code as `axa-problem-details-for-http-apis` 0.1.0. `axa::problem` is unchanged.
  A service that depends on the crate directly renames it in `Cargo.toml` and its
  `use axa_problem_details_for_http_apis` lines to `axa-problem` and `axa_problem`.
- **The database URL is read from `DB_URL`, not `DATABASE_URL`.** It sits with the
  other `DB_` settings. A service that still sets only `DATABASE_URL` has no database
  URL: production refuses to boot, naming `DB_URL`, and development falls back to its
  default database. The `#[ignore]` suites read `AXA_TEST_DB_URL` in place of
  `AXA_TEST_DATABASE_URL`. Rename both in every Dockerfile, deploy config, `.env`
  file, and CI workflow.
- **Two HTTP settings are renamed to say what they limit.** `BODY_LIMIT_BYTES` is now
  `HTTP_REQUEST_BODY_LIMIT_BYTE_COUNT`, and `HEADER_READ_TIMEOUT_SECONDS` is now
  `HTTP_REQUEST_HEADER_READ_TIMEOUT_SECONDS`. The old names are not read, so a service
  that still sets one gets the default: `Defaults::body_limit` and 30 seconds. The
  Rust constant `config::DEFAULT_HEADER_READ_TIMEOUT_SECONDS` keeps its name.
- **`HTTP_CSP` is now `HTTP_CONTENT_SECURITY_POLICY`.** The old name is not read, so
  a service that set it to allow its pages' scripts or styles gets production's
  strict `default-src 'none'; frame-ancestors 'none'` instead, and its pages break.
  One that set it empty to send no policy now sends the strict one.

### Removed

- **`APP_ENV` is the only variable that names the environment.** `axa` and
  `axa-environment` no longer read Loco's environment variable as a fallback, and
  `axa_environment::VARIABLES` is now `["APP_ENV"]`. A service that still sets only
  the old variable runs as development in a debug build and production in a release
  build, so set `APP_ENV` in every Dockerfile, deploy config, and test script, and
  search your code for any guard that reads the old name itself.

### Fixed

- The Rust examples in the background jobs and idempotency keys guides, and in the
  `axa` skill, are now compiled as doctests, so they cannot drift from the API. CI
  gains a step, `cargo test --doc --features idempotency,paseto`, for the ones that
  need those features. Two examples stay unchecked, as they need `axa-test` or a
  database feature. The skill no longer calls idempotency keys unreleased.

## [0.10.0] - 2026-11-09

This covers `axa` 0.10.0 and fourteen crates new to crates.io, thirteen renamed and one new:
`axa-accepts-version-negotiation` 0.2.0, `axa-problem-details-for-http-apis` 0.1.0,
`axa-request-rate-limit` 0.2.0, `axa-idempotency-key` 0.2.1, `axa-postgres-job-queue`
0.2.0, `axa-transactional-outbox` 0.2.0, `axa-redis-cache` 0.1.1, `axa-web-session`
0.1.0, `axa-tera-templates` 0.2.1, `axa-prometheus-metrics` 0.1.0, `axa-openapi-docs`
0.1.0, `axa-keycloak-auth` 0.3.0, `axa-paseto-auth` 0.5.0, and the new `axa-test`
0.1.0. Each renamed crate is the code of the old crate's last version under its new
name. It breaks 0.9 in one place: the `testing` feature is now `axa-test`.

### Added

- `axa-test`, a new crate: the request-level test helpers, built on `axum-test`, as
  a dev-dependency of their own (spec TST-1, TST-2).

### Changed

- **Breaking: the `testing` feature is gone.** Its helpers are now the `axa-test`
  crate. A service drops `"testing"` from `axa`'s features, adds `axa-test = "0.1"`
  under `[dev-dependencies]`, and changes `axa::testing::prelude` to
  `axa_test::prelude` and `axa::TestServer` to `axa_test::TestServer`. The prelude
  holds the same names, `request`, `boot_test`, `TestApp`, `BootResult`, and
  `TestServer`.

  `axa::prelude` no longer brings them in. With `testing` on, it re-exported them, so
  a test file that imports only `use axa::prelude::*;` and calls `request`,
  `boot_test`, or `TestServer` now fails with E0425 or E0433. Add
  `use axa_test::prelude::*;` to each such file.

- The README no longer says which features no service uses yet, and spec P-2 and
  `AGENTS.md` no longer ask for that mark. P-2 itself stands: two consumers, or one
  with a safety case.
- The README, which crates.io shows, opens with one sentence saying what `axa`
  provides.
- The README's Installing section lists the crates as bullets, each led by its
  crate name, in place of the feature table.
- **Renamed crates**, so each name says what it does:

  | Old | New |
  |---|---|
  | `axa-versioning` | `axa-accepts-version-negotiation` |
  | `axa-problem` | `axa-problem-details-for-http-apis` |
  | `axa-ratelimit` | `axa-request-rate-limit` |
  | `axa-idempotency` | `axa-idempotency-key` |
  | `axa-worker` | `axa-postgres-job-queue` |
  | `axa-outbox` | `axa-transactional-outbox` |
  | `axa-redis` | `axa-redis-cache` |
  | `axa-session` | `axa-web-session` |
  | `axa-tera` | `axa-tera-templates` |
  | `axa-prometheus` | `axa-prometheus-metrics` |
  | `axa-openapi` | `axa-openapi-docs` |
  | `axa-keycloak` | `axa-keycloak-auth` |
  | `axa-paseto` | `axa-paseto-auth` |

  A service that depends on `axa` changes nothing for these: every feature and
  every `axa::` module keeps its name, and so does every table, such as
  `axa_queue`, `axa_outbox`, and `axa_idempotency`, so no migration is needed. A
  service that depends on one of these crates directly changes the name in its
  `Cargo.toml` and its `use` paths. The old names stay on crates.io at their last
  versions.

### Fixed

- `axa-opentelemetry`: a test now completes a TLS handshake with a collector whose
  root the system trusts, and is refused by one whose root it does not (spec OTL-4).
  It makes its roots with `rcgen`, a new dev-dependency, which ships in nothing.
- `axa-environment`: CI runs its tests in a release build too, proving a release
  binary given no name is production (spec ENV-4).
- Spec CLI-9 now says what `axa` owns: `check` returns the refusal, and a `main` that
  hands it on exits non-zero.
- `axa-redis`: a Redis test now proves a failed read, from a lost connection or a
  stalled Redis, is logged without its key (spec RDS-7). No spec row is left
  unverified.
- `axa-idempotency`: two Postgres tests that lose a run no longer drop its request
  after a set 100 ms. On a slow machine the run had not started, so the retry became
  the run that hangs, and CI hung for three hours. They now drop it once it has
  started. CI's `check` job stops after 30 minutes.
- CI's `cargo audit` ignores RUSTSEC-2026-0459 (C SQLite in `libsqlite3-sys` 0.37)
  until sqlx releases the raised cap on it. Nothing in `axa` builds SQLite, and
  `cargo deny` still checks what is built.

## [0.9.1] - 2026-11-08

This covers `axa` 0.9.1 and `axa-idempotency` 0.2.1. Nothing breaks, and a service has
nothing to change. A client polling a run still going is told to wait longer.

### Changed

- `axa-idempotency`: a duplicate of a run still going is told to wait as long as the
  first has run so far, rounded up, from 1 second to the end of its lease. It was
  always told 1 second, so a client that obeyed asked about a lost run once a second
  for up to 24 hours. Now it asks some 17 times.

### Fixed

- `axa-redis`: tests now prove that a log line names neither a key nor a stored value,
  for an unreadable entry and for a failed cache write (spec RDS-7).

## [0.9.0] - 2026-11-08

This covers `axa` 0.9.0, `axa-idempotency` 0.2.0, and `axa-worker` 0.2.0. All three
break; see [Upgrading to 0.9](help/upgrading-to-0.3/index.md#upgrading-to-09).
`axa-offset-pagination` leaves the workspace, and is not published again.

### Removed

- **Offset paging, with `axa-offset-pagination`, breaking (P-10).** `axa` has no
  `offset-pagination` or `pagination` feature, and no `axa::offset_pagination` or
  `axa::pagination`. Its total could count rows a record policy hides. Page with
  `cursor-pagination`. The crate stays on crates.io for Axa 0.8 and earlier, and is not
  published again. See
  [Upgrading to 0.9](help/upgrading-to-0.3/index.md#upgrading-to-09).

### Changed

- **`axa-idempotency` 0.2.0 holds a lost run's key for its whole `ttl`, and breaks.** A
  run lost to a crash, a hang-up, a panic, or a timeout may have done its work. Its
  claim used to lapse after a minute, and a retry of the same request then ran the
  write again. Now the lease is the key's `ttl` by default, so a retry gets the `409`
  `idempotency_in_progress` until the key expires, and the write never runs twice under
  one key (P-10).
  - `lease` is gone. `rerun_abandoned_after(lease)` sets a shorter lease, and says in
    its name that it lets the write run a second time.
  - `rerun_abandoned_after` panics at boot under 60 ms or over the `ttl`, and `ttl`
    panics under 60 ms or under a lease already set.
  - A run reports in every third of its lease, so every 8 hours under the default
    24-hour `ttl`.
- **`axa-worker` 0.2.0 keeps a person's acts on jobs as a record, and breaks.** Job rows
  stay state. `cancel` and `retry`, and the release of a job in `needs_review`, now take
  the caller's transaction, a `by`, and a `reason`, and append the act to a new
  insert-only `axa_job_acts` in the same statement as the change, so a service's audit
  row commits with both. Its triggers refuse `UPDATE`, `DELETE`, and `TRUNCATE` from any
  role, and `connect_existing` refuses to start without them. Acts outlive the job's
  row, and `Queue::acts` reads them. The forms that took a pool are gone. See
  [Upgrading axa-worker to 0.2](help/upgrading-to-0.3/index.md#axa-worker-02).

### Fixed

- Two `axa-worker` schedule tests failed on a busy machine. Six replicas finishing every
  job at once could deadlock each other, so each now finishes only rows no other holds.
  The test of due times allowed a job half an interval to be queued, and a slow poller
  took longer. It now allows a whole interval, and the due times are still checked
  exactly.

## [0.8.0] - 2026-11-08

This covers `axa` 0.8.0, `axa-outbox` 0.2.0, and `axa-cursor-pagination` 0.1.1.
`axa-outbox` 0.2.0 breaks; see
[Upgrading to 0.8](help/upgrading-to-0.3/index.md#upgrading-to-08). Nothing else a
service uses changes.

### Added

- A test for LOG-4, the one requirement in the spec with no test at all: logs written
  to a pipe carry no colour.
- A test for CFG-16's last part: `logger::init` writes settings warnings to stderr,
  even with logging off.
- **`outbox-encryption`, and the `encryption` feature of `axa-outbox`:** payloads sealed
  at rest with XChaCha20-Poly1305 under keys the service supplies, bound to their event,
  with a key id so that a key can be replaced. A key's material is wiped from memory
  when it is dropped. It adds `chacha20poly1305` 0.11, and uses `zeroize`, already in
  the workspace through `axa-paseto`.
- `axa::outbox::inbox::seen`, an insert-only inbox a consumer dedupes with in its own
  transaction.

### Changed

- **`axa-outbox` 0.2.0 keeps a record, and breaks.** An event and everything that
  happened to it are only ever inserted, into `axa_outbox_events`,
  `axa_outbox_attempts`, and `axa_outbox_payloads`, and their triggers refuse `UPDATE`,
  `DELETE`, and `TRUNCATE` from any role. An event's state is its latest attempt, and
  every attempt names its relay and its claim. `connect_existing` refuses to start
  without the triggers. See
  [Upgrading axa-outbox to 0.2](help/upgrading-to-0.3/index.md#upgrading-axa-outbox-to-02).
  - `Outbox::run` takes a decision, run before the publisher in the claim's
    transaction, answering `Deliver`, `Refuse`, which is final, or `Hold`, which charges
    nothing. It also takes a record, run in each outcome's transaction, so a service's
    audit row commits with the outcome. Both are required: `decide::deliver_all` and
    `record::nothing` say there is neither.
  - The outcome methods of a service's own loop, `delivered`, `failed`, `refused`, and
    `returned`, take the caller's transaction, and there is no form that takes a pool.
  - Nothing is swept: `retention_days`, `purge_sent`, and `retry_failed` are gone. A
    person puts a failed event back with `release`, and erases a payload with `erase`,
    each naming who and why.
  - A fingerprint is checked before each decision, and a changed event is
    `failed: tampered` and never published.
  - A reason is a code of at most 200 characters with no line breaks. Free error text is
    never stored or logged.
  - `write` refuses a payload over 64 KiB. `Writer` takes other limits and a list of
    denied field names.
  - A topic can be given `Order::None`.
  - `IMPORT_STATEMENTS` copy the 0.1.0 table's rows into the record.
  - The working state is guarded too. `axa_outbox_owed` changes only as the record
    does, apart from a hold of at most a day, and `REBUILD_OWED_STATEMENTS` make it again
    from the record. A lease cannot be dated ahead or moved. `hold_interval` is at most a
    day.
- The spec gains principles P-7 to P-10, and P-2 admits code that one service needs to
  keep a control it is held to.
- `axa-cursor-pagination` uses `base64` 0.23. Cursors are encoded as before, so a
  cursor issued by 0.1.0 still reads.
- The `axa` agent skill explains how to page a collection with signed cursors.

### Fixed

- An `axa-outbox` relay given up on could mark a row sent by its id alone. Every outcome
  now matches the claim it ends.
- Two `axa-outbox` heartbeat tests waited a fixed 100 ms, and could fail on a busy
  machine. They now wait for the claim and for the relay to report in.
- `axa-tracing`'s stalled-runtime test could stop the monitor before it logged, and
  failed about one run in twenty. It now waits for the warning.
- `axa-worker`'s delayed-job test gave its job 400 ms, and on a slow CI runner the job
  came due before the test looked. It now has 2 seconds, and the test waits for it.

## [0.7.0] - 2026-11-07

This covers `axa` 0.7.0, `axa-ratelimit` 0.2.0, and five new crates: `axa-worker`
0.1.0, `axa-idempotency` 0.1.0, `axa-outbox` 0.1.0, `axa-cursor-pagination` 0.1.0, and
`axa-offset-pagination` 0.1.0. `axa-offset-pagination` supersedes `axa-pagination`
0.1.1. Some changes break; see
[Upgrading to Axa 0.3](help/upgrading-to-0.3/index.md), whose section on 0.7 says what
to change.

### Added

- **`axa-worker`, the queue's engine, now its own crate.** The `queue` feature uses it,
  and `axa::queue` keeps its paths and signatures. New in it:
  - A limit per job type in a process, `Queue::limit`, below `QueueOptions::workers`.
  - Delayed jobs, `run_in` and `run_at`, on the database's clock, including in a
    transaction with `queue::enqueue_job_on`, and `BackgroundWorker::perform_in`.
  - Priorities, and batches queued whole or not at all with `Queue::enqueue_all`.
  - A job's status by id with `Queue::job`, and `cancel`, `retry`, and `counts`.
  - A time limit only when one is set: `NewJob::timeout` or `BackgroundWorker::timeout`.
  - **A run that lost its claim is stopped**, and its job waits in `needs_review` for a
    person, instead of finishing or being retried by itself.
  - **Schedules**: `Queue::every` queues a job each interval, once per due time across
    replicas, with no drift, one job for missed times, and no stacking. `first_at` sets
    the first time. A schedule removed from code is archived, never deleted, and
    restored if it returns. `Queue::schedules` lists them.

- **`axa-ratelimit` 0.2.0, all opt-in, with today's behaviour unchanged by default:**
  - `Limiter::key` and the `by_key` layer count by a key a service takes from the
    request, such as the signed-in user. A request with no key is not counted.
  - `WhenFull` says what a key not yet held gets once `MAX_KEYS` are: `Share`, as
    before and still the default, `Allow`, or `Refuse`. `Verdict::overflowed` says
    when it decided.
  - `Verdict::first_refusal` is true once per key per window, so a service can write
    one audit row for a client that went over.
  - Every response from `by_client`, `by_key`, and `lock_out_failures` carries its
    `Verdict` as a response extension, for the service's own audit or metric layer.
  - `Limiter::set_limit_for` and `clear_limit_for` change one key's limit from its next
    request, with no restart. At most `MAX_OVERRIDES` are held, and past that setting
    another is refused, never making room by dropping one.
  - `by_client` warns once, without the address, when its first 100 requests all came
    from one private or loopback address, as they do from a proxy `TRUSTED_PROXIES`
    does not list. `axa-ratelimit` now depends on `tracing`, which `axa` already did.

- **Conditional requests, in `axa::conditional`.** The standard stack now answers `304` to
  a `GET` or `HEAD` holding the `ETag` of its answer, whoever set the tag, with weak
  comparison, lists, and `*` as RFC 9110 has them. A `304` keeps what the `200` would have
  said, such as `vary` and `cache-control`, and it gets the request id, security headers,
  and CORS headers. It is made from the answer the caller would have had, so a refused
  caller gets the refusal. PPM, CRM, and patient-flow had each written their own.
- `conditional::etag`, a layer a route or router opts into, gives a `GET`'s `200` a weak
  tag from a hash of its body. It reads only a body of exact known size up to
  `conditional::MAX_BODY` (8 MB), so streams and server-sent events pass through unread,
  and it skips `no-store`. No new dependency: the hash is std's.
- `ETag`, which goes on a response like any header: `ETag::weak` and `ETag::strong` from
  text, `ETag::weak_of` and `ETag::strong_of` from a value's JSON.
- `conditional::if_match`, `require_if_match`, and `if_match_holds` for a stale write,
  which is a `412` problem with the `code` `precondition_failed`, and a missing `If-Match`
  a `428` with `precondition_required`.

- **`axa-idempotency`, behind the `idempotency` feature:** `Idempotency-Key` handling
  over Postgres, so a retried write gets its first answer back, marked
  `Idempotent-Replayed: true`, instead of running twice. It is one layer, which a service
  adds inside its guards and inside `axa::middleware::apply`. A closure names the caller,
  and a key is per caller. The same key on a different request is a `422`, a duplicate
  while the first runs is a `409`, and a store that cannot be reached is a `503` before
  anything runs. A `4xx` or `5xx` frees the key. A run reports in while it works, so a
  crash frees a key in about a minute and a long handler is never run twice, and a run
  that lost its key cannot overwrite the next run's answer. Three services and the
  bulk jobs of four more had written their own. No service uses this yet.
  [Where the layer goes](help/idempotency-keys/index.md).
  `Idempotency::required` refuses a write with no key on the routes it names.
- With the `idempotency` feature, `Error` converts from `sqlx::Error`, so `?` works on
  `Idempotency::check` in a service on SeaORM.

- **`axa-outbox`, behind the `outbox` feature:** a transactional outbox and relay on
  Postgres. `outbox::write` puts an event in the caller's transaction, sqlx or SeaORM,
  and `Outbox::run` publishes it through a closure the service passes in, so the broker
  client stays in the service. It is at least once, keeps each key in order, charges
  a broker outage to no row, leaves a row it cannot publish as `failed` without holding
  up other keys, and brings back a claim whose relay died. A service with a batching
  client can run its own loop on `claim` and `sent`. Thirteen services had written
  their own outbox table, and ten their own relay. See
  [The transactional outbox](help/transactional-outbox/index.md). The `outbox` feature
  turns on `queue`.

- `SEND_STALL_TIMEOUT_SECONDS`, 60 by default, drops a client that has stopped reading a
  response. **Breaking:** `config::Server` gains `send_stall_timeout_seconds`, so code
  building one by hand must set it.

- **`axa-cursor-pagination`, behind the `cursor-pagination` feature:** signed cursor
  pages. A list takes `?limit=` and an opaque `?cursor=`, and answers a bare JSON array
  with `Link: rel="next"` while more rows follow, and no total, because a total would
  count rows the caller's record policy hides. A cursor is signed with HMAC-SHA256 under
  the service's `CursorKey`, over its position and its query, so a caller cannot make
  one up, edit one, or carry one to another list or filter. A bad limit or cursor is a
  `422`, never clamped, and converts to `axa::Error`. CRM pages this way (CRM-T51), with
  an unsigned cursor. It adds `hmac`, `sha2`, and `base64`, which `axa` already pulled
  in through other crates.

### Changed

- **The queue's tables change.** `axa_queue` gains `priority` and `timeout_ms`, and
  there is a new `axa_schedule`. `Queue::connect` adds them. A service on
  `Queue::connect_existing` must run the new `queue::SETUP_STATEMENTS`, which now has
  eight statements, or it stops at boot.
- **A run that finishes after its claim was taken now marks its job `needs_review`**,
  where it only logged before.
- Cancelled rows are deleted with finished ones after `retention_days`.
- A job's error text kept on its row is cut to 1024 bytes.
- `Queue::run` stops its jobs when it is dropped, so a hung job no longer outlives the
  shutdown time limit in the background.
- The queue's pool has `workers + 2` connections, one more than before, for schedules.

- **`axa-pagination` is now `axa-offset-pagination`**, with the same API, and the
  published `axa-pagination` 0.1.1 is superseded. Its feature is `offset-pagination`,
  as `axa::offset_pagination`. The `pagination` feature and `axa::pagination` path stay
  as its old names, and will go. Its documentation now says plainly that offset paging
  is insecure, and points to `axa-cursor-pagination`.
- With origins listed, CORS exposes `etag`, so a page can read a tag to send back.

### Fixed

- A client that stopped reading a streaming response held its connection slot for ever,
  and could hold up shutdown until its limit. The keep-alive limit only covers a response
  whose body has ended, so now the send stall limit covers both.

## [0.6.2] - 2026-11-07

This covers `axa` 0.6.2. No subcrate changes. A write that breaks a check or not-null
constraint answers `422`, not `500`; see
[Upgrading to Axa 0.3](help/upgrading-to-0.3/index.md), whose section on 0.6.2 says what
to check.

### Fixed

- **A violated check or not-null constraint answered `500` and logged an error.** The
  write was the caller's mistake, as a unique or foreign key violation is. It now
  answers `422` with code `unprocessable_entity`, and logs as a client's mistake. Its
  detail names no column or value: "A value is outside what this field allows" or "A
  required value is missing". This holds through sqlx, `Error::DB`, and
  `ModelError::DbErr`.

## [0.6.1] - 2026-11-07

This covers `axa` 0.6.1. No subcrate changes. A rejected JSON body's `code` changes at
`413`, `415`, and `422`; see
[Upgrading to Axa 0.3](help/upgrading-to-0.3/index.md), whose section on 0.6.1 says what
to check.

### Fixed

- **The keep-alive limit cut off a response still reaching a slow client.** `hyper`
  drops a response's body once it holds the last of it, so a body in one piece, such as
  JSON or a `Vec`, started the idle timer as sending began. A response taking over 75
  seconds to deliver was truncated, and at shutdown too. A connection now counts as idle
  from the last byte written.
- An upgraded connection released its slot, so WebSockets did not count towards
  `MAX_CONNECTIONS`. It now keeps the slot until its socket closes.
- A constraint violation through the model layer, as `ModelError::DbErr`, answered `500`
  and logged an error. It now answers `409`, as `Error::DB` does.
- `axa::extract::Path` blamed the caller with `bad_request` on a route that does not fit
  it. It now answers the generic `500`.
- A rejected JSON body said `code: bad_request` at every status. A `413`, `415`, or `422`
  now says `payload_too_large`, `unsupported_media_type`, or `unprocessable_entity`.
- A timeout too long for the clock, such as `18446744073709551615`, panicked the accept
  loop at the first connection. It now means no limit.

## [0.6.0] - 2026-11-07

This covers `axa` 0.6.0, `axa-keycloak` 0.3.0, `axa-pagination` 0.1.1, `axa-paseto` 0.5.0,
`axa-ratelimit` 0.1.0, `axa-tera` 0.2.1, and `axa-versioning` 0.2.0. It breaks 0.5: every
error's body changes, and `config::Server` has a new field. See
[Upgrading to Axa 0.3](help/upgrading-to-0.3/index.md), whose section on 0.6 lists what a
service changes.

### Added

- **`axa-ratelimit`, behind the `ratelimit` feature:** a limit per client in a fixed
  window, and a lockout that counts only `401`s, with the `429`, `Retry-After`, and
  `RateLimit-*` headers. It keys on the address `axa` resolved, so a forged
  `X-Forwarded-For` buys no fresh limit. Four projects had written their own.
- `KEEP_ALIVE_TIMEOUT_SECONDS`, 75 by default, sets how long an idle connection is kept.
  **Breaking:** `config::Server` gains `keep_alive_timeout_seconds`, so code building
  one by hand must set it.
- `axa::extract`, with `Json`, `Path`, and `Query` that reject with a problem saying what
  was wrong and quoting nothing the caller sent. The prelude keeps Axum's, whose
  rejections the standard stack makes problems with no `detail`, so a service opts in by
  importing these.
- `Task::development_only`, which refuses a task outside development and test, for a
  task that loads fixtures. `task seed` could put made-up records into production.
- In `axa-pagination` 0.1.1: `Page::bounds` and `Page::respond`. With the `pagination`
  feature, an `OffsetTooLarge` converts to `Error::BadRequest`, so `?` works on
  `resolve`.

### Changed

- `Cli::parse` and `Cli::try_parse` now refuse `db down`, `db reset`, and `db truncate`
  as `cli::parse` does, so a service cannot miss the guard.

- **Breaking: errors are RFC 9457 problems.** Every error `axa` answers is
  `application/problem+json`, with `type`, `title`, `status`, and where there is more to
  say `detail`. Successes stay bare JSON. The body used to be `{error, description,
  errors}`: `error` is now the `code` extension member, `description` is `detail`, and
  `errors` is an extension member as before. See
  [Upgrading to Axa 0.3](help/upgrading-to-0.3/index.md), whose section on 0.6 lists what
  a service changes.
- **Breaking: `ErrorDetail`'s fields are `code` and `detail`**, in place of `error` and
  `description`. `ErrorDetail::new` and `with_reason` take what they took.
- **Breaking: some `code`s differ from the old `error`.** `Error::BadRequest` and a
  rejected JSON body say `bad_request`, not `Bad Request`, a model's validation failure
  says `validation`, where it said nothing, and a `500` has no `detail`.
- **Breaking: `axa-paseto` and `axa-keycloak`'s `Rejection` is a struct**, not a
  `(StatusCode, String)` alias, and answers as a problem rather than plain text.
  `rejection.0` and `rejection.1` still work. `axa-keycloak` writes the body itself, so
  that it still depends on no `axa` crate.
- **Breaking: `axa-versioning`'s `406` is a problem**, with `code` in place of `error`,
  and `requested` and `supported` as extension members.
- **Breaking: the standard stack makes a bare refusal a problem.** An error with no
  `content-type`, or with `text/plain`, becomes a problem for its status with no
  `detail`, and keeps its headers. That covers Axum's unmatched path, wrong method, and
  extractor rejections, whose text can quote the request. A handler's own plain-text
  error is dropped the same way, so it should return an `Error`.
- `axa-tera` answers a failed render as `text/html`, so that a browser still gets text
  and the stack leaves it alone.
- A request past its time limit is a `408` problem, where it had an empty body.
- A failing `/_readiness` is a `503` problem, which still carries `ok` and `failed`.
- `axa` always depends on `axa-problem`, and `axa::problem` always exists. The `problem`
  feature adds nothing, and stays so that a service naming it still builds. `axa-paseto`
  and `axa-versioning` now depend on `axa-problem` too. No external dependency is added.

### Fixed

- The Loco guide told services to call `into_app` and then add their own layers, which
  puts them outside the standard stack, so an auth guard's refusal had no request id,
  security headers, or CORS headers. It now says to add them first and call
  `middleware::apply` last, and the README, the skill, and the upgrade guide say so too.
- The README and spec said no service uses `axa-problem`, and several do.
- The README now marks every subcrate no service uses, as the spec requires. Five were unmarked.
- A panic's `500` gets the security and CORS headers. The panic was caught outside them.
- An idle connection no longer closes at the header limit. `hyper` runs one timer
  across both, so a load balancer that keeps connections for longer could reuse one as
  it closed, and answer `502`. A `Tracker` in `server` now runs the two limits.
- A violated unique or foreign key constraint now answers `409`, not `500`, and logs
  as a client's mistake rather than an error.
- A rejected JSON body now says what was wrong, in `detail`. It used to answer with only
  a status and a reason.

## [0.5.0] - 2026-11-06

This covers `axa` 0.5.0, `axa-diesel` 0.2.0, `axa-keycloak` 0.2.0, `axa-opentelemetry`
0.1.1, `axa-paseto` 0.4.0, `axa-redis` 0.1.1, `axa-seaorm` 0.2.1, `axa-sqlx` 0.1.2, and `axa-versioning` 0.1.1. It breaks 0.4 for
code that builds `config::Http`, `config::Server`, or `axa_diesel::PoolConfig` without
`..`, because each has a new field. See
[Upgrading to Axa 0.3](help/upgrading-to-0.3/index.md), whose section on 0.5 also shows
how to add `axa-tracing` and `axa-opentelemetry`.

### Added

- **`axa::client`: the real client address.** `X-Forwarded-For` is believed only from
  proxies listed in `TRUSTED_PROXIES`, read from the right, so an entry the caller wrote
  is not. A handler takes `ClientAddr`, and a layer reads a plain `IpAddr` request
  extension. The address stays out of the request span, because it is personal data.
- **Every refusal writes an audit line.** `axa-paseto` and `axa-keycloak` log
  `auth_refused` at `warn`, with status, action, client address, and for a policy
  refusal the subject's id and reason. It never holds the token or email. It replaces
  `paseto_forbidden` and `keycloak_forbidden`.
- `MAX_CONNECTIONS`, the setting for `server::MAX_CONNECTIONS`, which is its default.
- In `axa-keycloak` and `axa-paseto`: `Guard::authorize`, `Guard::honouring`, and the
  `Allowed` extractor, which gives a handler the decision. `AuthUser` no longer verifies
  a token the middleware has already verified.
- `KeycloakVerifier::ready`, for `/_readiness`.
- `axa_versioning::ApiVersions`, so that a service's 2.0 needs no `axa` release.
- `axa_diesel::PoolConfig::wait_timeout`. A pool that was all in use made a caller wait
  for ever.

### Fixed

- `axa-opentelemetry` counts a panic and a cancelled request, with `error.type`. They
  used to leave no metric, as they never reached the recording line.
- `axa-redis` logs neither keys nor error text that can quote a stored value.
- The `Debug` text of `PoolConfig`, in `axa-sqlx` and `axa-seaorm`, no longer prints the
  connection string, which can carry a password.
- The examples compile under the `sqlx` feature, and CI now builds it without `sea-orm`.

### Changed

- **`axa-keycloak` and `axa-paseto` refuse a decision with an obligation the service has
  not declared.** They used to allow the request and drop the condition, so a rule asking
  for `"audit"` got none. Declare what a service carries out with `Guard::honouring`.

## [0.4.1] - 2026-11-06

This covers `axa` 0.4.1. Its API has no breaking change, and two behaviours are
stricter: `cli::parse` refuses commands that destroy data, and a server that had HTTP/2
turned on by another dependency now speaks HTTP/1 only.

### Added

- `DbCommand::destroys_data` and `cli::DESTROY_DATA_VAR`.
- Two AI agent skills: `skill/axa-skill` for building a service with Axa, and
  `skill/axa-maintainer-skill` for working on Axa itself.

### Fixed

- **The header limit now covers a client that sends nothing.** `HEADER_READ_TIMEOUT_SECONDS`
  applied only once a client had sent its first bytes, because protocol detection ran
  first with no limit, so a silent connection stayed open for ever. The server now
  speaks HTTP/1 directly. It was only ever built for HTTP/1, so no service loses
  HTTP/2, unless another dependency turned it on, and then a proxy can offer it.
- **A server holds at most `server::MAX_CONNECTIONS`, 10,000, connections.** More wait
  to be accepted. It becomes a setting in the next minor release.
- **`hostaddr` no longer gets past the plaintext check.** `postgres://localhost/app?hostaddr=10.0.0.5`
  counted as loopback, and the driver connected to `10.0.0.5`.
- The `Debug` text of `Database`, `Config`, and `AppContext` no longer prints the
  database password.
- The warning that no worker serves the queue no longer holds a stray backslash.

### Changed

- `cli::parse` now refuses `db down`, `db reset`, and `db truncate` unless the process
  runs in development or test and `AXA_DESTROY_DATA` is `true`. It exits before the
  service runs anything, and `--environment` cannot lift the refusal. A hand-written
  `run` could leave the guard out, and one did. `Cli::parse` does not refuse them.

## [0.4.0] - 2026-11-06

This covers `axa` 0.4.0, `axa-paseto` 0.3.0, `axa-seaorm` 0.2.0, `axa-sqlx` 0.1.1,
`axa-environment` 0.1.1, and the first releases of `axa-keycloak`, `axa-tracing`, and
`axa-opentelemetry`, each 0.1.0. It breaks 0.3.0 where noted: `Defaults` has new fields, and the default database
timeouts are longer. See [Upgrading to Axa 0.3](help/upgrading-to-0.3/index.md), whose
last section covers 0.4.

### Added

- **With the `sqlx` feature, `AppContext::db` is a `PgPool`**, and `/_readiness` asks
  it as `database`. This breaks a service on that feature, which passed `()` to
  `AppContext::new`. `db::connect` opens the pool from `config::Database`, and
  `PoolConfig` converts from it. With `sea-orm` too, `db` stays the SeaORM connection.
- `axa_sqlx::Db`, so that one function takes the pool or an open transaction. It has
  one service so far, the electronic patient record, where it was written, and
  `impl Acquire` futures are not `Send`.
- `Environment::may_destroy_data`, which a service calls before `db reset` or
  `db down`. `Cli` only parses those commands, so a hand-written `run` could leave
  the guard out, and one did.

- `Defaults::connect_timeout`, `Defaults::idle_timeout`, and `Defaults::auto_migrate`,
  so a service states these in code. `auto_migrate: false` suits a service sharing a
  database it does not own. Code building a `Defaults` without
  `..Defaults::default()` must set them.
- `config::DEFAULT_CONNECT_TIMEOUT` and `config::DEFAULT_IDLE_TIMEOUT`.
- `axa-keycloak`, for Keycloak bearer authentication and ABAC enforcement, behind
  the `keycloak` feature. It stands alone so that it can be run and audited by itself,
  with copies of the code it needs from `authentication-verifier` and `axa-paseto`.
  A guard can accept PASETO tokens as well, through a verifier the service supplies.
- `axa-tracing`, behind the `tracing` feature: `Redacted` log fields, `SlowSpans`,
  a request id readable anywhere and kept across `spawn` and peer calls, and
  diagnostics for a future that blocks the runtime, a stalled runtime, and panics.
- `axa-opentelemetry`, behind the `opentelemetry` feature: OTLP export of traces and
  request metrics. Export is off until `OTLP_ENDPOINT` is set, and plain `http` to a
  remote collector is refused unless `OTLP_ALLOW_INSECURE` is set.
- `HEADER_READ_TIMEOUT_SECONDS`, 30 by default, drops a client that does not finish its
  headers. `server` now runs its own connection loop, because `axum::serve` cannot set
  this, and `hyper` and `hyper-util` become direct dependencies. They were already in
  the tree. `config::Server` gains `header_read_timeout_seconds`.
- `Queue::connect_existing` and `queue::SETUP_STATEMENTS`, for a database role that may
  not change the schema.
- `logger::init_with`, which installs more layers beside the stdout logs and can
  widen the default filter. Layers keep running when `LOG_ENABLE=false`.

### Fixed

- `--help` and `--version` no longer describe `axa`. They printed `axa 0.3.0` and this
  crate's description from every service, because Cargo fills those in for the crate
  that writes them. `cli::parse` takes the service's own, and `Cli::parse()` now
  answers with neither.
- A service running `start --all` no longer takes up to twice
  `SHUTDOWN_TIMEOUT_SECONDS` to stop. Requests and jobs now share one limit, from one
  moment. Job loops also hear at once, so they no longer claim new jobs while the
  server waits for its requests.
- `check` now prints `HTTP_CSP` and `HSTS_MAX_AGE_SECONDS`.
- A panic now answers with the same JSON as any other internal failure, and logs an
  error carrying the request id. It used to answer `Service panicked` as plain text.
- A package name with a hyphen, such as `case-folder`, no longer hides the service's
  logs. The default filter named `case-folder`, and the logs' target is `case_folder`.
- Logs carry colour only on a terminal, so a log file or pipeline gets no escape codes.
- `DB_MAX_CONNECTIONS=1` no longer leaves production with a smallest pool size of 2. An
  unset smallest size now follows the largest. A pool that cannot exist, with a largest
  size of 0 or a smallest above the largest, is now refused like any other invalid
  setting.
- The `sqlx` feature now gives `Error::Sqlx`, so a handler can use `?` on a query. Only
  the `queue` feature did.
- `axa-keycloak` now uses the strict validation policy of `axum-keycloak-auth`, and
  needs 0.8.4 of it. The legacy default passed a token with no audience, an ID or
  refresh token, and one dated in the future. Every token must now name a configured
  audience, so a Keycloak client may need an audience mapper.
- Production refuses a `DATABASE_URL` that could go in the clear, unless it stays on this
  machine or `DB_ALLOW_INSECURE` is set.
- `axa_paseto::parse_bool` returns `Option<bool>`, because a typo read as off, and off can
  be what turns enforcement off.
- `axa-paseto` no longer tells a refused caller why, and logs the reason instead.
- A server fault no longer logs the error's `Debug` text, which for a database error
  quotes the row's values.
- The SeaORM guide's manifests named `axa` 0.1 rather than 0.4.
- A layer inside `middleware::apply` now reads the request id from the request's
  header, cleaned, as the response carries it. A request with no id had one in the
  extensions and none in the header, so a second reader minted a different id.

### Changed

- **`DB_CONNECT_TIMEOUT` is now 5 seconds and `DB_IDLE_TIMEOUT` 10 minutes**, up from
  500 ms each, matching `axa-sqlx`. The old defaults failed requests after half a
  second of waiting for a connection, and closed idle connections twice a second.
  `axa_seaorm::PoolConfig::new` changes to match.
- `tower-http` is now 0.7, `cruet` 1, and `validator` 0.21.
- CI now proves that `axa-diesel` links no C database library (DSL-1), and the spec
  lists the clippy run on stable.

## [0.3.0] - 2026-11-06

This covers `axa` 0.3.0, `axa-tera` 0.2.0, and `axa-session` 0.1.0. It breaks 0.2.0:
see [Upgrading to Axa 0.3](help/upgrading-to-0.3/index.md).

### Added

- `axa-session`, for web sessions over `axum_session`, behind the `session` feature.
  Production needs two keys, and gets signed `Secure` cookies and encrypted storage.
  Nothing is stored for an anonymous visitor. `sign_in` stores a session and renews
  its identifier, and `csrf_token` and `csrf_verify` protect forms.
- `SHUTDOWN_TIMEOUT_SECONDS`, 25 by default, so a hung request or job cannot hold a
  process until it is killed. `config::Server` gains a field, so code building one
  by hand must set it.
- docs.rs now builds with all features, so `queue`, `testing`, and the subcrates
  appear in the published documentation.

### Changed

- **`axa_tera::Templates::html` returns a `Page`**, which sends its own
  `content-security-policy`. `axa`'s production default blocks a page's stylesheets
  and images.
- Only a server fault logs as an error. A client's mistake, such as a `404`, used to
  log at error level with its full text, which can quote personal data.

## [0.2.0] - 2026-11-05

This covers `axa` and `axa-paseto` 0.2.0. It breaks 0.1.0: `Http` and `QueueOptions`
have new fields, and `axa-paseto` now enforces by default.

### Fixed

- A Redis outage no longer holds requests up. `get_or_load` used to wait out the
  client's reconnection retries, for seconds on each request. Every `axa-redis`
  call now has a time limit, `CacheConfig::timeout`, 500 ms by default.
- A job that panics now fails, and its worker loop carries on. It used to end the
  loop for good, leaving the job `running`.
- A long job is no longer taken for lost while it runs: it reports in every
  `heartbeat_interval`, and `stale_minutes` now measures silence, not running
  time. A run that was given up on can no longer overwrite the job's later state.

### Changed

- **`axa-paseto` enforces by default.** `GuardConfig::new` used to leave enforcement
  off, so a service that forgot it served every request. `require_auth(false)`
  turns it off and logs a warning.
- Logs carry a request's route template in `path`, such as `/unsubscribe/{token}`,
  and `unmatched` for a request that matched no route. They used to carry the real
  path, which can hold a token or a person's identifier.
- **Production now sends `content-security-policy: default-src 'none'; frame-ancestors 'none'`.**
  A service that serves pages must set `HTTP_CSP`, or an empty `HTTP_CSP` to send none.
- `Http` gains the `hsts_max_age` and `csp` fields, so code building one by hand must set them.

### Added

- `axa_redis::Cache::memory`, the same cache held in one process, for tests and for
  development with no Redis.
- CI audits dependencies with `cargo audit` and `cargo deny`, workflows with
  `zizmor`, and the whole history with `gitleaks`. Actions are pinned to a commit
  and service images to a digest.
- `queue::enqueue_on`, which queues a job on the caller's transaction.
- `BackgroundWorker::max_attempts`, a worker's own limit on tries.
- `HSTS_MAX_AGE_SECONDS` and `HTTP_CSP`.
- In `axa-openapi`: `drift` and `dangling_refs` check a document against what
  `AppRoutes::mounted` lists, and the Swagger UI page sets its own
  `content-security-policy`, so the production default does not blank it.
- `server::run`, which runs a server, a job queue, or both, and stops them together.
- `--server-and-worker` is accepted for `--all`.
- `axa-paseto`, for PASETO bearer authentication and ABAC enforcement, behind the
  `paseto` feature. Signature checks stay in `authentication-verifier`.
- `axa-redis`, a Redis cache with mandatory expiry, behind the `redis` feature.
- `axa-openapi`, for OpenAPI documents and a Swagger UI pinned to one exact
  version with integrity hashes, behind the `openapi` feature.
- `axa-seaorm`, behind the `sea-orm` feature, which also holds the code formerly
  in `axa::model` and `axa::schema`. Those paths still work. It adds Loco's
  `query::condition()` and `Validatable`, so moving from Loco needs less rewriting.
- `axa-diesel`, for Diesel pooling, migrations, and test resets over
  `diesel-async`, with no `libpq`, behind the `diesel` feature.
- `axa-tera`, for Tera templates with escaping on and generic errors, behind the
  `tera` feature.
- A guide to moving SeaORM code from Loco.
- `axa-environment`, with no dependencies, holding `Environment` and the
  `APP_ENV` then `LOCO_ENV` lookup, so a migration crate can use it without
  depending on `axa`. `axa::Environment` and `axa::environment` still work.
- `AppRoutes::mounted`, `Routes::mounted`, and `Handler::methods`, listing every
  route as `(method, full path)` for a route census.
- `health::Checks` and `AppContext::health_checks`, for named checks behind
  `/_readiness`, which now names what failed and reuses one answer for 5 seconds.
  A service on sqlx adds its pool this way. The route answers `{"ok":true}` as
  before when all is well.
- A `check` command, with `cli::check`, `Config::settings`, and `config::redact`.
  It reads the settings Axa knows about and connects to nothing, so it says
  nothing about a service's own settings or whether the database answers.
- `Config::apply_cli`, for the `start --binding` and `--port` overrides.
- `Routes::timeout` and `Routes::add_with_timeout`, for a time limit stated where
  a route is declared. It can be longer than the stack's. This sits beside
  `Http::timeout_overrides` and beats it.

### Changed

- **A release build with no `APP_ENV` or `LOCO_ENV` is now production, not
  development.** So it refuses to boot without `DATABASE_URL`, and binds `0.0.0.0`.
  A debug build is still development. A blank value now counts as unset, so
  `APP_ENV=` in a release build is production too, and a blank `APP_ENV` no longer
  hides `LOCO_ENV`.
- **A setting that is set but invalid now stops a production-like boot**, naming
  the variable and its value. This covers numbers, flags, `LOG_LEVEL`,
  `LOG_FORMAT`, `WORKER_MODE`, and `LOG_FILTER`. Elsewhere the default applies and
  `logger::init` writes a warning to stderr. A deployment that boots today with
  such a value will stop booting.
- Flags have an explicit false list: `0`, `false`, `no`, `off`. An unknown value
  now keeps the default, where it used to mean false.
- A blank setting counts as unset, and a blank `DATABASE_URL` in production is now
  refused rather than being passed on as an empty address.
- **The default local database user is now `postgres:postgres`, not `loco:loco`.**
  A service relying on that default URL must now set `DATABASE_URL`.
- `Command` has a new `Check` variant, so a service's `match` needs a new arm.
  `AppContext`, `Handler`, `Routes`, and `config::Logger` have new public fields, so
  building one with a struct literal needs them too.
- `Environment::parse("")` now follows the build, as an unset name does.

- Log lines carry the request id, method, and path, and each finished request is
  logged at `info`.
- The job queue records attempts. A job gets one by default, with
  `max_attempts` and `retry_backoff` to retry it. A job lost with its worker now
  fails once out of attempts, rather than being queued again forever.
- `axa_queue` keeps finished rows for `retention_days`, then deletes them.
- Added `middleware::body_limit` and `Http::timeout_overrides`, for limits on one
  route, and `queue::warn_if_unserved`.

## [0.1.0] - 2026-11-05

### Added

- Routes, middleware, health checks, errors, configuration, logging, graceful
  shutdown, the shared command line, tasks, background jobs, and a Postgres job
  queue, plus test helpers and transitional SeaORM support.
- Subcrates, each behind a feature of the same purpose: `axa-sqlx` for pooling,
  migrations, and test resets; `axa-pagination`; `axa-problem` for RFC 9457
  errors; `axa-prometheus`; and `axa-versioning`.
