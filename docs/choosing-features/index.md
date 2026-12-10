# Choosing Features Guide

This guide helps you select the right axa features for your use case.
Use it as a decision tree when starting a new project or adding functionality.

---

## Quick Reference Table

A feature goes in `axa`'s `features` list in `Cargo.toml`. The crate is what the feature
re-exports under `axa::`, and can also be used by itself.

| Need | Feature | Crate | When to Use |
|------|---------|-------|-------------|
| Database (Postgres) | `postgres-sqlx` | `axa-postgres-sqlx` | SQL written by hand. The default choice |
| Database (Postgres) | `postgres-seaorm` | `axa-postgres-seaorm` | An ORM with models, or a move from Loco |
| Database (Postgres) | `postgres-diesel` | `axa-postgres-diesel` | Queries checked at compile time, with no `libpq` |
| Database (Postgres) | `postgres-toasty` | `axa-postgres-toasty` | Toasty, which is before 1.0, with forward-only migrations |
| Database (MySQL) | `mysql-sqlx` | `axa-mysql-sqlx` | SQL written by hand |
| Database (MySQL) | `mysql-seaorm` | `axa-mysql-seaorm` | An ORM with models |
| Database (MySQL) | `mysql-diesel` | `axa-mysql-diesel` | Queries checked at compile time, with no `libmysqlclient` |
| Database (MySQL) | `mysql-toasty` | `axa-mysql-toasty` | Toasty, which is before 1.0, with forward-only migrations |
| Database (SQLite) | `sqlite-sqlx` | `axa-sqlite-sqlx` | SQL written by hand, in an embedded database |
| Database (SQLite) | `sqlite-seaorm` | `axa-sqlite-seaorm` | An ORM with models |
| Database (SQLite) | `sqlite-diesel` | `axa-sqlite-diesel` | Queries checked at compile time |
| Database (SQL Server) | `mssql` | `axa-mssql` | A pool, migrations, and test resets, beside any feature above. Not `AppContext::db` |
| Job Queue (Postgres) | `queue` | `axa-postgres-job-queue` | Background jobs and schedules, as `axa::queue` |
| Job Queue (MySQL) | None: add the crate | `axa-mysql-job-queue` | The same queue on MySQL 8.4 or later |
| Job Queue (SQLite) | None: add the crate | `axa-sqlite-job-queue` | The same queue on SQLite |
| Authentication | `paseto` | `axa-paseto-auth` | PASETO bearer tokens that an authentication service issues |
| Authentication | `keycloak` | `axa-keycloak-auth` | Bearer tokens from a Keycloak realm |
| Authentication | `api-tokens` | `axa-api-tokens` | Tokens the service issues to scripts and integrations |
| Observability | `tracing` | `axa-tracing` | Redaction, the request id deep in the code, slow spans |
| Observability | `opentelemetry` | `axa-opentelemetry` | OTLP export of traces and request metrics |
| Observability | `prometheus`, `prometheus-tokio` | `axa-prometheus-metrics` | Metrics at `/metrics.prom`, and Tokio runtime metrics |
| API Docs | `openapi` | `axa-openapi-docs` | Serving an OpenAPI document and a pinned Swagger UI, and checking the document against the routes |
| Caching | `redis` | `axa-redis-cache` | A Redis cache with mandatory expiry. `Cache::memory` is the same inside one process |
| Web | `session` | `axa-web-session` | Cookie-based sessions, kept in Postgres |
| Web | `tera` | `axa-tera-templates` | HTML templates |
| Web | `maud` | `axa-maud-templates` | Compile-time HTML templates |
| Web | `minijinja` | `axa-minijinja-templates` | Jinja2 HTML templates |
| Web | `cursor-pagination` | `axa-cursor-pagination` | Signed cursor pages with no total |
| Web | `upload` | None: in `axa` | Bounded multipart uploads |
| Web | `webhooks` | `axa-webhooks` | Standard Webhooks signing and verifying |
| Web | `http-client` | `axa-http-client` | Requests that cannot reach private addresses |
| Web | `mail` | `axa-mail` | Mail over SMTP, file, or memory transports |
| Web | `storage` | `axa-storage-with-apache-arrow-and-aws` | Object storage on local disk, memory, or S3 |
| Outbox | `outbox` | `axa-transactional-outbox` | Events that commit with the record, on Postgres |
| Outbox | `outbox-encryption` | `axa-transactional-outbox` | `outbox`, with payloads sealed at rest |
| Security | `idempotency` | `axa-idempotency-key` | A retried write runs once, on Postgres |
| Security | `ratelimit` | `axa-request-rate-limit` | Request limits and failed-login lockout, in one process |
| Security | `ratelimit-postgres`, `ratelimit-redis` | `axa-request-rate-limit` | A limit shared across replicas |
| Security | `post-quantum-cryptography` | None | TLS key exchange that prefers the hybrid `X25519MLKEM768` |
| Versioning | `versioning` | `axa-accepts-version-negotiation` | `Accepts-version` header negotiation |
| Compression | `zstd` | None | Zstd beside gzip, Brotli, and deflate. Needs a C compiler |
| Test Helpers | None: a dev-dependency | `axa-test` | Request tests, a Postgres database for each test, PASETO test tokens |

