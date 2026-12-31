# Plan: what Axa adds next

This plan comes from studying twelve open-source Rust web projects from their source, eight
services on Axum and four other frameworks. Each study is in [`spec/compare/`](spec/compare/index.md),
and the work is in [`tasks.md`](tasks.md). It was written on 10 November 2026. The
newest section is first.

## Architecture, integration, usability, and scalability assessment, 30 December 2026

After shipping 0.33.0 (42 published workspace crates, including `axa-oidc-auth` and
`axa-audit-log`, multi-verifier `Guard`, PASETO key rotation polling, and per-transaction
`SET LOCAL ROLE`), a full-workspace assessment examined architecture, integration seams,
service usability, high-concurrency scalability, and refactoring opportunities against
principles P-1 to P-10.

### Immediate improvements shipped on `main` (post-0.33.0, semver-compatible)

See [`spec/architecture-review/index.md`](spec/architecture-review/index.md) for the
full five-axis assessment (architecture, integration, usability, scalability, and
refactoring).

1. **Scalability & DoS resilience in `axa-oidc-auth` (OIDC-4, OIDC-5, T-226).** Replaced
   the single `tokio::sync::Mutex` around `JwkSet` (which held an exclusive async lock
   across up to 10 seconds of outbound HTTP discovery/JWKS I/O whenever an
   unauthenticated request carried an unknown `kid`, and re-parsed
   `DecodingKey::from_jwk` on every request) with pre-decoded `PreparedJwks` behind a
   non-blocking `std::sync::RwLock` plus a separate coalescing `refresh_lock` mutex.
   Added `Cache-Control: max-age` parsing (`jwks_max_age`) and proactive
   shutdown-aware `OidcVerifier::spawn_refresh`, plus `pub use jsonwebtoken`.
2. **Constant-memory streaming, `O(delta)` incremental verification, atomic DDL, and
   outbox witness composition in `axa-audit-log` (ADL-3 to ADL-5, T-223).** Wrapped
   `AuditLog::setup` in one transaction serialized by `pg_advisory_xact_lock` with
   `SET search_path = pg_catalog` and `CREATE OR REPLACE TRIGGER`, converted
   `verify_scope` from unbounded `fetch_all` to bounded keyset pagination (`O(1)`
   memory), added `verify_since`, and added the live `AuditLog` + `Outbox` witness
   checkpoint integration test (`tests/audit_outbox.rs`).
3. **Statement-mode connection pooler detection across all four Postgres adapters
   (SQX-17, SOR-9, DSL-11, TOA-9, DB-9, T-222).** Added `verify_transaction_locals`
   (invoked automatically by `row_security` and `row_security_for_role` across `sqlx`,
   `seaorm`, `diesel`, and `toasty`, and exposed on `axa::db`), proving in one
   `BEGIN ... ROLLBACK` probe that `set_config(..., true)` survives across round-trips
   and clears on transaction end, with a live TCP statement-mode proxy test.
4. **Fail-closed PASETO key-set loading, re-exports, and cross-crate auth parity
   (PST-21, KCK-25, T-218 part 1).** `load_verifier` and `spawn_key_refresh` reject
   zero-key payloads when `!allow_empty_keys` and reject URL fragments;
   `axa-paseto-auth` re-exports `authentication_verifier`; `tests/auth_parity.rs`
   enforces identical security contracts across `axa-paseto-auth` (+ `axa-oidc-auth`)
   and `axa-keycloak-auth`.
5. **Complete explicit-pool lifecycle (T-115, TSK-5, TST-13), subcrate error mappings
   (ERR-24), unified `service check` (CLI-21, T-225), connection saturation gauges
   (SRV-26), and upgraded `examples/multi-tenant` (T-224).** Carried `<D = Db>` across
   all boot/task/worker/queue/test helpers; added `From<{Secret,Audit,Oidc,KeyLoad}Error>`
   on `axa::Error`; added `cli::check_with_extra` / `check_report_with_extra` +
   `redacted_settings` on `OidcSettings`, `KeySetSource`, and `MacKeyRing`; added
   `server::connection_stats()`; and upgraded `examples/multi-tenant` to showcase
   PASETO + optional OIDC `Guard::with_verifier` and per-tenant same-transaction
   `AuditLog` chaining.
