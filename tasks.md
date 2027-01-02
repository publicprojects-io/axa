# Tasks

The work in [`plan.md`](plan.md), in its three stages. Each task follows the spec's rule: one
change carries the spec edit, the code edit, and the test. **Effort** is S, M, or L. **New
dependency** names a crate to raise first (P-6). **Sources** are the studies in
[`spec/compare/`](spec/compare/index.md) that point to it.

## Architecture, integration, usability, and scalability roadmap, 30–31 December 2026

Full-workspace assessment of all 42 crates after 0.33.0 against P-1 to P-10, recorded in
[`spec/architecture-review/index.md`](spec/architecture-review/index.md). Three waves of
semver-compatible improvements shipped on `main` (`201b49b`, `b8b0c94`, `4a9a7b5`,
`ef4150f`): non-blocking pre-decoded OIDC JWKS cache `OIDC-4` + `Cache-Control` proactive
refresh `OIDC-5`; atomic advisory-locked `AuditLog::setup` + constant-memory keyset
streaming + `O(delta)` `verify_since` + `Outbox` witness integration `ADL-3`–`ADL-5`;
statement-mode pooler detection `verify_transaction_locals` across all four Postgres
adapters `SQX-17`/`SOR-9`/`DSL-11`/`TOA-9`; fail-closed zero-key PASETO key-set loading
`PST-21`; `authentication_verifier` and `jsonwebtoken` re-exports; cross-crate
PASETO/OIDC/Keycloak parity `KCK-25`; unified `service check` extension reporting
`CLI-21` across all seven auth and I/O subcrates; live HTTP connection and DB pool
Prometheus collectors `SRV-26`/`PRM-4`; Postgres four-adapter parity `DB-12`;
feature-hygiene and redaction contract checks; tracked stable-Rust `fuzz/seeds/` replay;
explicit-pool `<D = Db>` closing `T-115`; first-class `axa::Error` subcrate conversions
`ERR-24`; upgraded `examples/multi-tenant`; and spec-ID uniqueness, `proptest`, fuzz
targets, and benchmarks.

**Open work index across this file:**
- **Immediate / release & quality:** `T-241` (done; template pin and fresh-project check left),
  `T-242` (mutation sweep on Wave 2/3 code + 5-service coverage refresh; extends `T-159`/`T-163`),
  `T-243` (Dependabot PR #92 `library/mysql` 26.10), `T-244` (`begin_with_role` +
  `assert_hidden` in `examples/multi-tenant`), `T-245` (`0.34.0` docs & upgrade guide).
- **Architecture & refactoring:** `T-218` (part 2: retire `ring` in `axa-keycloak-auth`),
  `T-219` (zero-SQL `axa-job-queue-core`), `T-227` / `T-155` (`Queue::limit` `ARI-15` decision).
- **Observability, security, & usability:** `T-236` (queue Prometheus collector),
  `T-237` (outbox lag collector), `T-238` (idempotency counters & `spawn_sweep`),
  `T-239` (SSRF refusal counters), `T-240` (opt-in startup summary log).
- **Gated on P-2 / external consumers or upstream:** `T-220` (fair multi-tenant claiming),
  `T-221` / `T-153` (bounded queue admission), `T-228` (Keycloak `organization` claim),
  `T-232` (audit partition handoff), `T-135` (offline Swagger UI assets), `T-138`–`T-140`
  (assurance templates, publicprojects.io entry, external guide review), `T-158` (`SEC-10`
  upstream `authentication-verifier`), `T-169` (native `linux/amd64` container check),
  `T-170` (upstream dep alignments), `T-99` (annual PQC/crypto review).

Remaining and completed post-0.33.0 tasks are tracked below, classified by P-2 status
and new dependencies (none required unless noted).

| Id | Status | Priority | Effort | Work and acceptance criteria |
|---|---|---|---|---|
| T-218 | Partial, parity done | Medium | M | **Auth parity and `ring` retirement in `axa-keycloak-auth` (`SRV-24`, `KCK-9`, `KCK-25`).** Done on `main`: cross-crate conformance suite (`tests/auth_parity.rs`) verifies identical ABAC, path-normalization, obligation, `Tenant`, `refuse_suspended`, and RFC 9457 refusal behaviour across `axa-paseto-auth` (+ `axa-oidc-auth`) and standalone `axa-keycloak-auth`. Remaining: evaluate migrating `axa-keycloak-auth` from `axum-keycloak-auth` / `jsonwebtoken` 9 (`ring`) onto `jsonwebtoken` 12 (`aws-lc-rs`) in a planned minor release so `keycloak` no longer links `ring`. |
| T-219 | Open, refactoring | Medium | L | **Zero-SQL `axa-job-queue-core` shared across Postgres, MySQL, and SQLite queues (extends `T-195`).** Extract pure non-SQL types and state transitions (`Code`, tenant id checks, exponential backoff + jitter, cron/interval next-run math, heartbeat give-up deadlines, and post-trigger transition invariants) into an internal/published `axa-job-queue-core` crate with zero database traits or hidden SQL (P-1). Every SQL query remains literal and auditable in each engine crate while cutting ~1,500 duplicated lines across the three engines. |
| T-220 | Open, waits for P-2 | Medium | M | **Multi-tenant fair job claiming and outbox relay scheduling (`TN-5`, `OBX-40`).** Prevent a single noisy tenant queueing 100k jobs or outbox events from starving other tenants by adding opt-in round-robin or least-recently-claimed tenant selection (`FOR UPDATE SKIP LOCKED` over distinct ready tenants or lateral index-skip scan), benchmarked at 1M rows on Postgres 18/19 without breaking heap-only heartbeats (`T-160`). |
| T-221 | Partial, gauges done | Medium | S | **Bounded queue admission and open-connections gauge (`T-153`, `SRV-26`).** Done on `main`: atomic `axa::server::connection_stats()` exposing live `open` connections and cumulative `limit_waits` saturation waits. Remaining (needs P-2): optional `max_queued` / `max_queued_per_tenant` admission checks on `Queue::enqueue` / `enqueue_on` returning a typed `QueueFull` error mapped by `axa::Error` to `503` `unavailable` with `Retry-After`. |
| T-222 | Done, 0.34.0 | High | S | **Detect transaction-breaking statement-mode poolers in `row_security` (`TN-3`, `SQX-17`, `SOR-9`, `DSL-11`, `TOA-9`, `DB-9`).** Added `verify_transaction_locals` across all four Postgres adapters and `axa::db`, invoked automatically by `row_security` and `row_security_for_role`, with a live loopback TCP statement-mode pooler proxy test proving refusal when transaction-local GUCs drop between statements. |
| T-223 | Done, 0.34.0 | Medium | S | **Turnkey external audit witness pattern (`ADL-4`, `ADL-5`, `OBX-1`).** Added live Postgres integration test `tests/audit_outbox.rs` pairing `AuditLog::append` and `axa::outbox::write` (`ChainHead` witness event) in one Postgres transaction followed by `AuditLog::verify_since` against both genuine and tampered checkpoints. |
| T-224 | Done, 0.34.0 | Medium | M | **Reference enterprise multi-tenant showcase in `examples/multi-tenant`.** Upgraded `examples/multi-tenant` to wire optional `OidcVerifier` into `paseto::Guard::with_verifier`, drop redundant `authentication-verifier` dependency via `axa::paseto::authentication_verifier`, commit per-tenant `AuditLog` entries inside `in_tenant` write transactions, and verify both OIDC policy parity and per-tenant audit chains in tests. |
| T-225 | Done, 0.34.0 | Low | S | **Subcrate configuration reporting in `service check` (`CLI-21`, extends `CLI-7`, `T-143`).** Added `redacted_settings` to `OidcSettings`, `KeySetSource`, and `MacKeyRing` (using `"[redacted]"`) plus `axa::cli::check_with_extra` and `check_report_with_extra` (passing extra pairs through `config::redact`). |
| T-226 | Done, 0.34.0 | Low | S | **Proactive OIDC JWKS refresh and `Cache-Control` awareness (`OIDC-5`).** Added `Cache-Control: max-age` parsing (`jwks_max_age`, respecting `no-store`/`no-cache` and clamping between cooldown and 24h) and shutdown-aware `OidcVerifier::spawn_refresh` retaining last known good keys across transient upstream failures. |
| T-227 | Open, needs owner decision | Low | S | **Resolve `T-155` (`Queue::limit` checked-arithmetic rule).** Record `ARI-15` in `spec/index.md` and `spec/rust-checked-arithmetic/index.md` declaring `1..=Semaphore::MAX_PERMITS` as the fallback for the code-authored concurrency cap in `Queue::limit` (citing `ARI-15` in all three queue crates), or add fallible `try_limit` in the next minor release. |
| T-228 | Open, waits for P-2 | Low | S | **Structured OIDC / Keycloak `organization` claim extraction (`spec/tenancy`, `OIDC-3`, `KCK-14`).** Support extracting a single verified tenant alias from Keycloak 26+ `organization` JWT claims (map or string-list shapes) via an explicit opt-in claim selector, preserving `PST-13`/`PST-14`'s fail-closed `403 no_tenant` refusal when zero or multiple organizations are present. |
| T-229 | Done, 0.34.0 | Low | S | **Per-feature dependency hygiene guard.** Added `features_that_fetch_nothing_build_no_http_client` in `tests/metadata_sync.rs` asserting `default = []` and, from `cargo tree`, that the non-network features (`paseto`, `audit-log`, `postgres-sqlx`, `queue`, `outbox`) build neither `reqwest` nor `axa-http-client`. |
| T-230 | Done, 0.34.0 | Low | S | **Postgres adapter parity matrix test (`DB-12`).** Added `tests/postgres_parity.rs` verifying compile-time function parity (`verify_transaction_locals`, `row_security`, `row_security_for_role`, `is_stale_plan`, `note_stale_plan`, `ping`) and identical behavioral results for `quote_identifier`, `is_custom_setting`, `PoolConfig::connection_uri`, and `RowSecurity::holds` across all four Postgres adapters. |
| T-231 | Done, 0.34.0 | Low | S | **Extend `redacted_settings` across remaining I/O subcrates (`CLI-21`).** Added `redacted_settings` to `axa-mail::Mailer`, `axa-opentelemetry::Config` (stripping `user:pass@` authority credentials), `axa-redis-cache::CacheConfig`, and `axa-storage-with-apache-arrow-and-aws::Storage` so every external-I/O crate plugs cleanly into `axa::cli::check_with_extra`. |
| T-232 | Open, waits for P-2 | Low | M | **Audit log partition-archive handoff (`ADL-4`, `ADL-5`).** Once a second service retains >50M rows in `axa-audit-log`, design signed `ChainHead` handover across monthly range partitions so archived partitions can be detached to cold storage without breaking `verify_since` continuity. |
| T-233 | Done, 0.34.0 | Low | S | **Database pool and HTTP connection Prometheus collectors (`SRV-26`, `PRM-4`).** Added pull-based `ConnectionMetrics` and `PoolMetrics` (`ConnectionSnapshot`, `PoolSnapshot`) to `axa-prometheus-metrics` plus one-line `axa::server::register_prometheus_metrics` and `axa::db::{pool_snapshot, register_prometheus_metrics}` helpers across sqlx, SeaORM, and Diesel pools without wrapping pool handles (P-1). |
| T-234 | Done, 0.34.0 | Low | S | **Committed fuzz-corpus regression replay in CI (`DB-12`).** Added tracked seed corpora under `fuzz/seeds/` (`if_match`, `file_name`, `mail_address`, `storage_key`, `paseto_guard_path`, `oidc_token`, `audit_canonical`) and deterministic stable-Rust corpus replay in `tests/fuzz_corpus_replay.rs` (also replaying local `fuzz/corpus/` when present). |
| T-235 | Done, 0.34.0 | Low | S | **Workspace-wide secret-redaction contract check.** `every_secret_bearing_crate_exposes_redacted_settings` in `tests/metadata_sync.rs` checks that all seven secret-bearing auth and I/O subcrates keep a `pub fn redacted_settings`; that each hides its secrets is shown by the crate's own unit tests (CLI-21). |
| T-236 | Open, observability | Low | S | **Job-queue Prometheus depth & age collector (`WRK-1`, `PRM-4`).** Add an optional cached/sampled Prometheus collector for `axa-postgres-job-queue` reporting pending, running, retry-waiting, and dead job counts per queue without querying on every scrape under load. |
| T-237 | Open, observability | Low | S | **Transactional outbox Prometheus lag collector (`OBX-1`, `PRM-4`).** Expose `axa_outbox_owed_events` and `axa_outbox_oldest_owed_seconds` via a bounded snapshot helper so operators alert on relay stalls before retries exhaust. |
| T-238 | Open, observability | Low | S | **Idempotency-key Prometheus counters and background sweep helper (`IDM-1`, `PRM-4`).** Expose lightweight atomic hit / replay / conflict / store-unavailable counters from `axa-idempotency-key` plus a shutdown-aware `spawn_sweep` helper mirroring `spawn_key_refresh`. |
| T-239 | Open, security | Low | S | **Outbound SSRF & redirect refusal counters in `axa-http-client` (`CLI-1`, `PRM-4`).** Expose lock-free counters of refused private-IP / metadata / redirect attempts so security teams can alert on SSRF probing without logging target URLs. |
| T-240 | Open, usability | Low | S | **Opt-in structured startup summary log line.** Add `axa::boot::log_startup_summary(&config, &environment)` emitting one machine-readable `tracing::info!` event with environment, listen/internal bindings, selected DB adapter, and enabled probe routes (zero secrets). |
| T-241 | Done, 0.34.0 | High | M | **Release `0.34.0`.** Published 1 January 2027 by trusted publishing from tag `v0.34.0`: `axa` `0.34.0`, `axa-test` `0.25.0`, and new versions of the 20 other crates that changed, with the audit fixes of 31 December 2026 (see the changelog). Left: pin `templates/service-template` to `0.34` with a new lock, and run a registry-only `cargo check --locked` of a fresh project, both once the release passes the two-day publish age, and check the `docs.rs` builds. |
| T-242 | Open, quality | Medium | M | **Mutation sweep and five-service coverage refresh on Wave 2/3 code (`T-159`, `T-163`).** Run targeted `cargo mutants` over the new Wave 2/3 additions (`verify_transaction_locals` across all four Postgres adapters, `OidcVerifier::spawn_refresh` and `parse_cache_control_max_age`, `ConnectionMetrics`/`PoolMetrics` in `axa-prometheus-metrics`, `ConnectionStats` in `src/server.rs`, `cli::check_report_with_extra`, and `redacted_settings` across the seven auth/I/O crates), close any actionable missed mutants with tests, and refresh [`docs/coverage/llvm-cov.json`](docs/coverage/llvm-cov.json) and [`docs/coverage/run.txt`](docs/coverage/run.txt) with all five local services running toward the 99% workspace goal. |
| T-243 | Open, maintenance | Medium | S | **Verify and merge Dependabot PR #92 (`library/mysql` `26.7` -> `26.10`).** Confirm `bin/check-containers` passes with the updated digest pin in `podman-compose.yml` and run the live MySQL adapter (`axa-mysql-{sqlx,seaorm,diesel,toasty}`) and `axa-mysql-job-queue` suites against MySQL `26.10` before merging. |
| T-244 | Open, usability | Low | S | **Show `begin_with_role` / `require_row_security_for_role` and `axa_test::isolation::assert_hidden` in `examples/multi-tenant` (`T-224` follow-up).** Add a documented test/example path in `examples/multi-tenant` covering the privileged-pool + `SET LOCAL ROLE` (`begin_with_role` + `require_row_security_for_role`) topology alongside direct non-superuser login, plus `axa_test::isolation::assert_hidden`. |
| T-245 | Open, docs | Low | S | **Update feature docs and write `help/upgrading-to-0.34/index.md`.** Document statement-mode pooler detection (`verify_transaction_locals`), `OidcVerifier::spawn_refresh`, `cli::check_with_extra` + subcrate `redacted_settings`, `server::connection_stats` / Prometheus `ConnectionMetrics` & `PoolMetrics`, and `axa-web-session` `0.4.3` in `docs/features/index.md`, `docs/configuration/index.md`, and the `0.34` upgrade guide. The upgrade guide shipped with 0.34.0; the feature and configuration pages are left. |