---

## Decision Trees

### Choosing a Database Approach

Postgres with sqlx (`postgres-sqlx`) is the default, as the outbox, idempotency keys,
shared rate limits, row-level security, and `axa-test`'s databases are Postgres only.
SeaORM suits a move from Loco, Diesel a team that wants compile-time checked queries or
no C client library, and Toasty, before 1.0 with forward-only migrations, a team that
accepts its breaking releases. Every library has migrations; all but Toasty can revert.

[Choosing a database and library](../../help/choosing-a-database/index.md) compares every
pair, with a decision tree.

### Choosing Authentication

The tree below asks who signs callers in. Keycloak leads to the `keycloak` feature, an
authentication service that issues PASETO tokens to `paseto`, tokens the service issues
itself to `api-tokens`, and people signing in through a browser to `session`.

```
Who signs callers in?
├── A Keycloak realm → keycloak
├── An authentication service that issues PASETO tokens → paseto
├── This service, issuing tokens to scripts and integrations → api-tokens
└── This service, signing people in through a browser → session
```

These combine: a service can take bearer tokens on `/api` and sessions on its pages.

### Choosing Caching

There is one cache feature, `redis`. `Cache::connect` uses Redis, shared by every
replica, and `Cache::memory` gives the same behaviour inside one process, for tests and
for development with no Redis.

### Choosing Job Queue

The tree below picks a job queue by database: the `queue` feature for Postgres, and a
crate added directly for MySQL or SQLite.

```
Which database are you using?
├── Postgres → the queue feature (axa-postgres-job-queue)
├── MySQL → the axa-mysql-job-queue crate
└── SQLite → the axa-sqlite-job-queue crate
```

The three crates have the same API. Only the Postgres one is a feature of `axa`, so
`axa::queue`, `WORKER_MODE=BackgroundQueue`, and `server::run` use Postgres.

### Choosing Templates

The tree below picks a template feature by engine: `tera`, `minijinja`, or `maud`.

```
Which template engine?
├── Tera (template files) → tera
├── MiniJinja (Jinja2 template files) → minijinja
└── Maud (templates in Rust, checked at compile time) → maud
```

All three escape HTML by default.

---

## Feature Categories Explained

### Core Features (Always Included)

- **Environment Detection**: `axa-environment` - Distinguish dev/test/prod
- **Problem Details**: `axa-problem` - RFC 9457 problems, which every error answers as
- **Routing**: Built-in route tables
- **Configuration**: Environment-based settings
- **Middleware**: Standard HTTP middleware stack
- **Health**: `/_health/live`, `/_health/ready`, `/_health/startup`
- **Logging**: Structured logging setup
- **Error Handling**: An internal failure tells the caller nothing, and is logged
- **Graceful shutdown**: On `SIGTERM` or Ctrl-C, requests in flight finish
- **Command line**: `start`, `db`, `task`, `check`, and `health`

### Database Features

All database features provide:
- Connection pooling
- A readiness check on `/_health/ready`
- Configuration from `DB_URL` and the other `DB_` variables
- Migrations, and errors answered as problems: `409` or `422` for a violated constraint

**Choose based on:**
- ORM vs raw SQL preference
- Migration needs
- Database type (Postgres, MySQL, SQLite)

### Authentication Features

- **axa-paseto-auth**, the `paseto` feature: PASETO bearer tokens verified against a public key set, with ABAC policy
- **axa-keycloak-auth**, the `keycloak` feature: bearer tokens from a Keycloak realm, with ABAC policy
- **axa-api-tokens**, the `api-tokens` feature: opaque tokens kept only as a hash, with scopes and expiry
- **axa-web-session**, the `session` feature: cookie-based sessions

