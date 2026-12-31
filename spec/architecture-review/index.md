# Architectural review and advisory

An assessment of the `axa` workspace (42 crates, post-0.33.0) across five axes:
architecture and module boundaries, integration seams, usability and operator
ergonomics, scalability and tail-latency engineering, and refactoring for sustained
quality. Every recommendation is tested against the principles in
[section 3 of the specification](../index.md#3-principles) (P-1 to P-10): no framework
magic, visible SQL and middleware, fail-closed production defaults, and zero
unapproved dependencies.

---

## 1. Current state and core strengths

Axa's strongest architectural asset is **discipline around boundaries**:

- **Zero-framework clarity (P-1).** Every crate returns plain Axum types (`Router`,
  `Response`, `FromRequestParts`), plain database pools (`PgPool`, `DatabaseConnection`,
  `DeadPool`, `toasty::Db`), and plain Tokio tasks (`JoinHandle`, `watch::Receiver`). An
  auditor can trace a request from `main.rs` to SQL without following macros or
  dependency-injection graphs.
- **Defence in depth at the database boundary (P-7, P-9).** Both
  `axa-transactional-outbox` and `axa-audit-log` enforce append-only guarantees inside
  Postgres with `BEFORE UPDATE OR DELETE` triggers and commit in the caller's own
  transaction. All four Postgres adapters verify row-level security, support
  transaction-local `SET LOCAL ROLE` + `set_config`, retire connections on stale plans,
  and serialize migrations without holding snapshots across `CREATE INDEX CONCURRENTLY`.
- **Verification culture (Section 5).** Spec requirements carry explicit IDs mapped to
  concrete test names (`tests/metadata_sync.rs`), arithmetic overflows are denied at
  compile time (`spec/rust-checked-arithmetic`), `cargo semver-checks` guards public
  APIs across all 42 crates, and targeted `cargo mutants` + `proptest` + LibFuzzer
  suites exercise security boundaries.

---

## 2. Assessment and concrete advice by axis

### 2.1 Architecture and module boundaries

1. **Deduplicate pure job-queue logic without hiding SQL (`T-219`).**
   `axa-postgres-job-queue`, `axa-mysql-job-queue`, and `axa-sqlite-job-queue` together
   span ~6,500 lines and repeat pure non-SQL logic three times: `Code` validation,
   exponential backoff and jitter, cron/interval advancement, heartbeat give-up
   deadlines, and worker supervision loops. Recent audit fixes (`WRK-12`, `WRK-21`,
   `WRK-45`, `WRK-47`) had to be applied and mutation-tested three times.
   - **Advice:** Extract a zero-SQL `axa-job-queue-core` crate holding pure state
     machines and validation types while keeping every SQL statement literal inside each
     engine crate. Never introduce a cross-database SQL trait (P-1).
2. **Retire `ring` from `axa-keycloak-auth` (`T-218`, `SRV-24`).**
   `axa-oidc-auth` uses `jsonwebtoken` 12 on `aws-lc-rs`, while `axa-keycloak-auth`
   still pulls `axum-keycloak-auth` -> `jsonwebtoken` 9 -> `ring`, duplicating a second
   cryptographic assembly stack in services that enable `keycloak`.
   - **Shipped:** Cross-crate auth parity conformance (`tests/auth_parity.rs`, `KCK-25`)
     now verifies identical status codes, `WWW-Authenticate`, RFC 9457 bodies, segment
     prefix boundaries, destructive POST trailing-slash guards, obligations, `Tenant`,
     and `refuse_suspended` across `axa-paseto-auth` (+ `axa-oidc-auth`) and
     `axa-keycloak-auth`.
   - **Advice:** Plan a minor release of `axa-keycloak-auth` that replaces
     `axum-keycloak-auth` with the lean discovery + `jsonwebtoken` 12 (`aws-lc-rs`)
     engine while preserving `KCK-9` standalone independence, eliminating `ring` from
     Keycloak builds.
3. **Compile-time critical path and feature hygiene (`T-229`, shipped).**
   Heavy C/crypto builds (`aws-lc-sys`, `ring`, `zstd-sys`, `libsqlite3-sys`) dominate
   cold builds. Keeping `zstd` opt-in was the right call; `metadata_sync` now enforces
   that `default = []` and non-network features (`paseto`, `audit-log`, `postgres-sqlx`,
   `queue`, `outbox`) never pull `reqwest` or `key-fetch` transitively.
4. **Database adapter symmetry (`T-230`, `DB-12`, shipped).**
   All four Postgres adapters (`sqlx`, `seaorm`, `diesel`, `toasty`) share
   `begin_with` / `set_local`, `begin_with_role` / `set_local_with_role`,
   `verify_transaction_locals`, `row_security`, `row_security_for_role`, stale-plan
   retirement, and snapshot-free advisory migration locks, enforced at compile time and
   behaviorally by `tests/postgres_parity.rs`.

### 2.2 Integration seams

1. **Unified PASETO + OIDC authentication (`PST-20`, `OIDC-1`–`OIDC-5`).**
   `axa-paseto-auth::Guard::with_verifier` lets a service verify both PASETO and OIDC
   JWTs under one middleware, one ABAC policy, one `Tenant` extractor, and one
   `refuse_suspended` layer. Re-exporting `authentication_verifier` from
   `axa-paseto-auth` and `jsonwebtoken` from `axa-oidc-auth` removes duplicate version
   pins in service manifests.
2. **Same-transaction business write + audit chain + outbox witness (`T-223`, `ADL-5`).**
   Because `AuditLog::append` and `axa::outbox::write` both accept `&mut Transaction`
   (P-9), a service can commit a domain mutation, its hash-chained + MAC-keyed audit
   entry, and an external-witness `ChainHead` outbox event atomically in one Postgres
   transaction, then run periodic `O(delta)` `AuditLog::verify_since` checks against the
   witnessed checkpoint (`tests/audit_outbox.rs`).
3. **Explicit-pool multi-database composition (`T-115`, `TSK-5`, `TST-13`).**
   Carrying `<D = Db>` across `AppContext<D>`, `TestApp<D>`, `Task<D>`, `Tasks<D>`,
   `BackgroundWorker<A, D>`, `Queue::register_for`, and `axa_test::*_for` removes the
   last global-feature singleton friction when a workspace enables two database drivers.
4. **Subcrate error preservation (`ERR-24`).**
   `From<SecretError>`, `From<AuditError>` (preserving `503 Retry-After` via
   `Error::Sqlx`), `From<OidcError>`, and `From<KeyLoadError>` let handlers use `?`
   without leaking internal error details or losing transient `503` semantics.

### 2.3 Usability and operator ergonomics

1. **Unified preflight `service check` (`CLI-21`, `T-225`, `T-231`, `T-235`, shipped).**
   Every secret-bearing auth and I/O subcrate (`OidcSettings`, `KeySetSource`,
   `MacKeyRing`, `axa-mail::Mailer`, `axa-opentelemetry::Config`,
   `axa-redis-cache::CacheConfig`, and `axa-storage-with-apache-arrow-and-aws::Storage`)
   exposes `redacted_settings`, enforced by `tests/metadata_sync.rs`, and plugs directly
   into `axa::cli::check_with_extra` / `check_report_with_extra` before opening any
   network socket.
2. **Reference enterprise multi-tenant blueprint (`T-224`).**
   `examples/multi-tenant` now demonstrates PASETO + optional OIDC `Guard::with_verifier`,
   per-tenant rate limiting, `require_row_security` (including statement-mode pooler
   detection), and same-transaction per-tenant `AuditLog` chaining verified in live
   Postgres tests.
3. **Boot-time pooler safety (`SQX-17`, `SOR-9`, `DSL-11`, `TOA-9`, `T-222`).**
   Multi-tenant Postgres services deployed behind PgBouncer or Odyssey in
   `pool_mode = statement` silently lose `set_config('app.tenant', ..., true)` between
   statements. `verify_transaction_locals` (invoked automatically by `row_security` and
   `row_security_for_role` across all four Postgres adapters) proves in one
   `BEGIN ... ROLLBACK` probe that transaction-local GUCs survive across round-trips and
   clear on transaction end, refusing to boot behind a statement-mode pooler.

### 2.4 Scalability and tail-latency engineering

1. **Non-blocking OIDC JWKS verification and proactive refresh (`OIDC-4`, `OIDC-5`, `T-226`).**
   Pre-decoded `PreparedJwks` behind `std::sync::RwLock` plus a separate coalescing
   `refresh_lock` eliminates head-of-line blocking during unknown-`kid` refetches.
   `OidcVerifier::spawn_refresh` honors `Cache-Control: max-age` (clamped between
   cooldown and 24 hours) so routine upstream key rotations warm the cache before the
   first request carrying the new `kid` arrives.
2. **Constant-memory, `O(delta)` audit verification (`ADL-4`, `ADL-5`).**
   Keyset pagination (`VERIFY_PAGE_SIZE = 1024`) keeps `verify_scope` and `verify_since`
   in bounded memory on million-row audit tables while `verify_since` checks only new
   entries since the last external witness checkpoint.
3. **Live connection and DB pool saturation observability (`SRV-26`, `PRM-4`, `T-233`, shipped).**
   `axa::server::connection_stats()` exposes lock-free atomic gauges (`open`,
   `limit_waits`), and `axa-prometheus-metrics` provides pull-based
   `ConnectionMetrics` and `PoolMetrics` collectors wired in one line via
   `axa::server::register_prometheus_metrics` and `axa::db::register_prometheus_metrics`
   without wrapping pool handles (P-1) or spawning background pollers.
4. **Next scalability horizons (gated on P-2 where new APIs appear):**
   - **Multi-tenant fair claiming (`T-220`):** Prevent one tenant queueing 100k jobs or
     outbox events from starving other tenants via opt-in per-tenant round-robin or
     least-recently-claimed selection.
   - **Queue admission backpressure (`T-221`):** Optional `max_queued` /
     `max_queued_per_tenant` checks returning typed `QueueFull` -> `503 Retry-After`.
   - **Audit log batching and retention archiving (`T-232`):** Evaluate signed
     partition-archive handoff (`ChainHead` handover across Postgres monthly range
     partitions) once a second service runs multi-year audit logs past 50M rows.
   - **Queue, outbox, and idempotency Prometheus collectors (`T-236`, `T-237`, `T-238`):**
     Extend the pull-based `Collector` pattern to expose job-queue pending/running/dead
     depth, outbox owed/oldest-age lag, and idempotency hit/miss/in-progress counters
     with zero background threads.
   - **Outbound HTTP client DNS/pool observability (`T-239`) and startup summary
     diagnostics (`T-240`):** Expose SSRF-blocked/redirect-blocked counts from
     `axa-http-client` and an opt-in structured startup summary line listing active
     features, listen addresses, and probe paths.

### 2.5 Refactoring and quality assurance

1. **Checked-arithmetic rule completion (`T-227`).**
   Record `ARI-15` in `spec/rust-checked-arithmetic/index.md` for `Queue::limit`'s
   `1..=Semaphore::MAX_PERMITS` cap (or introduce `try_limit`).
2. **Continuous fuzz-corpus regression replay (`T-234`, shipped).**
   Committed seed corpora under `fuzz/seeds/*` (including `oidc_token` and
   `audit_canonical`, plus any local `fuzz/corpus/*` generated by `make fuzz`) now
   replay deterministically on stable Rust inside `tests/fuzz_corpus_replay.rs` on
   every CI run.
3. **Cross-crate config redaction contract (`T-235`, shipped).**
   `tests/metadata_sync.rs` enforces `pub fn redacted_settings` across all seven
   secret-bearing auth and I/O subcrates alongside their unit tests asserting secrets
   never appear in `Debug` or `redacted_settings`.

---

## 3. What NOT to add (guardrails from P-1 to P-10)

An architecture review is equally valuable for what it declines:

- **No unified `Database` trait or ORM abstraction.** Keeping `sqlx`, `SeaORM`,
  `Diesel`, and `Toasty` concrete preserves compile-time query checking, driver-native
  transactions, and readable SQL (P-1).
- **No implicit lifecycle hooks, route macros, or DI containers.** `main.rs` remains
  plain Rust wiring `AppContext`, `AppRoutes`, `middleware::apply`, and `server::serve`.
- **No automatic HTTP/2 multiplexing inside `axa::server`.** `server.rs` intentionally
  speaks HTTP/1.1 with strict per-phase header-read, keep-alive, and send-stall timers;
  a reverse proxy or load balancer terminates HTTP/2 and HTTP/3 in front (`SRV-23`).
- **No silent best-effort fallbacks in production.** Missing `DB_URL`, insecure
  production TLS, statement-mode poolers, empty PASETO key sets, or unverified emails
  always fail closed (P-3).