## Audit of 31 December 2026

From `docs/audits/2026-12-31.md`, on branch `audit-2026-12-31`. Findings 01 to 20,
U1 to U4, and SEC-17 to SEC-26 are fixed: SEC-17 in `axa-web-session` 0.4.3,
the rest in 0.34.0. Found afterwards and fixed in 0.34.1: `OidcVerifier` took ID and
logout tokens as access tokens (`OIDC-9`). One claim is still wider than the code: MSS-18 says that
whatever refers to a table does not stop `dangerously_recreate`, but a foreign
key from another schema does.

## ESM & PPM Extraction, 30 December 2026

Server-side plumbing extracted from `enterprise-service-management` (ESM) and
`project-portfolio-management` (PPM) after direct code comparison (owner approved
`jsonwebtoken 12` with `aws_lc_rs`, zero-new-dep HKDF/HMAC-SHA256 audit MAC,
`reqwest 0.13` with parsed HTTPS/loopback validation, and separate `axa-oidc-auth`
crate under P-6).

| Id | Status | Priority | Effort | Work and acceptance criteria |
|---|---|---|---|---|
| T-213 | Done, 0.33.0 | High | M | **OIDC access-token verifier (`axa-oidc-auth`, feature `oidc`).** Discovery, JWKS caching and cooldown-gated unknown-`kid` refetch, asymmetric-only alg allow-list, numeric time-claim checks, role-claim + `ROLE_MAP`/`_FILE` mapping into `authentication_verifier::Claims`, `unverified_jwt_issuer`, and `TokenVerifier` impl (`OIDC-1`–`OIDC-4`). |
| T-214 | Done, 0.33.0 | High | S | **Multi-verifier `Guard` in `axa-paseto-auth`.** Added `TokenVerifier` trait, `Guard::with_verifier`, `verify_claims`, `authorize_async`, `enforce_async`, and async `middleware`/`AuthUser` dispatch with zero fallthrough once a verifier matches (`PST-20`). |
| T-215 | Done, 0.33.0 | High | M | **`_FILE` secret loading and PASETO key rotation polling.** Lifted `secret_from_lookup` / `secret_from_env` into zero-dependency `axa-environment` (`ENV-7`) with `axa::config::Settings::secret` delegating to it; added `axa-paseto-auth/key-fetch` (`axa` feature `paseto-key-fetch`) with `KeySetSource`, `load_verifier`, and shutdown-aware `spawn_key_refresh` (`PST-21`). |
| T-216 | Done, 0.33.0 | High | M | **Tenant RLS role transaction wrapper.** Added `begin_with_role` (`set_local_with_role` in Diesel) and `row_security_for_role` across all four Postgres adapters (`axa-postgres-sqlx`, `axa-postgres-seaorm`, `axa-postgres-diesel`, `axa-postgres-toasty`) plus `axa::db::require_row_security_for_role` (`SQX-16`, `SOR-8`, `DSL-10`, `TOA-8`, `DB-9`). |
| T-217 | Done, 0.33.0 | High | M | **Tamper-evident audit log (`axa-audit-log`, feature `audit-log`).** Hash-chained per-scope Postgres audit log with append-only `BEFORE UPDATE OR DELETE` trigger (P-7), same-transaction `append` with `pg_advisory_xact_lock` (P-9), canonical JSON pre-image (`"a1"`), optional HKDF/HMAC-SHA256 `MacKeyRing` with active/retired key rotation and `_FILE` loading, and constant-memory `verify_scope` + incremental `verify_since` with external `ChainHead` witness checkpoints (`ADL-1`–`ADL-5`). |

## Queue handoff, 29 December 2026

**Completed, 0.33.0 (stale recovery, schedule archiving, claim/result post-trigger checks, mail nested I/O, and T-197).**
- **Stale recovery and schedule archiving (WRK-21, WRK-45, MYQ-1, MYQ-5, SQJ-1).** `Queue::requeue_stale` and `Queue::archive_schedules` on Postgres, MySQL (at `READ COMMITTED`), and SQLite now lock candidate rows, update each inside a savepoint, and read back the stored state and timestamp after triggers finish. An unapplied or partial transition rolls back to its savepoint so the row keeps its stale timestamp for a later pass, and the returned count matches the stored state under both MySQL row-count settings.
- **Claim and result post-trigger checks (WRK-3, WRK-47).** Postgres and SQLite `claim` and `write_ending` now verify the stored row after `AFTER UPDATE` triggers run, and MySQL `CLAIMED` verifies `attempts` and `started_at IS NOT NULL`.
- **Nested I/O causes in `axa-mail` (MAIL-9).** `source_has_invalid_data` walks `std::io::Error::get_ref()` as well as `Error::source()` so wrapped TLS `InvalidData` failures remain permanent.
- **Verification.** All live queue suites passed with Rust 1.101.0: Postgres (87 ignored + 35 unit + 2 doc = 124), MySQL (81 ignored + 34 unit + 2 doc = 117, including both `found_rows` settings and `a_sweep_that_waits_holds_up_no_new_job`), and SQLite (78 integration + 37 unit + 2 doc, plus 2 long ignored = 119). All 21 `axa-mail` tests (6 unit + 15 integration) passed. Mutation testing (`cargo mutants`) caught all 47 viable mutants out of 50 (0 missed, 3 unviable) across the changed lines in `axa-mail` and `axa-sqlite-job-queue` (21/22), `axa-postgres-job-queue` (15/16), and `axa-mysql-job-queue` (11/12). T-197 is closed: RustSec now recognizes `curve25519-dalek` 4.1.4 as patched and the `RUSTSEC-2026-0620` exception has been removed from `.cargo/audit.toml` and `deny.toml`. The full workspace coverage goal in T-159 and mutation sweep in T-163 remain open.

**Previous queue handoff (heartbeat verification, WRK-12).** The three queues check the heartbeat time on the
same running attempt (WRK-12, MYQ-1, SQJ-1). A skipped heartbeat gets another
try. Losing the claim stops the handler immediately. Postgres and SQLite use
`RETURNING` for the requested time. MySQL samples its UTC clock first. All three
read back `updated_at` after triggers run, within the existing heartbeat timeout.
No migration or new dependency is needed for this change.

## Second audit of 25 December, reviewed 28 December 2026