**Note:** You can use multiple auth features together

### Observability Features

- **axa-tracing**, the `tracing` feature: redaction, request tracking, and diagnostics
- **axa-opentelemetry**, the `opentelemetry` feature: OTLP export, off until `OTLP_ENDPOINT` is set
- **axa-prometheus-metrics**, the `prometheus` feature: Prometheus metrics

**Note:** The core already logs each request with its id. These add to that, and each
works without the others

### API Documentation Features

- **axa-openapi-docs**, the `openapi` feature: serves an OpenAPI document, generated by
  `utoipa` or written by hand, and a pinned Swagger UI, and checks the document against
  the mounted routes

**Note:** Both routes are public by design. A deployment that does not want its API
described publicly does not mount them

### Caching Features

- **axa-redis-cache**, the `redis` feature: a Redis cache with mandatory expiry, and
  `Cache::memory` for a cache inside one process

### Web Features

- **axa-web-session**: Session management
- **axa-tera-templates**: Tera template rendering
- **axa-maud-templates**: Maud template rendering
- **axa-minijinja-templates**: MiniJinja (Jinja2) template rendering
- **axa-cursor-pagination**: Cursor-based pagination
- **axa-webhooks**: Standard Webhooks signing and verifying
- **axa-http-client**: Outbound requests that cannot reach private addresses
- **axa-mail**: Mail over SMTP, file, or memory transports
- **axa-storage-with-apache-arrow-and-aws**: Object storage on local disk, memory, or S3
- **upload**, a feature with no crate of its own: bounded multipart uploads

### Outbox Pattern Features

- **axa-transactional-outbox**, the `outbox` feature: the transactional outbox and its relay
- The `outbox-encryption` feature: the same crate, with payloads sealed at rest

**Note:** The outbox needs Postgres, and turns on the `queue` feature

### Security Features

- **axa-idempotency-key**: Idempotency key handling
- **axa-request-rate-limit**: Request rate limiting and failed-login lockout
- The `post-quantum-cryptography` feature: TLS key exchange that prefers the hybrid `X25519MLKEM768`

### Versioning Features

- **axa-accepts-version-negotiation**: API version negotiation via headers

---

## Common Combinations

### REST API with Postgres

```toml
[dependencies]
axa = { version = "0.26.1", features = ["postgres-sqlx"] }
```

### REST API with Postgres + Auth + Observability

```toml
[dependencies]
axa = { version = "0.26.1", features = ["postgres-seaorm", "paseto", "tracing", "opentelemetry", "prometheus"] }
```

### Background Jobs with Postgres

```toml
[dependencies]
axa = { version = "0.26.1", features = ["postgres-sqlx", "queue"] }
```

### Full-featured Service

```toml
[dependencies]
axa = { 
  version = "0.26.1", 
  features = [
    "postgres-seaorm",
    "queue",
    "paseto",
    "tracing",
    "opentelemetry",
    "prometheus",
    "openapi",
    "session",
    "cursor-pagination",
    "idempotency",
    "versioning",
    "upload",
    "webhooks",
    "http-client",
  ] 
}
```

---

## Migration Guide

### From Loco

If migrating from Loco, use these equivalent features:

| Loco | axa |
|------|-----|
| `loco_rs` | `axa` (core) + database feature |
| `loco_rs::model` | `axa::model` |
| `loco_rs::controller` | `axa::routes`, `axa::format`, and `axa::error`, with your own handlers |
| SeaORM integration | The `postgres-seaorm`, `mysql-seaorm`, or `sqlite-seaorm` feature |
| Job queue | The `queue` feature |
| `LOCO_ENV` | `APP_ENV` |

See [help/from-loco-into-axa/](../../help/from-loco-into-axa/index.md) for detailed migration.

### From actix-web

| actix-web | axa |
|-----------|-----|
| `web::Data` | `AppContext` in Axum state |
| Middleware | `axa::middleware` |
| Error handling | `axa::Error` with RFC 9457 |

See [help/axa-for-actix-users/](../../help/axa-for-actix-users/index.md) for detailed migration.

---

## See Also

- [features/](../features/index.md) - Complete feature list
- [quickstart/](../quickstart/index.md) - A first service, step by step
- [configuration/](../configuration/index.md) - All configuration options
- [examples/](../examples/index.md) - Real-world usage patterns