6. **Specification, CI stability, and fuzz/benchmark assurance.** Renumbered
   `axa-audit-log` requirements to `ADL-1`–`ADL-5`, enforced requirement-ID uniqueness
   in `tests/metadata_sync.rs`, widened sub-second idempotency lease test windows above
   `IDM-18`'s `lease / 2` CI noise floor, added LibFuzzer targets `oidc_token` and
   `audit_canonical`, and added Criterion benchmarks for `audit_log`.

### Next major improvements (`T-218` to `T-240` in `tasks.md`)

1. **Architecture & deduplication without hiding SQL (T-218 part 2, T-219).**
   - Extract zero-SQL `axa-job-queue-core` shared across Postgres, MySQL, and SQLite
     queues while keeping every SQL statement literal in each engine crate (P-1).
   - Migrate `axa-keycloak-auth` from `axum-keycloak-auth` / `jsonwebtoken` 9 (`ring`)
     onto `jsonwebtoken` 12 (`aws-lc-rs`) in a planned minor release (`SRV-24`).
   - Shipped: feature-hygiene & redaction contract check (`T-229`, `T-235`), Postgres
     four-adapter parity suite (`T-230`, `DB-12`), and stable-Rust committed fuzz-corpus
     replay (`T-234`).
2. **Scalability & observability (T-220, T-221, T-232, T-236 to T-239).**
   - Shipped: pull-based `ConnectionMetrics` & `PoolMetrics` in `axa-prometheus-metrics`
     with one-line `axa::server::register_prometheus_metrics` and
     `axa::db::{pool_snapshot, register_prometheus_metrics}` (`PRM-4`, `T-233`).
   - Next: per-tenant fair job claiming and outbox scheduling (`T-220`, gated on P-2),
     bounded queue admission (`max_queued` / `max_queued_per_tenant` -> `503 Retry-After`,
     `T-221`), partitioned audit-log archive handoff (`T-232`), and Prometheus
     collectors/counters for job queue depth (`T-236`), outbox lag (`T-237`),
     idempotency hits + sweep (`T-238`), and outbound SSRF refusals (`T-239`).
3. **Usability & quality assurance (T-227, T-228, T-240).**
   - Shipped: `redacted_settings` across all seven auth and I/O subcrates (`T-225`,
     `T-231`, `CLI-21`).
   - Next: record `ARI-15` for `Queue::limit` (`T-227`), evaluate structured Keycloak
     `organization` claim extraction (`T-228`), and add an opt-in structured startup
     summary log helper (`T-240`).

## After the audit, 24 December 2026

The 22 December audit read the whole workspace. All its findings are fixed but one, which is
upstream. Two of its lessons shape what comes next:

1. **Test what happens after a failure.** Work was lost where a database was busy, a request
   was dropped, or a callback failed, and coverage is thinnest on those same branches (T-159).
2. **Carry a fix to every sibling crate.** Several faults had been answered in one database's
   crate and not in the next. DB-11 and the `dangerously_recreate` rows now say one thing for
   all of them.