The [second pass](https://github.com/publicprojects-io/axa/blob/70a032d/docs/audits/2026-12-25-2.md)
was on a separate branch. Its public findings use A50–A73. The release already
covered A62 and A73. The remaining follow-up is tracked below.

| Id | Status | Priority | Effort | Work and acceptance criteria |
|---|---|---|---|---|
| T-199 | Done, 0.33.0 | High | M | **A50, schedules.** A surviving ticker restores its schedule after the replacement becomes stale on all three engines. A fresh definition still wins. |
| T-200 | Done, 0.33.0 | Medium | M | **A51, outbox upgrades.** Setup installs versioned time guards and reserves the old signatures. Tested migration, repeat setup, and a successful claim after a 0.5.5 restart failed (OBX-22). Replayed the original 0.5.5 and 0.6.0 setup SQL on Postgres. Both failed with `42P13` after migration. A 0.5.5 restart waiting on the migration lock also failed safely, and a new lease succeeded. On 29 December the v3 hold guard also survived setup from `2affefa`. Replayed the SQL from all three revisions after two runs of the migration. Postgres refused each with `42P13` and kept the v3 trigger binding. |
| T-201 | Done, 0.33.0 | Medium | M | **A52, concurrent indexes.** All four Postgres adapters release snapshots between lock attempts. The same concurrent index that deadlocked before the change now finishes while a second replica waits (DB-11). |
| T-202 | Done, 0.33.0 | Medium | S | **A53, migration locks.** Close sqlx migration connections on both engines, including after a failed migration or revert. A second pool can proceed. All 17 Postgres and 10 MySQL live adapter tests passed. |
| T-203 | Done, 0.33.0 | Medium | M | **A54, readiness.** Diesel and SeaORM check pending migrations without DDL. Tested with read-only sessions before and after migrations on Postgres, MySQL and SQLite (DB-6). |
| T-204 | Done, 0.33.0 | Medium | M | **A55–58, A61 and A63.** Cover nested validation, request fields at error level, unselected files, raw UTF-8 pagination, response encoding failures and non-UTF-8 health configuration. |
| T-205 | Done, 0.33.0 | Low | S | **A59, process-local jobs.** Background deadlines start after the delay. The test covers zero, a timely completion, cancellation and a panic logged by id without its payload (JOB-6). |
| T-206 | Done, 0.33.0 | Low | M | **A60, wrong port.** Both listeners give 404s the standard outer layers. Real socket tests cover request ids, default security headers, logs and bypassing a service fallback (MID-1). |
| T-207 | Done, 0.33.0 | Low | S | **A64, slow spans.** Layers apply independent thresholds to a span's clock. Busy time runs from the first entry through the last exit (TRC-2). |
| T-208 | Done, 0.33.0 | Low | S | **A65, SMTP.** A test SMTP server answers NOOP with 421. Readiness reports a transient failure without quoting the diagnostic (MAIL-7). |
| T-209 | Done, 0.33.0 | Low | M | **A66 and A68, rate limits.** Concurrent 401s preserve the first refusal for the 429. Fixed IPv4 and IPv6 vectors preserve little-endian counts across byte orders. Older big-endian fleets must switch at a window boundary. Six live Postgres and Redis tests passed (RAT-8, RAT-18). |
| T-210 | Done, 0.33.0 | Low | S | **A67, memory cache.** Charge 256 bytes per entry for overhead and match Redis on deleting expired keys (RDS-6). |
| T-211 | Done, 0.33.0 | Low | S | **A69, in-memory SQLite.** Named memory URIs default to shared caching in Diesel. Tested both the default and an explicit private cache across two connections (SLD-8). |
| T-212 | Documented, 0.33.0 | Low | S | **A70–72, operating guidance.** Use separate sign-out and sign-in requests, schedule cleanup per store, retain webhook ids across retries, and describe MySQL view removal and sqlx transaction opt-out. |

## Release handoff, 27 December 2026

[0.32.0](https://github.com/publicprojects-io/axa/releases/tag/v0.32.0) shipped from
`f19d620` after [CI](https://github.com/publicprojects-io/axa/actions/runs/52095109537)
and the six-crate dry run passed. The [publish workflow](https://github.com/publicprojects-io/axa/actions/runs/52096849538)
uploaded the crates and the CycloneDX inventory. The asset digest matched.
A fresh registry-only project passed `cargo check --locked` with the exact versions
of all six crates listed in [CHANGELOG.md](CHANGELOG.md). The service template now
locks to the published Axa 0.32.0. Dependabot PRs #89, #90 and #91 merged.
GitHub reported no open PRs or Dependabot issues. Dependabot security alerts
were disabled. The repository's Cargo audit and deny checks passed.

| Id | Status | Priority | Effort | Work and acceptance criteria |
|---|---|---|---|---|
| T-197 | Done, 0.33.0 | Low | S | **Advisory metadata.** RustSec now recognizes `curve25519-dalek` 4.1.4 as patched for `RUSTSEC-2026-0620`. Removed the exception from `.cargo/audit.toml` and `deny.toml` and reran `cargo deny --all-features check advisories` and `cargo audit` cleanly. |
| T-198 | Done, 28 December | Low | S | **Published API documentation.** Verified HTTP 200, the Rustdoc title and the released version for [axa](https://docs.rs/axa/0.32.0/axa/), [axa-test](https://docs.rs/axa-test/0.23.0/axa_test/), [axa-mssql](https://docs.rs/axa-mssql/0.3.0/axa_mssql/), [Postgres](https://docs.rs/axa-postgres-job-queue/0.8.2/axa_postgres_job_queue/), [MySQL](https://docs.rs/axa-mysql-job-queue/0.6.5/axa_mysql_job_queue/) and [SQLite](https://docs.rs/axa-sqlite-job-queue/0.4.3/axa_sqlite_job_queue/) queues. |

## Audit of 26 December and review of 13–26 December 2026

The [audit](https://github.com/publicprojects-io/axa/blob/aae2efb99b244cc74ad3fb61a6e0083bf0df00b2/docs/audits/2026-12-26.md)
numbers the findings below. The change review also covers the README timeout
discrepancy in T-189 and the shutdown refund fixed under T-167.

| Id | Status | Priority | Effort | Work and acceptance criteria |
|---|---|---|---|---|
| T-172 | Done, 0.32.0 | P0 | M | **01. Job shutdown.** Cancel unfinished jobs at their deadline even while HTTP drains. Keep zero unlimited. |
| T-173 | Done, 0.32.0 | P0 | S | **02. Template worker flags.** Refuse all three worker spellings before listening when the service has no queue. |
| T-174 | Done, 0.32.0 | P0 | M | **03. Container scans.** Supply and validate the CISA known exploited vulnerabilities (KEV) catalog online and offline. Reject incomplete exceptions and test a listed medium finding. |
| T-175 | Done, 0.32.0 | P0 | M | **04. Local publishing.** Verify the exact tested commit and signed tag before publishing any crate. Test failures without publishing. |
| T-176 | Done, 0.32.0 | P1 | S | **05. Readiness.** A check that passes after shutdown starts must answer 503 with `shutting_down`. |
| T-177 | Done, 0.32.0 | P1 | M | **06. Queue supervision.** Surface a crashed loop while its siblings are pending and stop them across all three engines. |
| T-178 | Done, 0.32.0 | P1 | S | **07. Digest checks.** Fail on timeout, missing digest or empty inventory. Require a complete unchanged comparison for success. |
| T-179 | Done, 0.32.0 | P1 | M | **08. Image identity.** Rescan released digests and build local Axa with the checkout and a single lock shared with the cache. |
| T-180 | Done, 0.32.0 | P1 | M | **09. Template export.** Verify locked CI and release paths from a clean, renamed service, including its lockfile. |
| T-181 | Done, 0.32.0 | P1 | M | **10. Container tests.** Assert HTTP status and bodies, refusal reasons, collected logs, capabilities, DNS, CA data and volume persistence. Verify transfer on a second host or mark skipped. |
| T-182 | Done, 0.32.0 | P1 | S | **11. Shell syntax.** Run `sh -n` on every script separately in both workflows. Plant a fault in the second file. |
| T-183 | Done, 0.32.0 | P1 | M | **12. Pool settings.** Document adapter support and report explicitly configured minimum size, idle timeout or logging that cannot take effect. |
| T-184 | Done, 0.32.0 | P1 | M | **13. Benchmarks.** Fix read table sizes and settings, assert page lengths and HTTP outcomes, and compare like operations. |
| T-185 | Done, 0.32.0 | P1 | S | **14. Health CLI.** Parse a complete bounded HTTP status line. Test truncated codes, extra digits and binary bodies. |
| T-186 | Done, 0.32.0 | P1 | S | **15. Service preflight.** Make check and start agree on unreadable or conflicting service secrets. |
| T-187 | Done, 0.32.0 | P1 | S | **16. Provenance.** Record actual build times, builder and lock identities. Distinguish lock and runtime inventories. |
| T-188 | Done, 0.32.0 | P2 | S | **17. Coverage.** The [summary](docs/coverage/llvm-cov.json) and [run details](docs/coverage/run.txt) cover 40,757 of 41,749 workspace lines (97.62%) with all five services running on 27 December. The root crate reached 99.11%. |
| T-189 | Done, 0.32.0 | P2 | S | **18. README.** Document 408 for safe methods and 504 for possible writes after `6c3a5bb`, blank-setting exceptions and adapter-specific local URLs. |
| T-190 | Done, 0.32.0 | P2 | S | **19. Signing instructions.** Remove the unused signer identity variable from the signing example. |
| T-191 | Done, 0.32.0 | P2 | S | **20. Archive checksum.** Select the installed tool explicitly and reject an empty checksum. Test with only sha256sum. |
| T-192 | Done, 0.32.0 | P2 | S | **21. CI scope.** Document push and PR triggers, mutation exclusions, size limits and the aggregate check. |
| T-193 | Done, 0.31.0 | High | S | **Queue overflow.** `923648b` bounded the shutdown refund introduced by `9f3a890` at i32::MAX. Retain the three database boundary tests (T-167). |
| T-194 | Done, 24 December | High | S | **SQL Server image.** `f30a419` replaced the unresolvable pin from `137a854` in CI and Compose. The SQL Server job passed on `fda28bc`. |
| T-195 | Done, 0.32.0 | Medium | M | **Queue duplication.** Review the repeated check_job, scheduled_job, is_on, record and round logic from `9f3a890`. Share pure decisions where practical and test parity without hiding each engine's SQL. |
| T-196 | Done, 0.32.0 | Medium | M | **Pool timing.** Separate slow initial connections from saturation timing in the three Diesel and SQL Server tests changed in `cad5c0c`. Detect a late timeout well before the ten-second guard. |

## Containerization with Podman, 26 December 2026

| Id | Status | Priority | Effort | Work and acceptance criteria |
|---|---|---|---|---|
| T-168 | Done, 26 December 2026 (0.31.1) | High | M | **Rootless Podman `FROM scratch` containerization.** Added [`spec/containerization-with-podman`](spec/containerization-with-podman/index.md), [`help/containerization-with-podman`](help/containerization-with-podman/index.md), `bin/check-containers` (P1–P10 + `--selftest`), `templates/service-template/Containerfile` (static MUSL + `cargo-auditable` `.dep-v0` -> `FROM scratch` as `65532:65532`), `bin/container-*` lifecycle scripts, `deploy/base`, `deploy/zot`, digest-pinned loopback-only `podman-compose.yml` / `.devcontainer/`, and MSSQL `axa_test` auto-creation in tests. Verified 4-step independence test on `linux/arm64`. |
| T-169 | Open | Low | S | **Native `linux/amd64` container verification.** Run `templates/service-template/bin/container-test-independence` natively on `linux/amd64`. Verify the signed bundle on a second host and record the result separately from the local copy test. Also exercise `templates/service-template/deploy/base/build-debian-base.sh` (`mmdebstrap` + `buildah`) on a Debian x86-64 host when a service needs a non-`scratch` base. |
| T-170 | Part done, 0.32.0 | Low | S | **Upstream dependency constraints.** Updated all compatible lockfile entries without the cooldown, moved to mssql 5 and updated install-action to 2.91.10. Keep jsonwebtoken 9 and reqwest 0.12 aligned with axum-keycloak-auth, and libsqlite3-sys 0.40 aligned with sqlx. Recheck when those upstream crates move. Axum and crypto-common 0.1.7 also pin matchit 0.8.4 and generic-array 0.14.7 respectively. Rechecked on 30 December with axum-keycloak-auth 0.8.4, sqlx-sqlite 0.9.1 and Axum 0.8.9. |
| T-171 | Done, 0.33.0 | Low | S | **Fast offline failure in `examples/multi-tenant`.** Bounded acquisition at 100 ms. The rate-limit test closes the pool before sending requests and checks for 503 on admission and 429 on refusal, independent of local Postgres. |

## Audit of 25 December 2026

| Id | Status | Priority | Effort | Work and acceptance criteria |
|---|---|---|---|---|
| T-167 | Done, 25 December 2026 (0.31.0) | High | M | **Claims, retries and migrations (A42 to A49).** The idempotency and outbox tests cover delayed claims and the relay keeps reporting in through settlement. The queue tests cover conflicting indexes, mixed schedule versions and shutdown at the attempt limit. All four retry policies reach their duration cap. Outbox setup upgrades the time guards and tenant ordering index. See [Upgrading to 0.31](help/upgrading-to-0.31/index.md). |

T-159 remains open. See T-188 for the 27 December measurement with all five services.

## Audit of 22 December 2026

From `docs/audits/2026-12-22.md`, which read the whole workspace at `5d300bc`. Its 16 private
findings, but for one that is upstream, went out in 0.28.0, and its 41 public ones in 0.28.1
and 0.29.0. The changelog names each by its number. The page is deleted, and this is what it
leaves, in priority order.

**Advice.** Nothing here is known to lose work. Do T-158 when the upstream crate moves, and
T-159 before the next large change to a queue.

| Id | Status | Priority | Effort | Work and acceptance criteria |
|---|---|---|---|---|
| T-158 | Open upstream | Low | S | **SEC-10**, a Low finding in `authentication-verifier`, withheld under [`SECURITY.md`](SECURITY.md). Take the release that fixes it. The latest stable release on 30 December is still 0.10.0. |
| T-159 | Part done, 29 December | Medium | M | **Cover the failure branches.** The three queues now exercise temporary database refusal, a dropped listener, closed pools and a race for a unique key. Sessions cover a failed existence check before and after the handler (SES-15). The outbox tests recovery after both recording the delivery and returning the rest of the batch fail (OBX-28). Postgres now rejects the first heartbeat during a slow publish in a test. The next beat renews the lease, and one attempt delivers the event (OBX-5). Sixteen more tests check what remains after a refused audit write, an unrelated uniqueness conflict, a failed batch, a skipped insert or an interrupted outbox erasure (WRK-10, WRK-25, WRK-33, MYQ-1, MYQ-3, SQJ-3, OBX-1 and OBX-30). On 29 December, 18 more Postgres tests cover concurrent inbox consumers, incomplete claims, missed changes to working state, skipped holds and outcomes, claim ownership, duplicate returns and a publish that starts after the eraser takes its snapshot (OBX-4, OBX-7, OBX-22, OBX-27 to OBX-29, OBX-36, OBX-39, OBX-42 and OBX-43). Fifteen new tests across the three queues cover skipped schedule updates, a failed first sync, claims that never reach `running`, a refused heartbeat followed by a successful one, and skipped result and review writes (WRK-3, WRK-12, WRK-38, WRK-47 and WRK-48). The shutdown tests wait for the handler to start. The lost-claim tests now check a job that is already queued again before the worker tries to record a retry. With all features and the ignored tests, the three queues covered 5,987 of 6,148 lines (97.38%) on Rust 1.101.0. Ten more tests across the queues check unchanged jobs, skipped updates, rewritten audit reasons and retries that lose their extra attempt. A Postgres integration test checks the error returned by Axa and a second cancellation on the same transaction (QUE-17, WRK-24, WRK-25, MYQ-3 and SQJ-3). All 347 queue tests passed with the local databases, covering 6,036 of 6,197 lines (97.40%). The 34 Axa queue integration tests passed on Postgres. The [queue handoff](#queue-handoff-29-december-2026) records the latest heartbeat tests and coverage. Twelve further Postgres tests cover unchanged rows reported as updates, release and return failures, an erasure in the middle of a batch, and shutdown during the publishing mark. Relay logs and attempt debug output now omit errors and reasons that could quote an event (OBX-5, OBX-7, OBX-14, OBX-15, OBX-17, OBX-27, OBX-30, OBX-39, OBX-42 and OBX-43). Four more outbox tests cover a slow decision, a failed decision, a failed recovery record and contention on the row used to schedule a retry. The logging test now covers a service refusal and shutdown while waiting for a missing key (OBX-9, OBX-10, OBX-14, OBX-17, OBX-26, OBX-27, OBX-34 and OBX-43). All 167 outbox tests passed with all features and local Postgres. Rust line coverage remained at 1,774 of 1,869 lines (94.92%). Four additional outbox failure-path tests (tampered event whose audit record fails, zero-attempt `failed()` overflow refusal, missing lease heartbeat warning, and late rejection on a lost claim) plus `Refused::InFlight` formatting brought the outbox suite to 171 passing tests (30 unit, 1 logging, 140 Postgres). Two new `axa-web-session` unit tests cover `FreshIds` capacity eviction and `SignInDeadlineService` passthrough, three new `axa-idempotency-key` Postgres tests cover streaming bodies over `max_request_bytes` and unreadable streams (`IDM-16`), lost-claim heartbeat stopping and transient heartbeat retries, and failed release handling (73/73 passing, raising `axa-idempotency-key` line coverage from 96.47% to 99.54%, 875/879 lines), and three new `axa-mail` unit tests cover nested `io::Error` invalid-data detection, error `Display`/`Debug` and query decoding, and panic propagation in `to_the_end` (23/23 passing, 96.76% line coverage, 388/401 lines). New tests in `axa-keycloak-auth` (97/97 passing) and `axa-paseto-auth` (47/47 passing) cover `$email` templates and fail-closed empty-identity template matching, watched policy file invalid UTF-8, removal/recreation, and drop shutdown (`abac.rs` 99.40%, 831/836 lines), non-UTF-8 `Authorization` headers, invalid `REQUIRE_VERIFIED_EMAIL` booleans, empty subjects, `ready()` discovery failure reporting (`keycloak.rs` 98.03%, 598/610 lines), and `AuthUser` reusing `Allowed` claims behind enforcement middleware (`axa-paseto-auth/src/lib.rs` now has only `tracing::warn!` macro lines uncovered). Four new root-crate `axa` unit tests (482/482 passing) cover secret-pair redaction delimiters and valueless DB query parameters (`src/config.rs` 99.79%, 1,874/1,878 lines), fail-closed non-UTF-8 `Origin`/`Host`/`Upgrade` headers in the cross-site guard (`src/middleware.rs` 99.20%, 2,475/2,495 lines), `sqlx`/`SeaORM`/`RetryAfter` error edge branches (`src/error.rs`), and `survive` signal-install error handling (`src/server.rs`). Four new live Postgres and MySQL tests across `axa-mysql-diesel` (28/28 passing, 95.40%), `axa-postgres-diesel` (25/25 passing, 96.60%), `axa-mysql-toasty` (17/17 passing, 96.07%), and `axa-postgres-toasty` (23/23 passing) cover empty `truncate` lists, `dangerously_recreate` dropping views and empty schemas, failing `MigrationSource` error paths, advisory-lock retry waits, and Toasty driver delegation (`max_connections`, `reset_db`). Additional failure-path tests across `axa-prometheus-metrics` (`runtime.rs` 98.28%, 228/232 lines), `axa-request-rate-limit` (exempt probe passthrough in `by_key` and `lock_out_failures`, 53/53 non-ignored tests passing), `axa-storage-with-apache-arrow-and-aws` (`local.rs` 96.05%, 146/152 lines: directory delete refusal, staging-file collision skip, relative `file://` rejection, memory presign refusal, and sync fallback outside Tokio), and `axa-webhooks` (98.86%, 693/701 lines: `VerifyingKey` `Debug`, Ed25519 key length/curve errors, and nested `has_length_limit_source`) closed remaining reachable branches. Four further live DB tests across `axa-mysql-seaorm` (32/32 passing, 97.92%), `axa-postgres-seaorm` (36/36 passing, 97.62%), `axa-postgres-sqlx` (36/36 passing, 97.82%), and `axa-sqlite-seaorm` (33/33 passing, 98.70%) cover closed-pool detached/lock acquisition failures, URL fragment preservation, `Db`/`Conn` `Deref`/`DerefMut`, non-`sqlite:` URL refusal, empty `truncate` lists, and SQLite `AUTOINCREMENT` sequence resets. Additional tests across `axa-mssql` (41/41 passing with live SQL Server: nested block comments, trailing `CHECK` constraint messages, closed-pool `migrate`, missing-version `revert`, and missing-table `truncate`), `axa-redis-cache` (45/45 passing with live Redis: oversized entry rejection and full-table live reset), and `axa-test` (`postgres.rs` 95.36%, 53/53 passing: `TestDatabase` `Debug` output omitting credentials) closed further failure branches. Three additional live Postgres outbox tests (143 Postgres + 30 unit + 1 logging = 174 passing) cover a publish timeout on the first event handing back the rest of the batch uncharged, stale recovery at `max_attempts` recording `Outcome::Abandoned`, and a publishing failure whose `hold_back` also fails recovering once the DB clears; `axa-web-session` (59/59 passing with Postgres) now covers expired-session renewal under `store_every_visitor` and `SignInDeadlineService` passthrough with `Stop` attached. Unit tests across all three job queues (`axa-postgres-job-queue`, `axa-mysql-job-queue`, `axa-sqlite-job-queue`) now cover `Schedule` `Debug` formatting and overlong (>255 byte) cron pattern rejection, and `axa-opentelemetry` covers `Config::from_env` and disabled-telemetry `flush`/`shutdown`/`http_metrics`. T-163 records the SQL mutation checks. With five services, T-188 measured 99.11% for `axa` and 97.62% for the workspace on 27 December; on 30 December, after the T-159 and T-163 additions, a fresh five-service run (2,247 workspace tests + 507 default-feature tests across 92 distinct repository files in [`docs/coverage/llvm-cov.json`](docs/coverage/llvm-cov.json) and [`docs/coverage/run.txt`](docs/coverage/run.txt)) measured 43,081 of 43,951 workspace lines (98.02%) and 14,767 of 14,934 root `axa` lines (98.88%). The [release](https://github.com/publicprojects-io/axa/actions/runs/52095109537) and [handoff](https://github.com/publicprojects-io/axa/actions/runs/52097617106) CI jobs without services measured 98.79% for `axa` and 85.98–85.99% for the workspace. Raised those floors from 95% and 84% to 98% and 85%. Post-0.33.0 tests and `proptest` suites raised `axa-environment` to >97%, `axa-oidc-auth` to >96%, `axa-paseto-auth/src/key_fetch.rs` to >95%, and `axa-audit-log` to >95% line coverage while adding LibFuzzer targets `oidc_token` and `audit_canonical` and Criterion benchmarks for `audit_log`. The 99% workspace goal remains open. Prioritize reachable database failure paths in the queues and outbox. |
| T-160 | Done, 24 December 2026 (0.30.0) | Medium | S | **The Postgres queue had no index for stale recovery.** Measured on Postgres 19 with a million rows. `axa_queue_running`, on `id` for the running rows alone, takes each stale statement from 176 ms to under 1 ms, and heartbeats stay heap-only (3,982 of 4,000). An index on `status, updated_at`, as MySQL and SQLite have, left 1 of 4,000 heap-only, so it was not taken. `axa_queue_ready` stays: only the skip scan of Postgres 18 makes it look redundant, and the crate allows 14. Purging still reads the table, once each `maintenance_interval`: a BRIN index would serve it, but would end heap-only heartbeats before Postgres 16. |
| T-161 | Done, 24 December 2026 (unreleased) | Low | S | **The two heartbeat tests only the Postgres queue had** (WRK-12) are now in the MySQL and SQLite queues, and fail there when giving up is turned off. SQLite's waits out a real minute, so it is `ignored`, and CI runs it with `bin/test-ignored sqlite`. |
| T-162 | Done, 25 December 2026 (0.30.0) | Low | S | **Three major updates:** `maud` 0.28, `jsonschema` 0.67, and `cruet` 2. `cruet` 2 makes other names from some words, such as `person_id` for a reference to `people`. The owner decided to take it, with the difference from Loco 1.4 and from databases already migrated in the [upgrading guide](help/upgrading-to-0.30/index.md#check-the-names-of-your-tables). |
| T-163 | Part done, 29 December | Low | M | **Mutation testing and live services.** The audit left a full mutation sweep since 28 November and checks against Keycloak and SMTP over TLS. **Part done, 24 December 2026 (unreleased):** the lines changed since 0.27.0 were swept in the fifteen crates whose tests need no server: 209 mutants, 21 missed, and tests added for those that mattered. The same for `axa` itself: 161 mutants, 7 missed, 6 of them now tested. Nine crates that need Postgres or MySQL: 97 mutants, 3 missed, all in how a URL parameter's name is decoded, now tested in all four Postgres crates. The Postgres and MySQL job queues and the Redis cache: 125 mutants, 2 missed, both now tested. On 28 December the T-159 tests caught 47 mutations across the three queues and the outbox. One initially survived until the MySQL test checked a rejected cancellation of a job with a key. On 29 December, a temporary loopback test used Keycloak 26.8.3 discovery, signing keys and a service account token to check role mapping and HTTP 200, 403 and 401. Mailpit (image `ccc6333ca446`) captured one message each with mandatory STARTTLS and implicit TLS. The public mailer rejected the private test certificate in both modes. Only the temporary test transport trusted the test CA for successful readiness checks and sends. This exposed a retry bug in MAIL-9. Both modes now classify the certificate error as permanent, with a local handshake regression test in the suite. The tests caught all six mutations to the mail changes and all 28 that compiled out of 32 in the outbox changes. One needed the batch return tests missing from the initial selection. The tests caught all 56 mutations that compiled out of 60 on the changed queue lines (19 on Postgres, 19 on MySQL and 18 on SQLite). The MySQL first-sync test now covers a pool counting only changed rows. If a result test times out waiting for the first write, it now removes the trigger before reporting the failure. A further sweep of the outbox changes caught all 20 mutations that compiled out of 22, including the shutdown, heartbeat, erasure and error logging changes. The Rust mutation tool found no mutations for the outbox SQL timing changes. Five Postgres tests passed with the fix and caught all eight manual mutations of the SQL. They cover both retry clocks, hold age and renewal, both recheck deadlines and both guard checks. The three live queue suites also caught all eight Rust mutations on the operator action changes, including both SQLite checks on a skipped or inconsistent write. On all three engines, the heartbeat deadline test caught all nine mutations that compiled out of 15. Accepting or inverting the comparison let the handler run past the deadline. Rejecting every renewal stopped it 12 seconds early. For the stale recovery, schedule archive, post-trigger claim/result, and nested mail I/O changes, `cargo mutants` caught all 47 mutations that compiled out of 50 (21 of 22 across `axa-mail` and `axa-sqlite-job-queue`, 15 of 16 on `axa-postgres-job-queue`, and 11 of 12 on `axa-mysql-job-queue`; 0 missed). A 12-crate full mutation sweep (487 mutants across `axa-api-tokens`, `axa-webhooks`, `axa-cursor-pagination`, `axa-paseto-auth`, `axa-accepts-version-negotiation`, `axa-problem`, `axa-environment`, `axa-maud-templates`, `axa-minijinja-templates`, `axa-tera-templates`, `axa-openapi-docs`, and `axa-prometheus-metrics`) caught 383/393 viable mutants (91 unviable, 3 timeouts) and identified 6 actionable missed mutants, now caught by regression tests: safe `%20` and leading-plus `%+a` segment decoding in `axa-paseto-auth` (with sibling parity in `axa-keycloak-auth`), public-path passthrough in `refuse_suspended`, duplicate-key OR accumulation in `CursorKey::decode`, and `axa-maud-templates` `Error` `Debug` output (leaving only the 2 unobservable `Drop` zeroizations in `axa-api-tokens` and the 2 equivalent `too_large` status checks in `axa-webhooks`). A second 6-crate full mutation sweep (622 mutants across `axa-http-client`, `axa-keycloak-auth`, `axa-mail`, `axa-tracing`, `axa-storage-with-apache-arrow-and-aws`, and `axa-opentelemetry`) caught 458/468 viable mutants (114 unviable, 40 timeouts) and surfaced 4 actionable missed mutants, now caught by regression tests: `5xx`/empty-detail omission in `axa-keycloak-auth` `problem_response`, public-path passthrough in `axa-keycloak-auth` `refuse_suspended`, lowercase hex decoding in `axa-mail` `decode_query_part`, and `Telemetry::shutdown` flushing queued traces and metrics without a prior `flush()` in `axa-opentelemetry` (leaving only equivalent defense-in-depth checks in `axa-mail`, unreachable non-Unix/deprecated/mock-only branches in `axa-storage-with-apache-arrow-and-aws`). A third 6-crate mutation sweep (509 mutants across `axa-sqlite-sqlx`, `axa-sqlite-seaorm`, `axa-sqlite-diesel`, `axa-web-session`, non-shared `axa-request-rate-limit`, and non-Postgres `axa-test`) caught 370/383 viable mutants (114 unviable, 12 timeouts; 0 missed in all three SQLite adapters) and surfaced 12 actionable missed mutants, now caught by regression tests: CGNAT boundary checks in `axa-request-rate-limit` `Limiter::one_proxy`, half-braced literal templates in `axa-test` `Conformance::template`, and `postgres_table_sql`, `named_cookies`, `is_marked`, `SignInDeadline::apply` (`!signed_cookies` and exact 30,000 ms clock-skew boundary), `SignInDeadlineService::poll_ready`, and memory-backed `KEPT_KEY` marking in `axa-web-session` (leaving only the equivalent `Poll::from(Ok(()))` mutant in `SessionScopeService::poll_ready`). Fourth-pass live-service mutation sweeps covered all four MySQL adapters (312 mutants across `axa-mysql-sqlx`, `axa-mysql-seaorm`, `axa-mysql-diesel`, and `axa-mysql-toasty`: 215 caught, 87 unviable, 5 timeouts, 0 missed in `axa-mysql-sqlx` and `axa-mysql-seaorm`) plus `axa-redis-cache` and `axa-mssql` (231 mutants: 194 caught, 25 unviable, 1 timeout, 0 missed in `axa-redis-cache`), surfacing 14 actionable missed mutants, now caught by regression tests: `SslMode::Preferred` vs `Required` non-SSL handshake fallback in `axa-mysql-diesel`, saturated-pool `ping` failure in `axa-mysql-toasty` (leaving only the equivalent `Setting::max_connections -> None` delegation), double-quoted identifiers, single `-`/`/`/comment edge cases in `axa-mssql` `batches`, and immediate non-547 error return across multiple tables in `axa-mssql` `delete_all` (leaving only the 30 s `sp_getapplock` timeout guard). Live Postgres and Redis sweeps covered all four Postgres adapters plus `axa-idempotency-key` (658 mutants: 522 caught, 115 unviable, 0 timeouts; 0 missed in `axa-postgres-seaorm` and `axa-postgres-diesel`) and `axa-request-rate-limit/src/shared.rs` + `axa-test/src/postgres.rs` (89 mutants: 73 caught, 10 unviable, 0 timeouts; remaining 6 are 64-bit-equivalent `KeyHasher::write_isize` sign-extension checks, `sweep` 1 s clock boundary, `Drop`-backed `TestDatabase::close`, and pre-existing template reuse), surfacing 18 actionable missed mutants across `axa-idempotency-key`, `axa-postgres-sqlx`, and `axa-postgres-toasty`, now caught by regression tests: `MAX_TTL` boundary, exact `max_request_bytes` acceptance, and `idempotency_claim_lost` logging in both `log_settled` and `renew` (with heartbeat stopping) in `axa-idempotency-key`; message-only `is_stale_plan` fallback and shared advisory migration lock waiting in `axa-postgres-sqlx`; and `opened_before` exact boundary, all four `RowSecurity::holds` states, saturated-pool `ping` failure, and SQLSTATE `0A000` vs non-`0A000` `is_stale_plan` checks in `axa-postgres-toasty` (leaving only equivalent `wait` 1.0 s boundary, unreachable 584-year uptime overflow fallback, and `Retiring::max_connections -> None`). Full sweeps of `axa-transactional-outbox/src/seal.rs` (21 mutants: 19 caught, 2 unviable, 0 missed) and `axa-sqlite-job-queue` (317 mutants: 241 caught, 54 unviable, 11 timeouts, 11 missed) surfaced 2 actionable missed mutants, now caught across all three job queues (`axa-sqlite-job-queue`, `axa-postgres-job-queue`, `axa-mysql-job-queue`): exact 255-byte `Schedule::cron` acceptance and `InUtc::checked_add_seconds` (leaving only equivalent `cut` boundary, warning-log-only `lost > 0`, optimization guards in `tick`/`run`, and the 3 `heartbeat` guards already verified by the ignored 60 s heartbeat suite). Root-crate `axa` sweeps covered all 15 core modules under default features (1,073 mutants: 672 caught, 173 unviable, 6 missed), all 10 feature-gated modules plus `error.rs` under `--all-features` (462 mutants: 320 caught, 88 unviable, 0 timeouts, 54 missed), and `server.rs` (103 mutants: 41 caught, 39 unviable, 9 timeouts, 14 missed), closing every actionable unit-level gap with regression tests: `%+a` leading-plus rejection in `decode_query_component` and `process_var` in `config.rs`, `FormRejection::InvalidFormContentType`, `sqlx_unavailable` database codes, `seaorm_sqlx`/`seaorm_unavailable`/`Error::DB` conflicts, and all four `broken_diesel` constraint kinds in `error.rs`, `Store` `Debug` in `store.rs`, and `Tracker::wrote`/`blocked`, `Tracked` `AsyncWrite` delegation, `TrackedBody::size_hint`, and `AbortOnDrop` cancellation in `server.rs`. Every workspace crate has now been mutation-swept, including post-0.33.0 sweeps across `axa-environment` (`secret_from_*`, 10/10 caught, 0 missed), `axa-paseto-auth/src/key_fetch.rs` (35 mutants, all 5 actionable boundary mutants closed with regression tests), `axa-oidc-auth` (79 mutants, all 15 actionable mutants including live `k1 -> k2` JWKS rotation, exact 1 MiB discovery bounds, and partial-config checks closed with regression tests), and live-Postgres `axa-audit-log` (142 mutants, 117+ caught and all 10 actionable key/length/anchor/timestamp boundary mutants closed with regression tests, leaving only unobservable `Drop` zeroization and the algebraically identical nibble `(hi << 4) | lo` vs `^`); only live-only full sweeps of the already diff-swept Postgres/MySQL job queues and outbox SQL remain for future passes. |
| T-164 | Done, 24 December 2026 (0.29.0) | Low | M | **The last nine Low findings**, A23, A25 to A27, A29, and A33 to A36, each with a test that fails without its fix (A29's cursor part is documentation). A33 is Postgres's alone: MySQL passes the same test unchanged, at both isolation levels. |
| T-165 | Done, 24 December 2026 (0.29.0) | Low | S | **The checks around the code.** The PROXY protocol reader has property tests (SRV-17). The spec check now asks that each name be a test, and not any function. `cargo machete` passes. RDS-4 says that concurrent misses each load. |
| T-166 | Done, 0.33.0 | Medium | S | **A request running over a sign-in deletes the new cookie.** SES-17 returns the older handler's response without touching the new session cookies, including delayed reads in opt-in mode. The regression tests passed in memory, on one database-backed router and across two replicas, including Postgres. |

## Review of 18 December 2026

From `docs/audits/codex-2026-12-03.md` (rechecked at `7e61a3e` on 10 December 2026,
re-assessed on 20 December 2026, and deleted) and a reading of every study under `spec/`
for advice that no task, requirement, or refusal answers. The audit's two open items were,
in priority order: **T-151** (High, fixed and verified live against local MySQL 8.4 on
20 December 2026) and **T-115** (Medium, documented in 0.26.1 and completed post-0.33.0 across `TestApp<D = Db>`, `axa-test`, `Task<D = Db>`, `Tasks<D = Db>`, `BackgroundWorker<A, D = Db>`, and `Queue::register_for`).

| Id | Status | Priority | Effort | Work and acceptance criteria |
|---|---|---|---|---|
| T-151 | Done, 18 December 2026 (unreleased) | High | S | **Refuse a MySQL unique index of the wrong shape.** `axa-mysql-job-queue` checked only the name `axa_queue_unique` and that it was unique, and setup goes by the name too. A unique index with the job's id added passed both, and one `NewJob::unique` key was then queued twice with no error. **Done:** `check`, `connect`, and `connect_existing` ask for the whole of `name` and `unique_slot`, in either order, and nothing else (MYQ-2). `a_unique_index_of_another_shape_is_refused_at_boot` first shows the duplicate, then the refusal, for four wrong shapes, and that both right ones hold a key to one job; it also passed live against local MySQL 8.4 on 20 December 2026. The index is not remade for the service, because jobs queued twice must be settled first: `Queue::check` says how. A43 later showed that a broader Postgres or SQLite index could still match the insert. T-167 covers both engines. |
| T-152 | Documented, 28 December | Medium | S | **Let a write finish when its client hangs up.** [When a client disconnects during a write](help/transactional-outbox/index.md#when-a-client-disconnects-during-a-write) explains how to keep the change and the work together (OBX-1, QUE-15) and handle an uncertain commit or delivery. A helper to keep a handler running still needs a consumer under P-2. |
| T-153 | Open, needs a decision | Medium | S | **Refuse work when full.** A bounded hand-off to background work, with a standard `503` ([Sentry Relay](spec/compare/sentry-relay/index.md#what-axa-could-add)). `MAX_CONNECTIONS` bounds connections, and nothing bounds the jobs waiting in a queue. Decide under P-2, with a consumer. |
| T-154 | Done, 24 December 2026 (0.29.0) | Low | S | **Count the TLS group negotiated.** Rule 9 of [the post-quantum study](spec/post-quantum-cryptography/index.md#rules) asks for it as a metric, so that a lost hybrid is seen. **Done:** `axa::tls::install_counting_provider` and `key_exchanges` (SRV-25), for a service that asks for them. sqlx and `axa-postgres-diesel` name their own provider, so their connections are not counted. |
| T-155 | Open, needs a decision | Low | S | **`clamp` in `Queue::limit`.** All three queues hold a limit between 1 and `Semaphore::MAX_PERMITS`, as WRK-2 says. [The arithmetic rules](spec/rust-checked-arithmetic/index.md) forbid `clamp` on an external figure, and the recorded exceptions (ARI) do not name this one. Either record it, as the figure is the service's own code's, or refuse a limit out of range, which breaks the signature. |
| T-156 | Done, 18 December 2026 (unreleased) | High | S | **The checked-arithmetic step in CI checked nothing.** The runner has no `rg`, and the step read "command not found" as "no match", so it passed (run 49414455248). **Done:** the lint job installs ripgrep, and the step fails on any status but `rg`'s "no match". Run by hand, it passes on this tree, and fails on a planted `wrapping_add` and with no `rg`. It had missed only three lines, all in unit tests. It ran and passed in CI on PR #73 (run 50329914327). |
| T-157 | Done, 19 December 2026 (unreleased) | Medium | S | **CI's mutation job tested only `axa`.** `bin/mutants-diff` did not pass `--workspace`, so a change to a subcrate was never mutated, and the job failed when nothing in `axa` changed with it (runs 49285043681 and 50329914327). **Done:** it covers every workspace crate but those with a `tests/{postgres,mysql,mssql,redis}.rs`, whose tests need a server CI's job has not got. Those it names in a warning, and `-p` tests one by hand. It no longer fails a change to tests or constants alone, and still fails when cargo-mutants reads none of the changed files. |

Lower-rated ideas on those pages that nothing answers yet are left there, among them an
open-connections gauge, TCP keep-alive settings, a body-read timeout, and a `Host` allow-list.

## Middleware lessons from Roadmaps, 14 December 2026

From the [study and local observations](spec/lessons/roadmaps/index.md) and
[plan](plan.md#middleware-lessons-from-roadmaps-14-december-2026). All seven are done and
unreleased. Only T-144 changed what a service sees. No task needed a new dependency. Apply P-2 before adding library behaviour.
For a behaviour change, update the named requirements, code, tests and changelog
together and run [section 5](spec/index.md#5-verification).

| Id | Status | Priority | Effort | Work and acceptance criteria |
|---|---|---|---|---|
| T-144 | Done, 14 December 2026 | High | S | **Bound method names in logs.** Extend [request logging](tests/request_logging.rs) with two distinct custom methods on the same plain-text refusal route. Demonstrate today's two warnings. For the proposed MID-10 and ERR-22 change, expect one warning per template, status and displayed method, `_OTHER` in both span variants and neither raw verb in the captured output. Test all nine standard methods and an unmatched path. The handler still sees each original verb. Keep PRM-2 and OTL-6 labels unchanged. Record the impact on log queries. **Done:** the owner asked for it on 14 December 2026, and the safety case under P-2 is that made-up methods could fill the 1,024 warnings ERR-22 remembers, so a real one would never be written. Spans and the warning now show `_OTHER` for any method outside the nine; `log_lines_carry_the_request_id_and_not_the_query` sends `PURGE`, `FROB`, and `GET` to one refusing route and finds two warnings, `_OTHER` in both span variants, neither verb in the log, and each verb at the handler. Metric labels are unchanged. A log query by a custom verb now finds `_OTHER`: the verb is in the proxy's access log, not Axa's. |
| T-145 | Characterised, 14 December 2026 | High | M | **Specify when the body limit applies.** In [middleware tests](src/middleware.rs) record status, body polls and handler calls for exact and excess bytes, declared and streamed bodies, an extractor, a direct reader and a non-reader. Reproduce the unread 1,001-byte POST under a 1,000-byte limit. Retain a larger per-route case and wire and decoded limits. Clarify MID-7, MID-7a, MID-12 and MID-29. If early refusal is required, first show how the effective route limit is known before side effects. A 413 after a write cannot count as prevention. **Characterised:** `the_body_limit_binds_what_reads_the_body_and_not_a_handler_that_leaves_it` records, for declared and undeclared sizes, that at the limit all three handlers answer, and one byte over an extractor refuses before its handler runs, a reader is refused as it reads, and a handler that never reads answers `200`. MID-7 now says so, and that the limit cannot keep a handler's side effects from happening. Early refusal by `content-length` is not built: it would need each route's effective limit before the handler, and P-2. |
| T-146 | Done, 14 December 2026 | High | S | **Distinguish panic output from tracing.** Use a child process as in [logger tests](tests/logger_init.rs) and a synthetic marker. Assert a generic 500 with request ID and security headers, a correlated `handler_panicked` event and no marker in either the response or the event. Capture stderr separately with the default hook and document its observed output in the [deployment checklist](help/security-checklist/index.md). Clarify MID-6 without installing a global hook. **Done:** [`tests/panic_output.rs`](tests/panic_output.rs) shows all four; MID-6 and the [deployment checklist](help/security-checklist/index.md) say where the text goes and what a service decides. |
| T-147 | Done, 18 December 2026 | High | M | **Cover every declared operation in the [multi-tenant example](examples/multi-tenant/src/main.rs).** Compare a reviewed method and template table with `routes().mounted()` both ways, including probes, implicit HEAD rules and explicit handling of ANY. Show that a missing or stale row fails. Drive anonymous and role cases through the assembled app. With disposable Postgres under a role subject to RLS, assert foreign lists omit the fixture, foreign item reads and writes return 404 and the owner's stored values are unchanged. Keep the unfiltered query check. Run the example's ordinary and ignored suites. **Done:** `OPERATIONS` in the example is the reviewed table. `every_operation_has_a_reviewed_row_and_every_row_an_operation` compares it with `routes().mounted()` both ways, and shows that a missing row, a stale row, and an `ANY` route each fail. `every_operation_is_open_to_the_callers_its_row_names_and_no_others` sends each, and `HEAD` beside each `GET`, with no token and as a reader, a writer, and an admin. The Postgres test gives the other tenant a row of its own, so its list is not simply empty, and compares the owner's stored row after the refused writes. Both suites passed on Postgres as `todo_app`, which row-level security applies to. |
| T-148 | Done, 18 December 2026 | Medium | M | **Test private and public response policy together.** Add a compiled example in [the deployment guide](help/security-checklist/index.md) using explicit route groups. A private GET with no new cookie and a guard refusal must get `no-store`, no automatic ETag and no compression. Check a public 200 and conditional 304, a missing resource and an outer refusal for the intended cache and CORS headers. A similar path alone must earn no public caching. Show where a session-only write guard rejects missing or conflicting origin evidence while MID-25 still admits a headerless API client elsewhere. Keep MID-18, MID-21 to MID-28 and CND-3 to CND-6 intact. **Done:** the service in the [deployment checklist](help/security-checklist/index.md) is [`tests/response_policy/service.rs`](tests/response_policy/service.rs), word for word, held there by `guide_listings_are_the_services_the_tests_run`, and the four tests in [`tests/response_policy.rs`](tests/response_policy.rs) cover each case named here. No requirement changed. A path in no group, and a refusal by the standard stack, have no `cache-control`, and the guide says so. |
| T-149 | Done, 18 December 2026 | Medium | M | **Demonstrate a one-time result.** Extend [the idempotency guide](help/idempotency-keys/index.md) with an explicit `only` allow-list and a test fixture. A covered write replays once without a second execution. An excluded issuance makes no middleware replay row. Its service-owned transaction deduplicates a retry, returns no raw token on retry and refuses revoked access before returning data. Verify one issuance and no raw token in either store using a synthetic marker. Run `cargo test -p axa --doc --features idempotency,paseto` and the Postgres idempotency tests serially. **Done:** the guide's listing is [`tests/idempotency/one_time.rs`](tests/idempotency/one_time.rs), and `a_one_time_result_is_issued_once_and_kept_nowhere` sends two requests at once under one key, retries, revokes the caller, and looks for the raw token in both tables. The doctests and the Postgres idempotency tests passed. |
| T-150 | Done, 18 December 2026 | Medium | S | **Show bounded field errors.** Exercise [`Problems`](src/error.rs) in a compiled service example. Choose and state a service budget. Test zero, exactly the budget and one more, plus a long input key. Stop accumulating at the budget, bound encoded bytes and check stable pointers, fixed details and absence of submitted text. Keep ERR-15 and ERR-19 intact. Run the example tests and compile the T-148 and T-150 guide listings with `bin/docs-listings`. **Done:** the budget is 20 problems, a name of 64 bytes, and so an answer under 4 KB. The listing in [docs/examples](docs/examples/index.md) is [`tests/field_budget/service.rs`](tests/field_budget/service.rs), tested with none, 20, 21, and 5,000 mistakes, and a name of 100,000 bytes. |

## Release 0.26.1, 10 December 2026

PR #61 (branch `update-2026-12-10`) holds the 0.26.1 release: fixes T-112 to T-118, T-119 and T-120, the documentation and regulated-services work T-126 to T-131, the CC-BY-SA-4.0 licence, Postgres 19, and every crate's version. It includes PR #58. On its last run, 20 CI jobs passed. Only `supply chain`, and the `check` gate after it, failed, on the `lettre` advisories in T-121, which the owner then approved taking early. Do the tasks in order.

| Id | Status | Priority | Effort | Work and acceptance criteria |
|---|---|---|---|---|
| T-121 | Done (0.26.1), 10 December 2026 | Release blocker | S | **Take `lettre` 0.11.26** (published 9 December at 14:09 UTC) for RUSTSEC-2026-0665 to 0669: path traversal in `FileTransport::read`, SMTP command injection, header-name injection, quadratic line-ending conversion, and predictable MIME boundaries on wasm. `axa-mail` uses `AsyncFileTransport` and re-exports `lettre`'s message types, so its users are exposed. Raise [`axa-mail`](crates/axa-mail/Cargo.toml) to `lettre = "0.11.26"`, run `cargo update -p lettre`, and add a `### Security` entry to the 0.26.1 changelog. `cargo audit` and `cargo deny --all-features check advisories bans licenses sources` must pass. **Done:** the owner approved a publish-age exception for `lettre` on 10 December 2026, 29 hours after it was published, rather than wait. The lockfile takes `lettre` 0.11.26 and `email-encoding` 0.4.4, which it requires and which is as new. |
| T-122 | Done, 12 December 2026 | High | S | **Leave the yanked `serde` 1.0.229.** Once 1.0.230 (published 8 December at 22:29 UTC) passes the publish age, run a full `cargo update`, which also unblocks `axum_session`'s `serde ^1.0.229`. Then `make test-fast` must pass, and `cargo audit` must report no yanked crate. In the same step, consider `mssql` 4 and `authentication-verifier` 0.10, both too new on 10 December. They are major versions, so each needs its own change and its own test run (`SUITE=sqlserver` for `mssql`). **Done:** the owner approved `serde` 1.0.230 on 10 December 2026, 45 hours after it was published. Only `serde`, `serde_core`, and `serde_derive` moved, not a full `cargo update`, since the approval named `serde` alone. `make test-fast` passed, and `cargo audit` reports no yanked crate. **Done, 12 December 2026:** the owner approved both majors. `axa-mssql` takes `mssql` 4 (4.0.2, once it passed the publish age that day) and `axa-paseto-auth`, `axa-test`, the multi-tenant example, and the docs take `authentication-verifier` 0.10. No code change was needed. `mssql` 4 builds no `ring`, so SRV-24, the CI check, `deny.toml`, `src/tls.rs`, and the FIPS and post-quantum guides now name three features that build it, not four. The next release bumps `axa-mssql`, `axa-paseto-auth`, `axa-test`, and `axa`. |
| T-123 | Done, 10 December 2026 (merged as `ef64ced`; all 22 jobs passed on `7e61a3e`) | Release blocker | S | **Finish PR #61.** Push T-121 and T-122, and wait for every CI job to pass. Note the new head: it is the commit to give `bin/publish`. The owner merges #61 (`gh pr merge 61 --merge --delete-branch`), which also lands #58. |
| T-124 | Done: tagged `v0.26.1` on 10 December 2026, and the later checks made against 0.27.0 on 18 December | Release blocker | S | **Publish.** The owner runs `bin/publish --allow-publish-age <commit>` from an up-to-date `main`, with the head of PR #61 that CI passed on (`bin/publish --list` shows the order first). It publishes `axa-problem`, then the other 37 subcrates, then `axa` 0.26.1 and `axa-test` 0.17.1, and tags `v0.26.1`. The run used the publish-age override for every crate, which the owner approved on the day: five subcrates ask for `axa-problem` 0.2.1, then 33 hours old. crates.io answered 429 after 35 crates, and a second run a minute later finished. The `Release` workflow attached `axa-0.26.1.cdx.json` to the GitHub release. If a crates.io login is missing or fails, stop and report. Afterwards, check each version on crates.io. From about two days later, run a fresh-project check against `axa = "=0.26.1"` and move the local service-template lock. |
| T-125 | Done, 12 December 2026 | Low | S | **Old local Postgres 18 data.** `podman-compose.yml` now mounts `postgres_19_data`. The volume `postgres_data` held the Postgres 18 cluster. **Done:** the owner chose to remove it. Started under `postgres:18-alpine`, it held only `axa_bench`, `axa_test`, a test template, `multi_tenant_test`, `todo_api_test`, and an `axa_development` with no tables, all made again by `make test-databases` and the tests. A `pg_dumpall` was taken to the session's scratch directory first, then the volume was removed with `podman volume rm`. |

## Regulated production readiness, 10 December 2026

From [the review](spec/regulated-services/index.md) of what a clinical, hospital, or government service needs from Axa, and what a newcomer in such a team meets first. T-126 to T-131 are done, in 0.26.1 (PR #61): they change documentation, tests, and one HTML page. T-132 and the script in T-133 are done too, after the owner approved them. The rest are open, and each says what it waits for.

**Advice.** T-133, T-137, T-141 to T-143, and the written parts of T-135 and T-136 went out in 0.27.0. What is open needs a consumer under P-2 (the rest of T-135, T-136, T-138), another repository (T-139), or a reader outside the project (T-140).

**Remaining work, as of 18 December 2026.** Nothing here waits for Axa's own code:

1. **Merged, 12 December 2026.** PR #62 (the `bin/publish` fix) and PR #63 (T-135 and T-136 documentation, T-137, T-141 to T-143) are on `main`; CI passed 22 of 22 checks on each, #63 again after it moved onto `main`. Not checked: the database suites, locally.
2. **Done, 18 December 2026 (T-124).** A fresh project against `axa = "=0.27.0"`, and the local service-template lock.
3. **Done in 0.27.0 (T-137).** `examples/basic-service`, the quick start, and the service template use `cli::exit_code`.
4. **Done, 14 December 2026 (T-133).** 0.27.0 is the first release published from CI, under a signed tag. T-122 and T-125 are done.
5. **Waiting for a consumer (P-2).** The API viewer served without a CDN (T-135), a FIPS build in CI (T-136), assurance documents in the template (T-138), and the database type carried through the test and worker APIs (T-115).
6. **Outside this repository.** Axa on publicprojects.io (T-139), and the guide read by someone who holds the standards' texts (T-140).

A cross-check on the same day found no fault: every environment variable, health path, `axa` feature, and `axa::` path named in the pages under `docs/`, `help/`, `spec/`, and the READMEs exists in the source. It was run once, by hand, and is not a test.

| Id | Status | Priority | Effort | Work and acceptance criteria |
|---|---|---|---|---|
| T-126 | Done (0.26.1) | High | S | **The quick start did not compile.** It used `chrono` without listing it, borrowed `config.server` after `AppContext::new` took `config`, applied `?` to `into_router`, and named an undefined handler. [`docs/quickstart`](docs/quickstart/index.md) is rewritten so that every Rust listing is a run of lines from [`examples/basic-service`](examples/basic-service/src/main.rs), with the responses a run of that example gave. `quickstart_listings_are_copied_from_the_basic_service_example` in [`tests/metadata_sync.rs`](tests/metadata_sync.rs) fails when a listing is not in the example, or when the page has fewer than six. |
| T-127 | Done (0.26.1) | High | M | **A page an assessor can start from.** [`help/regulated-services`](help/regulated-services/index.md): what Axa is evidence for, controls by theme with the requirement ids to cite and what stays with the service, hazards with their control and what remains, what Axa does not do, accessibility, and pinning a version. It claims no compliance. Linked from the README, the docs index, the quick start, the security checklist, `llms.txt`, and `llms.json`. |
| T-128 | Done (0.26.1) | Medium | S | **Keep the guide's citations true.** `the_regulated_services_guide_cites_only_requirements_the_spec_has` fails when the guide names a requirement id that is not a row of `spec/index.md` or `spec/health/index.md`, or when it finds fewer than 25. |
| T-129 | Done (0.26.1) | Medium | M | **Check the other pages under `docs/` against the code.** The pages were prose with code fences, and nothing built them. Each Rust listing was compiled in throwaway packages against this repository's `axa`, under no database, `postgres-sqlx`, and `postgres-seaorm`: of the 33 in [`docs/examples`](docs/examples/index.md) 3 compiled, of the 7 in [`docs/configuration`](docs/configuration/index.md) 3, and the one in [`docs/architecture`](docs/architecture/index.md) did not. They named APIs that do not exist, such as `Environment::is_production`, `axa::extract::Db`, `Error::Internal`, and `AppRoutes::layer`, and the PASETO examples were invented. Now 32 of 33, 7 of 7, and 1 of 1 compile, and the remaining one is marked as not compiled. The configuration reference gains `HTTP_HSTS`, `HTTP_PERMISSIONS_POLICY`, `PROXY_PROTOCOL_FROM`, and `SHUTDOWN_DRAIN_SECONDS`, and corrects defaults it had wrong: `BINDING`, the production pool size, the log level under test, and `WORKER_MODE`. [`docs/features`](docs/features/index.md) and [`docs/choosing-features`](docs/choosing-features/index.md) name every feature and crate and no crate that does not exist. Each Mermaid diagram in [`docs/architecture-diagram`](docs/architecture-diagram/index.md) follows a description in words with the same content. Not done: the diagrams were not rendered, the database examples were compiled and not run, and the compile check is not in CI (T-141). |
| T-130 | Done (0.26.1) | Low | S | **The API documentation page had no landmark and no fallback** (OAP-10). `swagger_html` in [`axa-openapi-docs`](crates/axa-openapi-docs/src/lib.rs) puts the viewer in `main`, and a `noscript` says where the document is: a link for a path on this host or an `http` or `https` URL, escaped text otherwise. Tests: `the_page_has_a_language_a_landmark_and_a_way_in_without_scripts`, `only_a_path_or_a_web_url_becomes_a_link`. It ships in `axa-openapi-docs` 0.1.4, with the rest of 0.26.1. |
| T-131 | Done (0.26.1) | Low | S | **The documentation index.** [`docs/README.md`](docs/README.md) is ordered as try, learn, adopt, run in production, upgrade, and reference, lists every upgrading guide, and adds the security checklist, key rotation, post-quantum, and regulated-services pages. The README's quick start section points to the tutorial, the examples, and the template. `SECURITY.md` names the current minor. |
| T-132 | Done (0.26.1) | High | S | **A software bill of materials with each release.** The owner approved `cargo-cyclonedx` on 10 December 2026. [`bin/sbom`](bin/sbom) writes a CycloneDX 1.5 document for `axa` with every feature, from `Cargo.lock`, and fails if it names fewer than 100 packages: 602 on the day. The `supply chain` job makes it on every change and keeps it with the run. [`publish.yml`](.github/workflows/publish.yml) makes it for a pushed version tag and attaches it to a GitHub release of that name, which the repository did not have before. The service template's CI makes one for the service. `make sbom` runs it locally. Not yet seen: the release workflow runs first on the `v0.26.1` tag, so check it then. |
| T-133 | Done, 14 December 2026: 0.27.0 was published from CI | High | M | **A release an assessor can trace.** Done: [`bin/publish`](bin/publish) replaces the script that was in the maintainer's Claude memory directory. It takes the commit CI passed on, derives the crates from `crates/` and the tag from `axa`'s version, and sets the publish-age override only with `--allow-publish-age`. Since the 0.26.1 run the flag covers the whole run, not `axa` and `axa-test` alone, and the script waits and retries when crates.io answers 429. `--list` prints the order and publishes nothing. The specification's Releasing section and the release checklist describe it. It was checked with `--list`, `sh -n`, and `shellcheck`, and its refusals were tried. It published 0.26.1, its first run, after those two stops. **Decided, 12 December 2026:** both, yes. **Built:** `bin/publish --tag <commit>` makes the tag with `git tag -s`, checks it against [`.github/allowed_signers`](.github/allowed_signers) (the owner's SSH signing key, the one GitHub already has), and pushes it. [`publish.yml`](.github/workflows/publish.yml) runs on the tag in the `release` environment, made on GitHub the same day with the owner as required reviewer and a `v*` tag policy. It checks the signature, that the commit is on `main` and CI's `check` passed on it, and that the tag names `axa`'s version, then takes a one-job token from `rust-lang/crates-io-auth-action` and runs `bin/publish --ci`. `bin/publish --local` keeps the old run as a fallback. [`bin/trusted-publishing`](bin/trusted-publishing) sets up all 40 crates on crates.io through its API. Checked: `sh -n` and `shellcheck` on both scripts, zizmor on the workflow, a throwaway signed tag that verified against the file and was deleted, `v0.26.1` refused as unsigned, and the scripts' refusals. **Open, for the owner:** run `bin/trusted-publishing` with a crates.io token that has the trusted-publishing scope (crates.io needs the owner's linked GitHub account and verified email), then make the next release with `bin/publish --tag`. Optionally, set "Require trusted publishing" on each crate once a release has gone out this way. **In progress, 14 December 2026:** the `v0.27.0` tag is pushed and publish run 49310588398 got past its checks, but attempts 1 and 2 stopped at the crates.io login step: "No Trusted Publishing config found for repository `publicprojects-io/axa`", because the first `bin/trusted-publishing` run had registered nothing. A second run set up all 41 crates. Attempt 3 published on 14 December, after the owner's approval: crates.io has `axa` 0.27.0, `axa-test` 0.18.0, `axa-mssql` 0.2.0, and `axa-paseto-auth` 0.8.0. The token used for setup was pasted into a chat session, so the owner revokes it at crates.io/settings/tokens. Lesson: read `bin/trusted-publishing`'s output; every crate must print `set up` or `already set up`. |
| T-134 | Decided, 10 December 2026: no support window | High | S | **A support window.** Fixes go into the newest minor only, and each minor may break, so a validated system must take a breaking upgrade to get a security fix. The owner chose to keep this before 1.0, stated plainly, over security fixes for the previous minor, named long-supported minors, or an early 1.0. [`SECURITY.md`](SECURITY.md), the roadmap's Stability and Support, and [the guide](help/regulated-services/index.md) say so, and tell a service under change control to pin, watch each release's `Security` section, and keep an upgrade rehearsed. Look again when 1.0 is near. |
| T-135 | Open, waits for a consumer | Medium | M | **The API documentation page without a CDN.** `axa-openapi-docs` loads Swagger UI from `unpkg.com`, pinned and with integrity hashes. A clinical network may block it, and a third-party script on a service's origin needs a case. Options: a feature that serves vendored files, a function that takes the service's own asset URLs, or documentation for serving the OpenAPI document alone. The second needs no dependency. Raise the first before building it (P-6). **Done, 10 December 2026:** the third, as a section and a doctest in the crate's documentation. The first two still wait for a consumer. |
| T-136 | Written down and built by hand, 11 December 2026; a CI build waits for a consumer | Medium | M | **A FIPS 140 build.** Say what it takes, through the `fips` features of `rustls` and `aws-lc-rs`, which crates still bring `ring`, and what a service must check on the module's certificate. Add a CI build only once a service needs one. [The post-quantum guide](help/post-quantum-cryptography/index.md) has the start of this. **Written down:** [A FIPS 140 build](help/fips-140/index.md), from the sources of `rustls` 0.23.48 and `aws-lc-rs` 1.19.0. It says that only outbound TLS would be inside the module, and names the features whose cryptography stays outside. **Built, 11 December 2026:** on macOS on Apple silicon and on Linux (Debian 12, aarch64, in a container), with `postgres-sqlx` and `http-client`. The installed provider stayed the FIPS one after `axa::tls::install_provider`, and kept `X25519MLKEM768` but dropped `X25519` and ChaCha20-Poly1305. Only `aws-lc-fips-sys` 0.14.4 was linked. On macOS, two `https` requests through `axa::http_client` completed their handshakes in FIPS mode. The first attempt, on 10 December, failed to resolve that crate from a stale local index, which was wrongly put down to the publish age. **Not done:** x86-64, a database connection, the features that build `ring`, and reading any FIPS text or certificate. **Open:** a CI build, once a service needs one. |
| T-137 | Done, 14 December 2026, in 0.27.0 | Low | S | **A boot refusal an operator can read.** A `main` that returns `axa::Result<()>` prints `Error: Message("CORS_ALLOWED_ORIGINS must list origins in production, not *")`, in Rust's debug form. Design a small function a `main` calls, or an exit type, that prints the message alone and exits non-zero, and use it in the examples and the template. It is new public API, so it carries a spec row and a test. **Built:** `axa::cli::exit_code(result)` returns `ExitCode::SUCCESS` or, after writing `error: ` and the message to stderr, `ExitCode::FAILURE` (CLI-16). It exits nothing, so the status stays the `main`'s to give (CLI-9). Unit tests cover the line and the status, and `tests/cli_exit.rs` runs a refused production start as a process: one line on stderr, status 1. Five examples use it. **Done in 0.27.0:** `examples/basic-service`, the quick start copied from it, and the service template use it too. |
| T-138 | Open, waits for a consumer | Low | M | **Assurance documents in the service template.** A `SECURITY.md`, and stubs for a hazard log and a threat model that start from the tables in the regulated-services guide. Wait for a service that has been through an assessment to say which documents and how much of each. |
| T-139 | Open | Medium | M | **Axa on publicprojects.io.** The organisation's site, in the `publicprojects-io.github.io` repository, has no entry for Axa. Add one under software engineering, with links to the quick start, the examples, and the regulated-services guide. That site's specification requires each string in every locale catalogue and each number from its dated `stats.json`, so it is a change of its own there. |
| T-140 | Open | Medium | M | **Have the guide reviewed against the texts.** The review read no standard. Ask someone who holds the texts a consuming service is assessed against, ideally a clinical safety officer or a security assessor, to read [the guide](help/regulated-services/index.md) and correct its themes. Record what they read, as the post-quantum page does. |
| T-141 | Done, 10 December 2026 | High | M | **Build the documentation's listings in CI.** T-129 compiled the listings under `docs/` once, by hand. Nothing stops them going stale again, which is how they came to name APIs that never existed. Bring them under a check, as T-126 did for the quick start: either copy each from a tested example or test, or include the pages as doctests behind the features they need, as the README is. Acceptance: a listing that stops compiling fails a CI job, and a listing that is a fragment is marked as one. **Done:** [`bin/docs-listings`](bin/docs-listings) compiles each listing under `docs/` (39, with 2 marked fragments) and `help/` (29, with 12 fragments) as a module of a throwaway crate, with its tests, against this repository's `axa`, and the examples job in CI runs it. A listing names its database feature, or carries on from the one before, in a comment before its fence, and a `listing-setup` comment holds stand-ins for the reader's own code that the page does not show. No Axa item is stood in for. A listing broken on purpose failed the script. A pass over `help/` found one missing import and one wrong health path, both fixed. Not covered: 5 Axa fragments under `help/` that are not whole statements or that name `Self` (they compiled once, by hand, with stand-ins), 7 fragments of other frameworks' code, the 2 upgrade-guide fragments, whether the hidden comments render as nothing on every viewer, and running any listing, which is only compiled. |
| T-142 | Done, 10 December 2026 | Medium | M | **A tutorial with a database.** The quick start has no database, and the next thing a newcomer met was a 300-line example. [The tutorial](docs/tutorial/index.md) reads through `examples/todo-api` part by part: the table, settings, migrations at boot, a handler, problems, readiness, a production start that is refused, and tests. Each Rust listing is a run of lines from the example and the SQL is its migration, which `tutorial_listings_are_copied_from_the_todo_api_example` checks. The responses and the refusal were copied from a run against Postgres 19 on 10 December 2026, and the example's database test passed against the same server. Not done: nobody new to Axa has followed it. |
| T-143 | Done, 10 December 2026 | Low | S | **Keep the configuration page complete.** An operator sets a service up from [the configuration page](docs/configuration/index.md). `every_setting_is_on_the_configuration_page` fails when a variable that `Config::settings` reports, which is every one `check` prints, is not named there. It passed when written: the page was complete. Not covered: a default or a description that is wrong, and a variable read outside `Config`, such as a feature crate's own. |

## Post-quantum cryptography, 4 December 2026

From [the guidance](spec/post-quantum-cryptography/index.md). T-95 shipped in 0.25.0. What it covers is in [the guide](help/post-quantum-cryptography/index.md).

| Id | Status | Effort | Work and acceptance criteria |
|---|---|---|---|
| T-95 | Done (0.25.0) | M | The `post-quantum-cryptography` feature, off by default, an inventory, and a test that keeps its crate list current (SRV-23). |
| T-101 | Done (0.25.0) | M | aws-lc-rs replaces ring as the TLS provider everywhere it can (SRV-24). ring stays only where `jsonwebtoken`, `rusty_paseto`, and Toasty's Postgres driver name it (`mssql` 4 dropped `ring` in 0.27.0). |
| T-96 | Done (0.25.0) | M | sqlx names aws-lc-rs itself since T-101, so database connections can prefer the hybrid (SRV-23). |
| T-97 | Done (0.25.0) | S | Release the subcrates that gained the feature or moved to aws-lc-rs, and require those versions in [`Cargo.toml`](Cargo.toml), which names them as `crate?/post-quantum-cryptography`. |
| T-98 | Client side done (0.26.0); real servers open | M | `tests/post_quantum.rs` measures each client against a local listener (including `the_redis_rate_limit_agrees_the_hybrid`, added alongside T-108), and runs in the all-features CI job. It found that SQL Server stays on TLS 1.2 below `Encrypt=strict`, now stated. Still open: testing real external servers to confirm whether each accepts the hybrid. |
| T-99 | Open, yearly | S | Review the guidance and inventory, and when a standard or runtime changes. Signatures (PASETO, JWT, webhooks) move only when every verifier can. |
| T-100 | Done (0.25.0) | M | A process forced to exit while the database refused the review write left the job `running`, and stale recovery could run it again (WRK-12). The database cannot tell that from a crash, so, by the owner's choice, stale recovery now marks every lost job `needs_review` unless it was queued as `safe_to_repeat` (WRK-45), in all three queues. Breaking: upgrade notes are in the changelog. |

## Codex audit of 3 December, rechecked 9 December 2026

From `docs/audits/codex-2026-12-03.md`, which this section replaces. The review began at `2834b1b` and was rechecked at `b956bbc`. Seven findings were still open. Its other seven concerns (the MySQL CI filter, a panicking migration callback, the timeout-matching docs, local-storage symlinks, the outbox scan restart, erasure during publication, and the coverage floor's file set) were fixed before the recheck.

**Advice.** Fix T-112 and T-113 first. T-112 can silently merge two distinct jobs on an upgraded MySQL installation. T-113 can leave an unattended worker polling its database with no delay. T-114 is the same shutdown defect in the outbox relay, so fix it alongside T-113. T-116 is the SQLite counterpart of T-112, and both need an upgrade test that starts from the old schema with real rows. T-117 and T-118 are small. T-115 is an API design question, so document first and widen signatures only if a consumer needs it. The audit verified only the SQLite upgrade discrepancy live. The MySQL upgrade and the Postgres concurrency cases follow from reading the source and must be reproduced by the tests.

| Id | Status | Priority | Effort | Work and acceptance criteria |
|---|---|---|---|---|
| T-112 | Done (0.26.1) | High | M | **Upgraded MySQL queues compare keys with the old collation** (MYQ-5). Shipped: `UPGRADE_COLLATION`, the eleventh of `SETUP_STATEMENTS`, converts all three tables (with `unique_slot` and its index) to `utf8mb4_0900_bin`, `check`/`connect_existing` refuse an unconverted column, and `an_upgraded_installation_compares_keys_byte_for_byte_after_its_migration` upgrades the 0.5.0 schema with existing jobs. The `utf8mb4_0900_bin` collation is set only in the three `CREATE TABLE IF NOT EXISTS` statements in [`axa-mysql-job-queue`](crates/axa-mysql-job-queue/src/lib.rs). The upgrade statements leave existing columns and indexes on `utf8mb4_bin`, which ignores trailing spaces, and the startup check accepts that. On an upgraded installation, unique keys `"invoice"` and `"invoice "` return the same job id, and schedule names have the same problem. Ship an explicit migration for the indexed text columns, including the generated unique slot, and have `connect_existing` refuse an unmigrated installation. Test the upgrade from the former schema with existing jobs: the two keys get distinct ids and earlier jobs stay retrievable. |
| T-113 | Done (0.26.1) | High | S | **A dropped shutdown sender removes the queues' polling delay** (WRK). Shipped: the worker, schedule, listener, and housekeeping loops of all three queues treat a closed watch channel as a stop before taking new work and while waiting, with tests for a dropped sender at `false` with 4 and 0 workers and a unit test of the housekeeping loop (WRK-46). |
| T-114 | Done (0.26.1) | Medium | S | **Shipped:** the relay treats a closed shutdown channel as a stop before each event and between rounds, tested by `a_relay_with_a_backlog_stops_when_its_sender_goes`. **An outbox relay with a backlog outlives its shutdown sender** (OBX-17). [`relay.rs`](crates/axa-transactional-outbox/src/relay.rs) notices a closed channel only while waiting after an empty or stalled round, and the per-event check reads only the last value. A relay can publish the rest of a batch, then claim more, for as long as events keep arriving. Check for closure wherever the shutdown value is checked. Test: pause the first publish of a nonempty batch, drop the last sender, release the publish, then assert that the remaining events come back uncharged and that the relay exits before it claims again. The existing sender-drop test starts with an empty outbox. |
| T-115 | Done, 0.34.0 | Medium | M | **Shipped (post-0.33.0):** widened `TestApp<D = Db>`, `Task<D = Db>`, `Tasks<D = Db>` (`Tasks::with_db`), `BackgroundWorker<A, D = Db>`, `Queue::register_for`, `queue::{job_for, enqueue_on_for}`, and `axa_test::{boot_test_for, boot_test_with_for, request_for, request_with_for}` while keeping every default `Db` signature semver-compatible (`cargo semver-checks` 202/202 pass), updated [Choosing a database](help/choosing-a-database/index.md#naming-the-database-type), and verified with `non_default_mysql_pool_works_with_boot_routes_tasks_and_workers` (both `postgres-sqlx` and `mysql-sqlx` enabled, selecting `axa_mysql_sqlx::Pool`, `TSK-5`) and `axa-test` `explicit_pool_helpers_drive_requests_and_settings` (`TST-13`). |
| T-116 | Done (0.26.1) | Medium | M | **Upgraded SQLite queues keep the older constraints** (SQJ-2). Shipped: `ADD_NUL_CHECKS` rebuilds `axa_queue` and `axa_job_acts` in one transaction keeping rows, act ids and sequence, indexes, and triggers, `connect` runs it in setup, `check`/`connect_existing` refuse an unmigrated file, and two tests upgrade the 0.3.0 schema with historical rows. Fresh databases reject NUL characters in tenant ids, unique keys, and the actor and reason of job acts. Those checks live in the table declarations in [`axa-sqlite-job-queue`](crates/axa-sqlite-job-queue/src/lib.rs), so on an existing file setup adds `safe_to_repeat` and `ended_at` but never the checks, and startup accepts both schemas. The audit confirmed this live by upgrading the `2834b1b` schema in memory. Add a transactional migration that rebuilds both tables and keeps queue rows, act ids, indexes, and the append-only triggers. Startup must recognize an unmigrated file. Test the upgrade with historical rows. |
| T-117 | Done (0.26.1) | Medium | S | **Shipped:** `Checks::add`, `migrations`, and `time_limit` give the probes they affect fresh answer slots, while request-time clones still share them. **Two health configurations can share a startup success** (HLT-12). `Checks::clone` in [`src/health.rs`](src/health.rs) shares the cached readiness and startup answers, and the builder methods keep those cache slots when they change checks or the migration callback. A router whose migrations are still pending can reuse another router's startup success forever. Give a changed configuration fresh cache slots for the probes it affects, and keep sharing them between request-time clones of a finished configuration. Test: build two routers from one base before serving, prime the base, and require the migration-gated router to answer `503` until its own callback succeeds. |
| T-118 | Done (0.26.1) | Low | S | **An oversized job concurrency limit panics at registration.** Shipped: `Queue::limit` clamps to `1..=Semaphore::MAX_PERMITS` in all three queues, tested with 0, 1, `MAX_PERMITS`, `MAX_PERMITS + 1`, and `usize::MAX` (WRK-2). |
| T-119 | Done (measured, 10 December 2026) | Low | S | **Measured; no change made.** In CI run `48536286705` (PR #61, restored from `main`'s cache with a changed `Cargo.lock`), the default job built for 1m 49s and ran 1,360 tests in 85 binaries in 21.8s. The all-features job built for 2m 05s and ran 1,475 tests in 86 binaries in 22.9s. The `queue` and `sqlx` steps each built for 16 to 24s and ran in 8.5s. On `main` run `48293951587` (cache hit), the whole default step took 268s and the all-features step 105s, so runner variance is as large as the cache effect. A cold local `cargo test --workspace --all-features --no-run --timings` on Rust 1.100.1 with no wrapper took 57.4s over 824 units. Its critical path is three C build scripts, `aws-lc-sys` (24.1s), `ring` (12.2s), and `zstd-sys` (7.3s), then `axa`'s lib tests (10.2s), `sea-orm` (10.1s), and `diesel` (8.0s). So sharding tests could save at most 23s a job, and building dominates. The lever is the cache: PR runs only restore `main`'s cache (`save-if` is `main`), so a PR that changes `Cargo.lock` rebuilds the C crates. Revisit if a PR job passes 5 minutes. **Measure CI build and link time before sharding tests.** On the 0.25.0 release merge, building the default nextest run took 3m 28s, and running its 1,337 tests across 85 binaries took 22.54s, so sharding the run could save at most those 22.54s. Capture `cargo build --timings` for the default and all-features jobs on a cache hit and a miss. Compare the longest compilations and links, the cache restore time, and the test time, then choose a build or cache change from that. Keep the doctest and `cli_exit` commands and the no-database and single-adapter feature sets. |
| T-120 | Done (0.26.1) | Low | S | **Shipped:** the paused-clock unit test `a_run_that_cannot_report_in_is_given_up_two_heartbeats_before_stale` pins the give-up time to `stale_minutes` less two heartbeats in 0.02s. The 62-second test stays, as the one real-clock check against a real row lock; it is the only check of the production stale threshold, so it cannot shrink without losing that. **Replace the 62-second sleep in the Postgres queue heartbeat test** ([`tests/postgres.rs`](crates/axa-postgres-job-queue/tests/postgres.rs)). The test sleeps while another transaction holds a row lock. Keep the real lock, but test the supervision deadline with controlled worker time once heartbeat contention is observed. Keep one real-clock check of the production stale threshold. Time it apart from the SQLite changes, because those jobs run in parallel in CI. |

## Codex 0.25.0 audit and post-release fixes, 7 December 2026

Follow-up fixes from the Codex audit of 0.25.0 (`docs/audits/codex/2026-12-07.md`, at `244d8d1`), its test-speed study (`docs/audits/codex/testing.md`), and the 0.25.0 verification pass. Both files were removed on 10 December 2026: the audit's six findings are T-102 to T-105, T-107 and T-109, and the study's semver shards, SQLite barrier rounds and summary-only coverage are done. Its two unshipped suggestions are T-119 and T-120.

**PR #58 (10 December 2026).** Post-release PR #58 (`9cc2d1c`, which enables [`bin/semver`](bin/semver) for the SQLite crates) passed CI. PR #61 includes it, so merging #61 lands both: see T-123.

**Shipped in `v0.26.0` (`9c8831d`, 9 December 2026).** Code, [`spec/index.md`](spec/index.md), unit, integration, doctest, and coverage baseline updates for T-60, T-81, T-91, T-92, and T-102 to T-111 (plus Dependabot updates for `croner` 5, `jsonschema` 0.63, and `taiki-e/install-action` v2.90.11, raising `serde_json = "1.0.157"` and `sqlx = "0.9.1"`) are merged, tagged `v0.26.0`, and published to crates.io across all 25 updated crates (including the initial `0.1.0` releases of `axa-sqlite-sqlx`, `axa-sqlite-seaorm`, and `axa-sqlite-diesel`, plus `axa`'s `sqlite-*` features, now checked by [`bin/semver`](bin/semver)). Remaining open work: T-98 (real external server hybrid TLS checks), T-99 (yearly post-quantum review), retiring `RUSTSEC-2026-0620` once upstream `ed25519-dalek` / `curve25519-dalek` releases land, and P-2 consumer-gated items (`deployment id`, `security.txt`, sweep `run_once`, fan-out outbox sink, `jiff` timestamps for `sqlx`, `ring` backend for `jsonwebtoken` 10, and tamper-evident audit log).

| Id | Status | Priority | Effort | Work and acceptance criteria |
|---|---|---|---|---|
| T-102 | Done (0.26.0) | High | S | Keep `axa-idempotency-key` heartbeat renewal alive across response-body collection and store settlement (`settle` inside `hold`), suppressing duplicate `idempotency_claim_lost` errors once terminal settlement begins (IDM-11). |
| T-103 | Done (0.26.0) | High | M | Fix bounded/year-limited cron exhaustion across SQLite, Postgres, and MySQL job queues (`ended_at` column + `ScheduleInfo::ended_at`, committing the final job and letting sibling schedules continue), plus out-of-band schedule deletion recovery (`SCHEDULE_EXISTS`), `Schedule` reactivation, and `COALESCE(..., UTC_TIMESTAMP(6))` in MySQL `SCHEDULE_SEEN` for cron-to-interval reactivation (WRK-35, WRK-38, SQJ-2). |
| T-104 | Done (0.26.0) | High | S | Supervise synchronous handler/publisher panics before returning a `Future` across all three job queues (`handle`, `handle_with_tenant`) and `axa-transactional-outbox` (`run`, `round`) so loops survive (WRK-43, OBX-11). |
| T-105 | Done (0.26.0) | Medium | M | Make `axa-transactional-outbox` heartbeat polling non-blocking beside `publish_timeout` (`attend_with` + `AbortOnDrop`) on a dedicated single-connection `heartbeat_pool` isolating stalled heartbeats from `settle` (with standard connect timeout so slower initial PostgreSQL handshakes connect), resume sealed-page scanning past page 8 in `Outbox::run` (`exhausted_pages`, resetting `scan_from` in `opening`), upgrade 3-column `axa_outbox_owed_line` in `OWED_LINE`, lock triggers cleanly to `TG_TABLE_SCHEMA` (`SET search_path = pg_catalog`) for non-`public` schemas, and wrap `erase` in `SAVEPOINT axa_outbox_erase` (OBX-5, OBX-12, OBX-34, OBX-39, OBX-42). |
| T-106 | Done (0.26.0) | Medium | M | Replace bare `400` status-only mutation in `limit_wire_body` and decompression `LengthLimitError` wrapping across `Json`, `Form`, `Upload`, and `axa_webhooks::Verified` with full `413` problem bodies and preserved refusal codes (`MID-29`, `WHK-5`); guard late `MARK_LOST` writes against operator-released jobs across all three queues (`WRK-9`). |
| T-107 | Done (0.26.0) | Medium | S | Stage `axa-storage-with-apache-arrow-and-aws` local writes under `#stage#{number}` and drop the file descriptor before `renameat`, supporting up to 255-byte component names (`STO-4`). |
| T-108 | Done (0.26.0) | Medium | S | Add `axa-request-rate-limit` `Store::connect_redis` installing `aws_lc_rs` and wire `post-quantum-cryptography` (`RAT-17`); reject empty/whitespace `sub` in `axa-paseto-auth` (`PST-3`); optimize `FreshIds` to O(1), add `axa_web_session::persist`, preserve dev session cookies across `renew`, and stop throwing away fresh IDs on expired opt-in requests (`SES-11`); add `queue::warn_if_unserved_for<D>` beside `warn_if_unserved`. |
| T-109 | Done (0.26.0) | Medium | S | Unify ignored DB/Redis/MSSQL/S3 test execution behind [`bin/test-ignored`](bin/test-ignored) (`SUITE=<name>` in [`Makefile`](Makefile) and [`justfile`](justfile)) with `metadata_sync` verification, shard [`bin/semver`](bin/semver) (`--shard K/N`, 3 shards in CI, longest-first greedy load-balancing with `<= 4`-unit single-runner consolidation and `metadata_sync` partition check), default [`bin/mutants-diff`](bin/mutants-diff) to `--all-features --profile=mutants`, and speed up SQLite replica schedule race tests with 5 barrier-synchronized rounds. |
| T-110 | Done (0.26.0) | High | S | Repaired host Podman socket conflict and SSH `known_hosts_pqc` config, started `axa-s3` (`rustfs/rustfs:1.0.6`), ran `make test-databases`, and passed all 8 [`bin/test-ignored`](bin/test-ignored) suites (`postgres-job-queue`, `postgres-outbox`, `postgres`, `shared-rate-limit`, `mysql`, `sqlserver`, `redis`, `s3`) plus the 2 standalone example Postgres tests ([`examples/todo-api`](examples/todo-api/Cargo.toml), [`examples/multi-tenant`](examples/multi-tenant/Cargo.toml) as non-superuser `todo_app` on `multi_tenant_test`) on 8 December 2026 alongside all non-DB checks. |
| T-111 | Done (0.26.0) | High | S | Updated `serde_json` from `1.0.154` to `1.0.157` in [`Cargo.lock`](Cargo.lock) and raised `serde_json = "1.0.157"` across all workspace, example, and fuzz manifests after auditing the `1.0.154..1.0.157` crate diff, resolving `RUSTSEC-2026-0649` and `RUSTSEC-2026-0650` so `cargo audit` and `cargo deny --all-features check advisories` pass. |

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
| T-82 | Done (0.25.0) | Release blocker | S | CI's MySQL job runs `--all-features --test main -- --ignored other_databases::`, which also selects `a_broken_sql_server_constraint_answers_as_on_other_databases` and fails without `AXA_TEST_MSSQL_URL` ([CI](.github/workflows/ci.yml), [test](tests/other_databases.rs)). Select the MySQL tests by module or features, update the command in spec section 5, and check each job's selection with `--list --ignored`. |
| T-83 | Done (0.25.0) | High | M | Outbox erasure can finish while a publisher still holds the payload: the relay checks `IS_ERASED`, then publishes ([relay](crates/axa-transactional-outbox/src/relay.rs), OBX-30). Coordinate the start of publication with erasure in the database, give the caller an outcome for an event already being published, cover an unknown broker acknowledgement, and say in the spec when erasure may report success. Test both orderings with a publisher paused before its send, asserting what the broker saw. Done by recording that publishing started (OBX-42); a relay stalled past `stale_minutes` is the documented limit. |
| T-84 | Done (0.25.0) | High | M | In all three job queues, `mark_lost` gives up on shutdown while the database is down, leaving the row `running`, so stale recovery can run it again, against WRK-12 ([Postgres](crates/axa-postgres-job-queue/src/lib.rs), [MySQL](crates/axa-mysql-job-queue/src/lib.rs), [SQLite](crates/axa-sqlite-job-queue/src/lib.rs)). Keep retrying during graceful shutdown. Decide, and put in the spec, whether review must also survive a forced exit, which needs durable evidence. Test interrupted write, shutdown, recovery, and a second worker, asserting state and run count. |
| T-85 | Done (0.25.0) | Medium | M | Eight pages of sealed events that no key opens stop a lone relay reaching later events: every claim restarts at `after_id = 0` ([relay](crates/axa-transactional-outbox/src/relay.rs), OBX-34). Keep a scan position that wraps, or select openable key ids, preserving order for related events. Test batch size one, eight sealed events on distinct keys, and a readable ninth. |
| T-86 | Done (0.25.0) | Medium | S | `Checks::migrated` calls the check closure before `tokio::spawn`, so a panic while building the future ends the worker startup task ([health](src/health.rs)). Call it inside the task; test a first call that panics before returning a future and a second that succeeds. |
| T-87 | Done (0.25.0) | Medium | S, then M | The local store checked for symlinks and then resolved the path again ([storage](crates/axa-storage-with-apache-arrow-and-aws/src/local.rs), STO-4). It now opens each name from the open directory above it, following no symlink, with `rustix` and `tokio` (the owner's choice), and so needs Unix. Hard links and the raw `Storage::store` are documented limits. Verified on macOS; CI runs it on Linux. |
| T-88 | Done (0.25.0) | Medium | S | `SessionOptions::production` compares the raw key bytes, but `Key::from` keeps the first 64, so keys differing only later pass SES-1 ([session](crates/axa-web-session/src/lib.rs)). Compare the constructed keys; test equal and unequal lengths that give one key. |
| T-89 | Done (0.25.0) | Medium | S | `axa-accepts-version-negotiation` sends no `Vary: Accepts-Version`, so a shared cache can serve the wrong version ([source](crates/axa-accepts-version-negotiation/src/lib.rs)). Add it to success and `406` answers, keeping existing values and `*`; spec and tests. |
| T-90 | Done (0.25.0) | Low | S | [README](README.md) and `TimeoutOverride::path_suffix` in [config](src/config.rs) still promise suffix matching; MID-11 needs the exact path. Correct both and add an upgrade note: `/import` no longer covers `/api/import`. Renaming the field would be breaking, so decide that separately. |
| T-91 | Done (0.26.0) | Medium | M | [`bin/llvm-cov`](bin/llvm-cov), [`bin/test-coverage`](bin/test-coverage), and [CI](.github/workflows/ci.yml) now pass all 40 workspace `-p` flags, enforce both `-p axa` (`FAIL_UNDER=95`, measured `96.68%`) and workspace (`WORKSPACE_FAIL_UNDER=84`, measured `88.53%`) line-coverage floors, and support `--summary-only`/`SUMMARY_ONLY=1` and `--json-only`/`JSON_ONLY=1`; refreshed [the coverage summary](docs/coverage/llvm-cov.json). |
| T-92 | Done (0.26.0) | Low | S | Untracked `docs/coverage/html` and `docs/coverage/lcov.info` via `git rm --cached` (already ignored by [`.gitignore`](.gitignore)); CI uses `SUMMARY_ONLY=1` and [`bin/test-coverage`](bin/test-coverage) uses `JSON_ONLY=1`. |
| T-93 | Done (0.25.0) | Low | S | One deployment security checklist in `help/`, linked from the README: TLS and database `sslmode`, proxy trust, secrets, headers, what Axa leaves to the service. |
| T-94 | Done (0.25.0) | Low | S | One guide to rotating what a service holds: token, session, cursor, webhook, and outbox keys, database credentials. Say which accept an old key during rotation and which do not, with the test that shows it. |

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
`T-72` to `T-80` shipped in `0.25.0`; `T-60` and `T-81` shipped in `0.26.0`. Remaining work: retire `RUSTSEC-2026-0620` once upstream `ed25519-dalek` / `curve25519-dalek` releases land.

| Id | Status | Effort | Work and acceptance criteria |
|---|---|---|---|
| T-72 | Done (0.25.0) | M | Parameterize `AppContext<D = Db>` and introduce `PingDb` in [`src/context.rs`](src/context.rs), with generic route, health, CLI, boot, worker, and test helpers so services can hold an explicit pool type without feature-unification conflicts while preserving existing `AppContext` call sites. |
| T-73 | Done (0.25.0) | M | Harden core `axa` HTTP, config, auth, and download surfaces: decoded `sslmode` checks in `config` (CFG-24), restricted `sanitize_request_id` alphabet (MID-2), single-header and scheme checks on CORS / cross-site paths (MID-24), `413` problem answers on compressed bodies tripping `BodyLimit` (MID-29), duplicate `Authorization` refusal in `operator`, `Location` header validation in `format::redirect` (FMT-4), and PROXY protocol / DB URL redaction tightening. |
| T-74 | Done (0.25.0) | M | Harden auth, session, and storage subcrates: block unsigned or percent-encoded `store` cookie persistence in `axa-web-session` (SES-11); reject `%` in `axa-storage-with-apache-arrow-and-aws::Key::new` (STO-1), enforce local symlink checks, and bound `get_limited` with range reads; block ISATAP private IPv4 and normalize bracketed IPv6 hosts in `axa-http-client`; fail closed on encoded path traversal and duplicate/empty `Authorization` headers in `axa-paseto-auth` and `axa-keycloak-auth`. |
| T-75 | Done (0.25.0) | M | Harden remaining subcrates (`axa-webhooks`, `axa-idempotency-key`, `axa-cursor-pagination`, `axa-accepts-version-negotiation`, `axa-request-rate-limit`, `axa-tracing`, `axa-minijinja-templates`, `axa-openapi-docs`, `axa-transactional-outbox`, `axa-mssql`, job queues, and database adapters): constant-time/race-free checks, symlink refusal in `from_dir` (MJT-4), CGNAT/link-local handling in `one_proxy`, percent-decoded JSON Pointer checks in `dangling_refs`, checked arithmetic (ARI-12, OBX-39), and semver-compatible `ConfigError::TtlTooLong`. |
| T-76 | Done (0.25.0) | M | Add `proptest` (`#[cfg(test)] mod properties`) suites across `axa` (`format`, `config`, `middleware`, `operator`, `conditional`) and 6 subcrates (`axa-mssql`, `axa-mail`, `axa-storage-with-apache-arrow-and-aws`, `axa-api-tokens`, `axa-paseto-auth`, `axa-openapi-docs`), and reject leading `+`/`-` signs in percent-encoding hex decoders across `axa` and its auth, test, and database crates. |
| T-77 | Done (0.25.0) | S | Expand standalone [`fuzz/`](fuzz/Cargo.toml) with `config_settings`, `db_url_privacy`, `operator_auth`, `mail_address`, `storage_key`, `paseto_guard_path`, and `openapi_refs` targets (12 targets total), verified under nightly LibFuzzer, and close surviving mutants and offline coverage gaps (`98.95%` line coverage in `bin/llvm-cov`). |
| T-78 | Done (0.25.0) | S | Add workspace-aligned `[lints]` (`unsafe_code = "forbid"`, `clippy::all`, `clippy::pedantic`) to all 6 standalone [`examples/`](examples/) packages and [`templates/service-template/deny.toml`](templates/service-template/deny.toml). |
| T-79 | Done (0.25.0) | S | Document `RUSTSEC-2026-0620` alongside `RUSTSEC-2026-0459` in [`.cargo/audit.toml`](.cargo/audit.toml) and [`deny.toml`](deny.toml) so `cargo audit` and `cargo deny` stay clean until upstream `ed25519-dalek` / `curve25519-dalek` updates land. |
| T-80 | Done (0.25.0) | S | Sync [`spec/index.md`](spec/index.md), [`llms.json`](llms.json), [`llms.txt`](llms.txt), [`src/lib.rs`](src/lib.rs), [`README.md`](README.md), [`skill/axa-skill/SKILL.md`](skill/axa-skill/SKILL.md), and [`CHANGELOG.md`](CHANGELOG.md), fix broken audit doc links, and add [`tests/metadata_sync.rs`](tests/metadata_sync.rs) checking manifest/LLM sync, spec requirement test names, and relative Markdown links. |
| T-81 | Done (0.26.0) | S | Bumped versions in [`Cargo.toml`](Cargo.toml), touched `crates/*/Cargo.toml`, [`llms.json`](llms.json), and [`CHANGELOG.md`](CHANGELOG.md), ran `bin/semver` and the live Postgres/MySQL/MSSQL/Redis/S3 `--ignored` suites, and published `0.26.0` (retiring `RUSTSEC-2026-0620` remains open once upstream releases land). |

## Worldwide production readiness

Review of 0.20.1 on 18 November 2026. T-60 is done (`0.26.0`).
Each uses an existing Axa interface or maintainer tool.

| Id | Status | Effort | Work and acceptance criteria |
|---|---|---|---|
| T-55 | Done (0.21.0) | S | Complete the Unicode `Bidi_Control` set in the filename cleaner shared by uploads and downloads. The FMT-6 regression checks every member in an Arabic filename and retains its letters, digits and extension. |
| T-56 | Implemented in CI | S | Run the three service-backed tests for shared rate limits (RAT-17 and RAT-18) against disposable Postgres and Redis. The dedicated step enables both features and runs the tests serially because they reset shared state. |
| T-57 | Implemented | S | The MYQ-5 integration test checks the actual session offsets on two pools, enqueues at `+05:45`, and reads and claims at `-03:30`. The worker sees the exact UTC due time including microseconds, completes the due job and leaves the future job queued. |
| T-58 | Implemented in CI | M | Against a disposable S3-compatible endpoint, run the STO-3 round trip with a unique prefix. PUT through a presigned URL, read the bytes through Axa, then GET through a presigned URL and compare bytes. Clean up the objects and run in a CI job with an isolated bucket and test credentials. |
| T-59 | Implemented | S | Run `bin/test-benchmarks` against `benchmarks/Cargo.toml`. Accept a report only if middleware, primitives and SQLite produced measurements. Record the revision, Rust version, host and optional database backends. An empty stream or failed runner must exit nonzero and preserve the previous report. |
| T-60 | Done (0.26.0) | M | Upgraded `toasty`/`toasty-core` to `0.12` (bumping `axa-postgres-toasty` and `axa-mysql-toasty` to `0.4.0`), unlocking `sqlx` `0.9.1` and `libsqlite3-sys` `0.40.0` (`axa-sqlite-diesel` updated to `0.40`). Removed the `RUSTSEC-2026-0459` exception from [`.cargo/audit.toml`](.cargo/audit.toml) and [`deny.toml`](deny.toml), updated crate READMEs and spec notes, verified all SQLite suites plus `cargo audit` and `cargo deny --all-features check advisories`, and shipped `axa-sqlite-sqlx`, `axa-sqlite-seaorm`, and `axa-sqlite-diesel` `0.1.0` with `axa`'s `sqlite-*` features in `0.26.0`. |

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

Lower-rated ideas, each on its project's page: a read-replica pool, an SSE helper, an `Accept-Language` helper, CSP script hashes, in-process TLS,
Unix sockets, a version header, a capped blocking pool for password hashing, operator traffic
blocks, and continuing an incoming `traceparent`.
