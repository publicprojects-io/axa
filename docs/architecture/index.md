# Architecture Overview

This document explains the architectural principles and design of axa 0.33.0.

**Visual Diagrams**: See [architecture-diagram](../architecture-diagram/index.md) for the same structure as Mermaid diagrams, each with a description in words.

---

## Core Principles

### 1. Library, Not Framework

axa is a **library**. This means:

- Your `main.rs` stays ordinary Rust and ordinary Axum
- You call axa's functions, and `AppContext` is a plain struct passed as Axum state
- Every piece can be read, replaced, or left out
- No lifecycle hooks, no route macros, no code generation
- The control flow is visible from your code

The two lines below contrast a framework, which calls your code, with a library, which
your code calls.

```
Framework:     Framework -> Your code -> Behavior
                   (the framework decides when your code runs)

Library:       Your code -> axa functions -> Behavior
                   (your main.rs decides, and shows it)
```

---

### 2. Fail Closed

In production, axa **refuses to start** with unsafe or invalid configuration:

- Missing `DB_URL` in production, for a service with a database → boot fails
- `CORS_ALLOWED_ORIGINS=*` in production → boot fails
- Invalid `REQUEST_TIMEOUT_SECONDS=abc` → boot fails
- Database URL that does not demand TLS in production, unless the database is on this
  machine or `DB_ALLOW_INSECURE` is set → boot fails
- A setting axa once read under another name, such as `DATABASE_URL` → boot fails,
  naming the new one

The error names the variable. A misconfigured service does not start, rather than
starting with a default nobody chose. See [configuration](../configuration/index.md).

---

### 3. Audit-Friendly

Every request path is traceable. The sketch below shows a request passing from the
router to a handler to the database, with logging, middleware, and the query each
visible in the service's own code.

```
Request → Router → Handler → Database
     ↓           ↓          ↓
  Logging     Middleware  Query
     ↓           ↓          ↓
  All visible in your code
```