What is open is in [the tasks](tasks.md#audit-of-22-december-2026), in priority order.

## Middleware lessons from Roadmaps, 14 December 2026

The [Roadmaps study](spec/lessons/roadmaps/index.md) follows a private editor and
a public reader sharing one database. Its most useful test asks whether the handler
ran as well as what status came back. A write can already have happened by the time
a client sees a refusal.

1. **Check the request boundary first (T-144 to T-146).** Two custom methods on
   one Axa route produced two distinct warnings. Use one display name for unknown
   methods in spans and warnings, retaining the original method for the handler.
   A declared 1,001-byte body reached a non-reading handler with a 1,000-byte limit.
   Pin down when the limit applies before changing it. Check panic output from the
   whole process too. The default hook wrote the marker to stderr while the Axa
   event omitted it.
2. **Make the examples prove their policy (T-147 and T-148).** Compare the
   multi-tenant example's mounted operations with an independent access table.
   Check the owner's data after a refused write. Show where a private read gets
   `no-store` and how a public response earns its cache headers. MID-21 covers responses setting
   a cookie unless the handler chose its own caching. MID-22 marks headers sensitive.
   A request carrying credentials alone gets no such cache directive.
3. **Show what a service must decide (T-149 and T-150).** A one-time secret needs
   a durable record of issuance and a retry that omits the secret. An application
   validating a collection needs a budget for reporting field errors. Both choices
   belong with the operation.

All seven tasks, T-144 to T-150, were done by 18 December 2026 and are unreleased. A review
that day added [T-151 to T-157](tasks.md#review-of-18-december-2026): a fault in the MySQL queue and two CI
steps that missed what they were for, all fixed, and four questions for the owner.

Start with evidence against the existing contracts. The method display change needs
a P-2 decision and a note for operators who search logs by custom verb. Keep stricter
browser rules local to session routes. No new dependency or public configuration
field is proposed. See [the acceptance criteria](tasks.md#middleware-lessons-from-roadmaps-14-december-2026).

## Regulated production readiness, 10 December 2026

A [review](spec/regulated-services/index.md) asked what a service in a hospital, a clinic,
or a public body needs from Axa before an assessor lets it go live, and what a newcomer in
such a team meets first. Axa's controls were already specified and tested. What was missing
was the way in, and the evidence gathered where an assessor looks.

The review's main finding was not about a control. The quick start did not compile, and
nothing built it. So the first change makes the tutorial a view of an example that CI
tests, with a test that fails when they differ. The other pages under `docs/` had the same
fault, and worse: 3 of the 33 listings in `docs/examples` compiled. They are corrected
against the code, once, by hand. The second is a guide,
[Axa in regulated services](help/regulated-services/index.md), that lists each control
with the requirement to cite and what stays with the service, gives hazards for a hazard
log, and says what Axa does not do. It claims no compliance, and a test keeps its
citations in the specification.

What is done changes documentation, tests, and one HTML page, under the evidence case of
P-2. What is open is ordered by what blocks adoption, after one task that needs no decision:
building the listings under `docs/` in CI (T-141), so that they cannot go stale again.

1. **A support window** (T-134). A validated system cannot take a breaking minor to get a
   security fix. Decided on 10 December 2026: none before 1.0, stated plainly where a
   service will read it, and looked at again when 1.0 is near.
2. **A bill of materials and a traceable release** (T-132, T-133). Procurement asks for
   both, and both are done: `bin/sbom` with a release workflow, and `bin/publish` in the
   repository. Publishing from CI and signing tags remain the owner's decisions.
3. **Capabilities that wait for a consumer** (T-135 to T-138): the API viewer without a
   CDN, a FIPS build, a boot refusal an operator can read, and assurance documents in the
   template.
4. **Reach and review** (T-139, T-140): Axa on the organisation's site, and the guide read
   by someone who holds the standards' texts.

**After the 0.26.1 release, the same day.** The work that needed no decision was done,
and went out in 0.27.0 on 14 December:

- Every Rust listing under `docs/` and `help/` that can stand alone is compiled in CI
  by `bin/docs-listings` (T-141), and a first pass over the guides fixed two errors.
- A [tutorial](docs/tutorial/index.md) reads through the to-do example on Postgres,
  held to the example by a test (T-142), and a test holds the configuration page to
  the settings the code reports (T-143).
- `axa::cli::exit_code` writes a refused start as one plain line (T-137). The quick
  start and the template use it too.
- [A FIPS 140 build](help/fips-140/index.md) is written down from the libraries'
  sources, and says that only outbound TLS would be inside the module (T-136). Builds
  by hand on macOS and Linux kept the FIPS provider and the post-quantum hybrid.
- Serving the OpenAPI document alone, for a network with no CDN, is documented (T-135).

On 12 December the owner decided T-122, T-125, and T-133: `mssql` 4 and
`authentication-verifier` 0.10 are taken, the old Postgres 18 volume is gone, and a
release is published from CI with trusted publishing under a signed tag.

0.27.0 was the first release made that way. What is left needs someone outside: a consumer for
the rest of T-135, T-136, and T-138, the organisation's site (T-139), and a reader who
holds the standards' texts (T-140).

The acceptance criteria are in
[tasks T-126 to T-143](tasks.md#regulated-production-readiness-10-december-2026).

## Production readiness review, 18 November 2026

Stages 1 to 3 and the tenant work below describe the original plan. The releases through
0.20.1 shipped T-1 to T-53, and 0.24.2 shipped SQL Server (T-54) as `axa-mssql`.

For services deployed across regions, the next priority is verifying contracts that already
ship. The filename review found a missing Unicode directional control in a helper shared
by uploads and downloads (FMT-6, T-55). The review also found that the CI job started
Postgres and Redis but skipped the tests that prove replicas share a rate limit. T-56
adds those tests to the job. T-57 exercises the MySQL queue with a producer at
`+05:45` and a worker at `-03:30`, including the microseconds on a delayed job.

One release decision remains, and the other two items are done:

1. **SQLite releases.** The 0.20.1 tree records an exception for the SQLite library in
   the lockfile. Before publishing the held adapters, resolve a fixed version across the
   workspace and verify the database crates with both advisory exceptions removed.
   See the [audit configuration](.cargo/audit.toml).
2. **S3 transfers.** Done as T-58. A signed URL can look right even if the endpoint
   rejects it, so CI starts a disposable RustFS endpoint. A client writes through a
   signed `PUT`, Axa reads the object under its prefix, and a signed `GET` returns the
   replaced bytes, before the test removes the objects.
3. **Performance evidence.** Done as T-59. `bin/test-benchmarks` runs the standalone package
   and keeps the last successful report when a run fails or is incomplete. The
   [report](docs/benchmarks/index.md) gives the middleware timings and the machine and
   build that produced them. The first run had found that criterion-table rejects an
   ungrouped benchmark id, which was why the earlier report was empty.

Acceptance criteria are in [tasks T-55 to T-60](tasks.md#worldwide-production-readiness).
The [verification gaps](spec/index.md#verification-gaps) record what the present tests cover.

## What the studies found

`axa` is already ahead of every project studied in several places: RFC 9457 problems that
send no internal text, client addresses trusted only from named proxies, three health
probes, timeouts per route, idempotency keys that fingerprint the request, an outbox that
keeps a record, audited cancel and retry of jobs, signed cursors, OpenAPI drift checks, and
production refusing unsafe settings. Most of the projects get at least one of these wrong:
Kanidm and Rocket trust a forged forwarding header, Relay and Poem send error text to clients,
Poem's CSRF key defaults to zeros, Svix opens CORS to every origin, and Atuin's login says
which usernames exist. Each page has a "should not copy" section, and those are as useful as
the gaps.

The gaps fall into a few groups. The most important are not new features but holes in what
`axa` already claims to do:

- **A `401` without `WWW-Authenticate`.** Neither auth crate sends one, which RFC 9110
  requires.
- **Readiness during shutdown.** `/_health/ready` stays `200` after `SIGTERM`, so a draining
  pod keeps getting traffic.
- **A body limit with a gap.** `DefaultBodyLimit` binds the extractors only, so a handler
  that reads `Body` itself is not limited, and a compressed body is not limited at all
  because `axa` does not decompress requests.
- **Database outages answer `500`.** A pool with no free connection, a closed connection, or
  a read-only database is the service's own trouble, and `503` with `Retry-After` is the
  honest answer.

Beyond those, the same few capabilities came up again and again, in projects that share
nothing else:

| Capability | Projects that point to it |
|---|---|
| An outbound HTTP client that refuses private and metadata addresses | Svix, Windmill, tuwunel |
| Signing and verifying webhooks | Svix, Windmill, Loco |
| Request metrics by route template | Atuin, Poem, Sentry Relay |
| A database per test in `axa-test` | crates.io, Loco, Windmill |
| Bounded multipart uploads, spooled to disk | actix-web, Poem, Rocket |
| A guard against cross-site writes, from `Sec-Fetch-Site` and `Origin` | Topcoat, Windmill, actix-web |
| A shutdown signal a long-lived stream can wait on | actix-web, Rocket, tuwunel |
| More security headers: `Permissions-Policy`, COOP, CORP, and `no-store` | Kanidm, Rocket |
| A mail crate with SMTP, file, and memory transports | Loco, Topcoat, crates.io |
| Rate limits shared across replicas | crates.io, actix-web |

## How the plan is ordered

Every item is held to the principles in [`spec/index.md`](spec/index.md), and three of them
decide the order:

- **P-1, library not framework.** Nothing here adds a hook, a macro, or a configuration file.
  Each item is a function, a type, or a layer a service calls or adds itself.
- **P-2, two consumers first, or one with a safety case.** An item that fixes a hole in what
  `axa` already promises has its case already. A new capability waits until two services
  ask, or one has a safety case, and the tasks say which is which.
- **P-6, new dependencies are raised first.** Each item that needs one names it, and waits
  for a yes.

So the plan has three stages.

### Stage 1: close the holes, with no new dependency

**Done in Axa 0.11.0**, with the spec ids in [`tasks.md`](tasks.md).

These make what `axa` already does correct, so they need no new consumer. Most are small,
and several are breaking, so they belong in 0.11 with the other breaking changes on main:

1. `WWW-Authenticate` on every `401` from both auth crates.
2. Readiness answers `503` once shutdown begins, and a shutdown signal that handlers, and
   streams most of all, can wait on.
3. A body limit that binds a streamed `Body` too, with `RequestBodyLimitLayer`.
4. `503` with `Retry-After` for a pool timeout, a closed connection, and a read-only
   database, across all four database crates.
5. `Permissions-Policy`, `cross-origin-opener-policy`, and `cross-origin-resource-policy`
   in the standard security headers, each overridable as the existing ones are.
6. `no-store` on responses setting a cookie unless the handler chose its own caching.
   Compression skips responses setting a cookie or carrying `no-store` (MID-21).
7. Credential headers marked sensitive in the standard stack, so no layer logs them.
8. Request metrics by route template in `axa-prometheus-metrics`, with one `unmatched` label
   for requests that match no route. It needs nothing new, and without it the crate measures
   nothing.

### Stage 2: capabilities with a clear safety case

These are new, but each closes a hazard that a service otherwise meets alone and usually gets
wrong. Several need a new dependency, which is raised first:

1. **An outbound HTTP client that refuses private addresses** after DNS lookup and on every
   redirect, and connects only to the addresses it checked. Three projects built one, and
   two rank server-side request forgery among their top threats. New crate, `axa-http-client`,
   over `reqwest`.
2. **Webhook signing and verifying** to the Standard Webhooks scheme, with a timestamp window
   and constant-time comparison. New crate, `axa-webhooks`, over `hmac` and `sha2`.
3. **A cross-site write guard** from `Sec-Fetch-Site`, falling back to `Origin`, that lets
   non-browser clients through and has a per-route opt-out for signed webhooks. No new
   dependency.
4. **Bounded multipart uploads**: limits on total size, memory, parts, and each field,
   spooled to a temporary file, with a cleaned file name and a safe `Content-Disposition`
   for downloads.
5. **A database per test in `axa-test`**: a schema per test from a template migrated once,
   so database tests run in parallel.
6. **Per-connection settings** in the database crates: `statement_timeout`,
   `application_name`, and an optional read-only mode, plus recovery from the stale
   prepared statements a migration leaves behind.
7. **Readiness that waits for migrations**: with migrations still pending, a new pod is not
   ready and its workers wait.
8. **Request body decompression** with the limit counted on decoded bytes.
9. **A public settings reader**, so a service's own variables get the same production
   refusals and redaction as `axa`'s, and secrets read from `_FILE` paths.
10. **Field paths in JSON body errors**, as a JSON Pointer that quotes nothing sent.

### Stage 3: wait for two consumers

Each of these is useful, and each is the kind of thing P-2 exists to hold back until services
ask: a mail crate, object storage, rate limits shared through Postgres or Redis, waking the
Postgres queue with `LISTEN` and `NOTIFY`, deduplicated enqueue, cron schedules, retry jitter
and `Retry-After` in the queues, an internal listener for health and metrics, a static
credential guard for operator routes, opaque API tokens, a session deadline from sign-in, a
tri-state `Patch<T>`, a form context for Tera pages, a `health` command for images with no
`curl`, Tokio runtime metrics, PROXY protocol, an OpenAPI conformance check in tests, and
captured logs and mail in `axa-test`.

## Multi-tenancy

A [later study](spec/tenancy/index.md), from 13 November 2026, looked at what a service
that many tenants share needs from Axa, against Rails' `acts_as_tenant`, Loco, Tenancy for
Laravel, Windmill, Postgres row-level security as it is used in practice, and AWS's SaaS
isolation guidance. Axa already has most of the pieces: a token's `attrs` can carry the
tenant, a rate limit and an idempotency key can be keyed on it, and Postgres can enforce
it. What is missing is the glue, which every service now writes by hand, and the checks
that the glue cannot quietly fail.

So the tenancy work comes in two parts:

1. **Keep tenants apart**, with a safety case under P-2: a `Tenant` extractor that reads
   only the verified token (T-43), a transaction that sets the tenant for row-level
   security (T-44), a boot check that the policies can apply to the role the service runs
   as (T-45), isolation helpers in `axa-test` (T-46), and a cache scoped to a tenant
   (T-47). [`examples/multi-tenant`](examples/multi-tenant/README.md) does each of the
   first three by hand today, and is the first consumer.
2. **Wait for two consumers**: a tenant on a job and on an outbox event, a limit per
   tenant, a cursor bound to its tenant, a tenant on the request span, and refusing a
   suspended tenant (T-48 to T-53).

It leaves out a tenant from a header or a host alone, scoping every query by default, a
schema or database made per tenant at run time, and a tenant label on metrics. The study
gives the reasons.

## What the plan leaves out

The studies agree on what not to take. `axa` keeps no route macros, attribute macros, or
routes derived from modules (Rocket, Poem, Topcoat, crates.io). It keeps no lifecycle hooks,
initializers, fairings, or configuration files with profiles (Loco, Rocket). It runs its own
queues on the database, not on Redis or RabbitMQ (Svix, Loco). It does not own the server or
TLS (actix-web, Rocket), and it does not trust forwarding headers from anyone (Kanidm, Rocket,
Poem, actix-web). Each page gives its reasons.

## Risks

- Stage 1 changes defaults and status codes, so it is breaking, and services will see `503`
  where they saw `500`, and new headers. The changelog says so, as it does for the other
  0.11 changes.
- The outbound client and the webhook crate are security code. Each needs its own threat
  model in the spec, tests against real resolvers and redirects, and review before release.
- Some findings rest on one reading of another project's code. Where a page could not confirm
  a point, it says so, and a task built on such a point checks it first.