The middleware is one function, `middleware::apply`, whose layers are listed
[below](#middleware-stack-order). An auditor can read the entire path.

---

### 4. Generic Errors

Internal errors are **never** returned to clients. A handler returns the error with
`?`, axa logs it, and the caller gets a problem that says only that something failed:

<!-- listing: postgres-sqlx -->
```rust
use axa::postgres_sqlx::sqlx;
use axa::prelude::*;

async fn count_users(State(ctx): State<AppContext>) -> Result<Response> {
    // If the table is missing, the error text stays in the log.
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM users")
        .fetch_one(&ctx.db)
        .await?;
    format::json(serde_json::json!({ "users": count }))
}

// Client sees: {"type":"about:blank","title":"Internal Server Error","status":500,"code":"internal_server_error"}
// Client does NOT see: relation "users" does not exist
```

A violated constraint is the caller's to fix, so it answers `409` or `422`, and a
database that cannot serve for now answers `503`. Neither quotes the database's text.

---

### 5. Spec-First Development

axa has a **single source of truth**: the specification in
[`spec/index.md`](../../spec/index.md)

1. Each requirement has an ID (e.g., `CFG-1`, `RTE-1`)
2. Each requirement names its test
3. Code conforms to the spec, not the other way around
4. A behavior change requires: spec edit + code edit + test edit

A reviewer can go from a requirement to the test that holds it.

---

## Component Architecture

### Core Components

The core is the `axa` crate with no features on. Each module is one file in `src/`:

| Module | What it holds |
|--------|---------------|
| `routes` | `Routes`, a group of routes under a prefix, and `AppRoutes`, which turns groups into an `axum::Router` |
| `config` | `Config` and `Defaults`, read from the environment, and `Settings` for a service's own variables |
| `context` | `AppContext`: the environment, database handle, config, shared store, and health checks |
| `middleware` | The standard stack, applied by `apply`, and a route's own body limit |
| `error` | `Error` and `Result`, answered as RFC 9457 problems |
| `server` | Serving, connection limits, timeouts, and graceful shutdown on `SIGTERM` or Ctrl-C |
| `health` | `/_health/live`, `/_health/ready`, `/_health/startup`, and named checks |
| `logger` | Log setup: level, format, and filter |
| `format` | Response helpers: JSON, text, HTML, redirects, downloads |
| `extract` | `Json`, `Path`, `Query`, and `Form` extractors whose refusals are problems |
| `conditional` | `ETag` and `304 Not Modified` |
| `client` | The client's address, behind trusted proxies |
| `cli` | The command line: `start`, `db`, `task`, `check`, `health` |
| `task`, `worker` | One-off tasks, and background workers |
| `store` | A type-keyed store for values shared across handlers |
| `db` | Connecting the database a feature chose, and the row-level security check |
| `tls` | Installing the TLS provider |
| `operator` | A guard for operator routes, such as an admin page, that takes one static credential |
| `boot` | `TestApp`, which a service implements so its tests can boot it |
| `prelude` | The imports a handler needs |

`queue`, `upload`, `model`, and `validation` are modules of the core that a feature turns on.

---

### Optional Features (Subcrates)

The tree below groups the features by what they are for.

```
axa, with features
│
├── Databases, one makes AppContext::db its handle
│   ├── Postgres: postgres-sqlx, postgres-seaorm, postgres-diesel, postgres-toasty
│   ├── MySQL:    mysql-sqlx, mysql-seaorm, mysql-diesel, mysql-toasty
│   └── SQLite:   sqlite-sqlx, sqlite-seaorm, sqlite-diesel
├── SQL Server:        mssql, beside any database above, not AppContext::db
├── Jobs and events:   queue, outbox, outbox-encryption
├── Audit logging:     audit-log
├── Authentication:    paseto, paseto-key-fetch, oidc, keycloak, api-tokens, session
├── Requests in:       upload, idempotency, versioning, cursor-pagination,
│                      ratelimit, ratelimit-postgres, ratelimit-redis
├── Requests out:      http-client, webhooks, mail
├── Files:             storage
├── Pages:             tera, maud, minijinja
├── Caching:           redis
├── Observability:     tracing, opentelemetry, prometheus, prometheus-tokio
├── API documents:     openapi
└── Transport:         post-quantum-cryptography, zstd

axa-test, a dev-dependency, not a feature: request tests, a Postgres database per
test, tenant isolation checks, and PASETO test tokens
```

Each feature is:
- Optional, and off by default
- A separate crate re-exported under `axa::`, apart from `upload`, `zstd`, and
  `post-quantum-cryptography`, which change the core
- Usable independently or together

Two names remain for older services: `model`, which every database feature turns on, and
`problem`, which adds nothing. [Features](../features/index.md) describes each.

---

## Request Flow

### Incoming Request

A request passes through these steps, in order:

1. **Connection accepted.** `server` accepts the connection. `MAX_CONNECTIONS` limits
   how many are open at once, and more wait. A connection from a load balancer listed
   in `PROXY_PROTOCOL_FROM` must start with a PROXY protocol header naming the client.
2. **Headers read.** The client has `HTTP_REQUEST_HEADER_READ_TIMEOUT_SECONDS` to send
   them. An idle connection is kept for `KEEP_ALIVE_TIMEOUT_SECONDS`.
3. **Request id assigned.** The caller's `x-request-id` once cleaned, or a new UUID
   version 4. It is on every log line for the request, in the request's extensions as
   `middleware::RequestId`, and in the response's `x-request-id` header.
4. **Client address worked out.** `X-Forwarded-For` is believed only from
   `TRUSTED_PROXIES`. The `ClientAddr` extractor gives the result.
5. **Standard middleware applied**, as listed under
   [Middleware Stack Order](#middleware-stack-order).
6. **Route matched.** Axum matches the path. A path that matches no route answers
   `404` as a problem.
7. **Handler runs.** Extractors read the path, query, and body, and your handler
   returns `Result<Response>`.
8. **Response shaped.** An `Err` becomes an RFC 9457 problem, and the response passes
   back up the stack, gaining its security headers, CORS headers, and request id.
9. **Response sent.** A client that stops reading is cut off after
   `SEND_STALL_TIMEOUT_SECONDS`.

---

### Middleware Stack Order

The list below is the standard stack that `middleware::apply` adds, from the outermost
layer to the innermost.

```
A request passes down this list, and its response back up it.

  Sensitive headers     authorization, proxy-authorization, cookie, set-cookie never
                        reach a log
  Request id            keeps a caller's x-request-id once cleaned, or mints one
  Client address        believes X-Forwarded-For only from TRUSTED_PROXIES
  Tracing               one line per request: id, method, route template, never the path
  Security headers      nosniff, DENY, no-referrer, COOP, CORP, permissions-policy,
                        and CSP and HSTS when set; a handler's own value wins
  CORS                  only for origins CORS_ALLOWED_ORIGINS lists
  Cross-site guard      403 for a browser's cross-site unsafe method or WebSocket upgrade
  Timeout               408 after REQUEST_TIMEOUT_SECONDS, or a route's own;
                        504 for a method that may have written
  Not modified          304 for a GET or HEAD holding its answer's ETag
  Compression           gzip, Brotli, deflate when on, Zstd with the zstd feature,
                        never a no-store or cookie response
  No store              cache-control: no-store on a response that sets a cookie
  Refusal shaping       plain-text and bare errors become problems, their text dropped
  Body limit            413 past HTTP_REQUEST_BODY_LIMIT_BYTE_COUNT, 2 MB by default,
                        counted on the bytes sent and again on the decoded bytes
  Request decompression gzip, deflate, br bodies decoded, zstd with the zstd feature;
                        415 for another
  Panic catching        a handler's panic is a generic 500
  Your layers           added to the router before apply, so they get all of the above
  Your handlers
```

A layer added after `apply` sits outside the whole stack: its refusals get no request
id, security headers, or CORS headers, and it reads response bodies compressed. Add a
layer of your own with `AppRoutes::into_app_with`, which puts it inside.

---

## Background Job Flow

A job is a type that implements `BackgroundWorker`. `WORKER_MODE` says how
`perform_later` runs it.

### Queue Mode (`BackgroundQueue`)

With the `queue` feature, on Postgres:

1. **Job enqueued.** `perform_later(&ctx, args)` serializes the arguments, stores a
   row in the `axa_queue` table, and returns the job's id at once.
2. **Worker claims the job.** Each job loop claims the ready job with the highest
   priority, oldest first, with `FOR UPDATE SKIP LOCKED`, so two loops never claim the
   same row. The job moves from `queued` to `running`.
3. **Job runs.** The worker calls your `perform`. A running job reports in every
   heartbeat interval, one minute by default, so it may run for as long as it needs.
4. **Job ends.** Success moves it to `completed`. A failure or a panic moves
   it to `failed`, with the failure text kept on the row. A queued job can be
   `cancelled`.
5. **Retries.** A job gets one attempt by default, because a retry repeats the job's
   work, and only its author knows that is safe. With more attempts, each retry waits
   about twice as long as the last, starting from 30 seconds.
6. **Lost jobs.** A running job not heard from for 60 minutes is assumed lost with its
   worker. It is marked `needs_review`, and nothing runs it again until a person
   retries it. A job queued as safe to repeat is queued again instead, while it has
   attempts left.

A person's cancel or retry is recorded in `axa_job_acts`, which is only ever added to.

### Other Modes

- **`BackgroundAsync`**: spawns the job on the current runtime and returns at once.
  Nothing is stored, so a job is lost if the process stops.
- **`ForegroundBlocking`**: runs the job before returning, and reports its failure to
  the caller. It is the default under `test`.

See [Background jobs and schedules](../../help/background-jobs/index.md).

---

## Outbox Flow

With the `outbox` feature, on Postgres, an event passes through these steps:

1. **Event written.** `outbox::write(&mut tx, &event)` adds the event on the caller's
   transaction, so it commits or rolls back with the change it reports.
2. **Event claimed.** The relay claims events that are owed, with
   `FOR UPDATE SKIP LOCKED`, so several relays can run at once.
3. **Decision made.** Your `decide` closure runs in the claim's transaction and
   answers `Decision::Deliver`, `Decision::Refuse`, or `Decision::Hold`. A refusal is
   final. A hold writes nothing, and the event is decided again later.
4. **Publish attempted.** Your `publish` closure calls your broker client, and answers
   `Ok` only once the broker has acknowledged the event. `Failure::unavailable("code")`
   and `Failure::rejected("code")` say why it did not.
5. **Outcome recorded.** Your `record` closure runs in each outcome's transaction, so
   the service's audit row and the outcome commit together or not at all.

What this guarantees:

- Delivery is at least once, so a consumer must deduplicate on the event id
- Events and attempts are only ever inserted. Triggers refuse `UPDATE`, `DELETE`, and
  `TRUNCATE` on them, whoever sends them
- The one change allowed is erasing a payload, which records who erased it and why

See [The transactional outbox](../../help/transactional-outbox/index.md).

---

## Data Flow Patterns

### Request-Response Flow

The diagram below shows a client's request passing through the middleware and the
router to a handler, and the response returning the same way.

```
Client → Middleware → Router → Handler
                                  │
Client ← Middleware ←──────── Response
```

### Database Flow

The diagram below shows a handler taking a connection from the pool, sending a query to
the database, and the connection going back to the pool for reuse.

```
┌─────────────┐     ┌─────────────┐     ┌─────────────┐
│  Handler    │────▶│    Pool     │────▶│  Database   │
└─────────────┘     └─────────────┘     └─────────────┘
       ▲                   ▲                   ▲
       │                   │                   │
    Result              Query              Result
       │                   │                   │
       └───────────────────┼───────────────────┘
                           │
                    ┌──────▼──────┐
                    │ Connection   │
                    │  (reused)    │
                    └─────────────┘
```

### Job Queue Flow

The diagram below shows a handler enqueuing a job as a row in the `axa_queue` table in
Postgres, and workers claiming and running it.

```
┌─────────────┐     ┌─────────────┐     ┌─────────────┐
│  Handler    │────▶│    Queue    │────▶│ PostgreSQL  │
│ (enqueue)   │     │ (axa_queue) │     │  (storage)   │
└─────────────┘     └─────────────┘     └─────────────┘
                                                  ▲
                                                  │
                           ┌──────────────────────┘
                           │
                    ┌──────▼──────┐
                    │   Workers   │
                    │  (claim &   │
                    │   execute)   │
                    └─────────────┘
```

---

## Directory Structure

The listing below names the main files and directories of the repository, with what
each holds.

```
axa/
├── Cargo.toml                 # The axa package, its features, and the workspace
├── src/
│   ├── lib.rs                 # Main library entry point
│   ├── routes.rs              # Route table definitions
│   ├── config.rs              # Configuration parsing
│   ├── context.rs             # AppContext and state
│   ├── middleware.rs          # Standard middleware stack
│   ├── server.rs              # Server and connection handling
│   ├── proxy_protocol.rs      # The PROXY protocol, read from listed load balancers
│   ├── tls.rs                 # The TLS provider every connection shares
│   ├── health.rs              # Health check routes
│   ├── logger.rs              # Logging setup
│   ├── error.rs               # Error types and handling
│   ├── format.rs              # Response helpers
│   ├── conditional.rs         # Conditional request handling
│   ├── extract.rs             # Custom extractors
│   ├── cli.rs                 # Command line parsing
│   ├── task.rs                # Named command-line tasks
│   ├── worker.rs              # Background jobs
│   ├── queue.rs               # Queue integration (feature)
│   ├── db.rs                  # Database connections from configuration
│   ├── model.rs               # Model errors (feature)
│   ├── validation.rs          # Model validation (feature)
│   ├── store.rs               # In-process store
│   ├── upload.rs              # Bounded multipart uploads (feature)
│   ├── client.rs              # The client's address, behind trusted proxies
│   ├── operator.rs            # A guard for operator routes
│   ├── boot.rs                # TestApp, for a service's tests
│   └── prelude.rs             # Re-exports
│
├── crates/
│   ├── axa-environment/        # Environment detection (no deps)
│   ├── axa-problem/            # RFC 9457 problem details
│   ├── axa-postgres-sqlx/      # Postgres with sqlx, and the others below
│   ├── axa-postgres-seaorm/    # Postgres with SeaORM
│   ├── axa-postgres-diesel/    # Postgres with Diesel, no libpq
│   ├── axa-postgres-toasty/    # Postgres with Toasty
│   ├── axa-mysql-*/            # MySQL with sqlx, SeaORM, Diesel, Toasty
│   ├── axa-sqlite-*/           # SQLite with sqlx, SeaORM, Diesel
│   ├── axa-mssql/              # SQL Server
│   ├── axa-postgres-job-queue/ # Job queue engine
│   ├── axa-mysql-job-queue/    # The same queue on MySQL
│   ├── axa-sqlite-job-queue/   # The same queue on SQLite
│   ├── axa-transactional-outbox/ # Outbox implementation
│   ├── axa-audit-log/          # Hash-chained & MAC-keyed append-only Postgres audit log
│   ├── axa-paseto-auth/        # PASETO authentication, multi-verifier dispatch, key fetch
│   ├── axa-oidc-auth/          # OIDC JWT verification with JWKS discovery & refresh
│   ├── axa-keycloak-auth/      # Keycloak authentication (standalone)
│   ├── axa-api-tokens/         # Opaque API tokens
│   ├── axa-web-session/        # Session management
│   ├── axa-tera-templates/     # Tera template rendering
│   ├── axa-maud-templates/     # Maud compile-time templates
│   ├── axa-minijinja-templates/ # MiniJinja (Jinja2) templates
│   ├── axa-webhooks/           # Standard Webhooks signing and verifying
│   ├── axa-http-client/        # Outbound client refusing private addresses
│   ├── axa-mail/               # Mail over SMTP, file, or memory
│   ├── axa-storage-with-apache-arrow-and-aws/ # Object storage
│   ├── axa-redis-cache/        # Redis caching
│   ├── axa-request-rate-limit/ # Rate limiting
│   ├── axa-idempotency-key/    # Idempotency keys
│   ├── axa-cursor-pagination/  # Cursor pagination
│   ├── axa-openapi-docs/       # OpenAPI documentation
│   ├── axa-prometheus-metrics/ # Prometheus metrics
│   ├── axa-opentelemetry/      # OpenTelemetry integration
│   ├── axa-accepts-version-negotiation/ # API versioning
│   ├── axa-tracing/            # Redaction, request tracking, diagnostics
│   └── axa-test/               # Test helpers
│
├── tests/                      # Integration tests, most as modules of main.rs
│
├── docs/
│   ├── README.md               # Index of the documentation
│   ├── quickstart/             # Hands-on tutorial
│   ├── choosing-features/      # From what a service does to its features
│   ├── features/               # Each feature and crate
│   ├── configuration/          # Configuration reference
│   ├── examples/               # Examples and recipes
│   ├── architecture/           # Architecture overview
│   ├── architecture-diagram/   # Visual diagrams
│   ├── benchmarks/             # Benchmark results
│   ├── coverage/               # Test coverage figures
│   └── rfc/                    # The RFC process for proposing major changes
│
├── spec/
│   ├── index.md                # Single source of truth
│   ├── architecture-review/    # Workspace architectural assessment and advisory
│   ├── health/                 # The health probes study
│   ├── tenancy/                # The multi-tenancy study
│   ├── post-quantum-cryptography/ # The post-quantum study
│   ├── rust-checked-arithmetic/ # The arithmetic rules the lints hold
│   ├── licenses/               # Which licences the project is offered under
│   └── compare/                # Studies of other frameworks
│
├── examples/                   # Standalone example services, built in CI
├── templates/service-template/ # A service to start from
│
├── help/
│   ├── upgrading-to-*/         # Upgrade guides, one per release
│   ├── axa-for-*-users/        # For people who know Actix, Loco, Poem, Rocket, or Topcoat
│   ├── from-loco-into-axa/     # Loco migration
│   ├── from-loco-seaorm-into-axa-seaorm/ # SeaORM migration
│   ├── choosing-a-database/    # Each database and library, compared
│   ├── background-jobs/        # Job documentation
│   ├── transactional-outbox/   # Outbox documentation
│   ├── idempotency-keys/       # Idempotency documentation
│   ├── key-rotation/           # Rotating keys and credentials
│   ├── post-quantum-cryptography/ # The post-quantum feature
│   ├── security-checklist/     # What to check before production
│   └── a-service-with-its-own-store/ # Using axa without its database crates
│
├── skill/
│   ├── axa-skill/              # For users of axa
│   └── axa-maintainer-skill/   # For maintainers of axa
│
├── fuzz/                       # Fuzz targets, outside the workspace
├── benchmarks/                 # Benchmarks, outside the workspace
│
├── .github/
│   └── workflows/
│       └── ci.yml              # CI configuration
│
├── AGENTS.md                   # Agent instructions
├── CLAUDE.md                   # Claude Code instructions
├── CONTRIBUTING.md             # How to contribute
├── SECURITY.md                 # How to report a vulnerability
├── llms.txt                    # LLM index
├── llms.json                   # LLM index (machine-readable)
├── CHANGELOG.md                # Release notes
└── README.md                   # Project overview
```

---

## Design Decisions

### Why No Framework Features?

axa deliberately excludes certain features to maintain auditability:

| Feature | Why Not | Alternative |
|---------|----------|-------------|
| Route macros | Hides route definitions | Explicit route tables |
| Dependency injection | Hides dependencies | Explicit function parameters |
| Code generation | Hides generated code | Hand-written code |
| Plugin system | Hides plugin behavior | Explicit composition |
| Config files | Hides config source | Environment + code defaults |
| Database abstraction | Hides SQL | Direct use of sqlx, SeaORM, Diesel, or Toasty |
| Generic CRUD | Hides business logic | Hand-written handlers |

---

### Why Spec-First?

1. **Consistency**: All behavior is documented in one place
2. **Testability**: Each requirement has a test
3. **Maintainability**: Changes require updating spec, code, and tests
4. **Auditability**: Auditors can verify behavior matches specification
5. **Discipline**: Prevents ad-hoc changes without documentation

---

### Why Fail Closed?

1. **Security**: Prevents accidental insecure deployments
2. **Reliability**: Catches configuration errors early
3. **Auditability**: Forces explicit configuration
4. **Safety**: Defaults are always safe, even if not optimal

---

## See Also

- [quickstart](../quickstart/index.md) - A first service, step by step
- [features](../features/index.md) - Choose the right features
- [configuration](../configuration/index.md) - All configuration options
- [examples](../examples/index.md) - Real-world patterns
- [Documentation index](../README.md) - Every guide
