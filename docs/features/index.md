# Feature Selection Guide

This guide lists each axa feature, what it adds, and what it costs. It matches the
`[features]` table of axa 0.30.0.

---

## Understanding axa's Structure

The `axa` crate holds the core: routes, middleware, configuration, errors, health
routes, logging, and the server. Each optional feature adds one capability, most of
them by re-exporting a separate crate under `axa::`. No feature is on by default.

Each database feature is named for its database and library:

| | sqlx | SeaORM | Diesel | Toasty |
|---|---|---|---|---|
| Postgres | `postgres-sqlx` | `postgres-seaorm` | `postgres-diesel` | `postgres-toasty` |
| MySQL | `mysql-sqlx` | `mysql-seaorm` | `mysql-diesel` | `mysql-toasty` |
| SQLite | `sqlite-sqlx` | `sqlite-seaorm` | `sqlite-diesel` | |

The text diagram below shows the core crate at the top, with three of its optional
features, a database, the job queue, and sessions, hanging from it.

```
┌─────────────────────────────────────────┐
│              axa (core)                 │
│  - Routes, Middleware, Config, Errors   │
│  - Health checks, Logging, Server       │
│  - Background jobs, Tasks               │
└─────────────────┬───────────────────────┘
                  │
    ┌─────────────┼─────────────┐
    ▼             ▼             ▼
┌─────────┐   ┌─────────┐   ┌─────────┐
│ postgres│   │  queue  │   │ session │
│ (DB)    │   │ (Jobs)  │   │ (Web)   │
└─────────┘   └─────────┘   └─────────┘
    ...         ...         ...
```

---

## Decision Tree: Which Features Do I Need?

### Step 1: Database Access

**Do you need a database?**

- **No database needed** → Use core `axa` only
- **PostgreSQL with sqlx (RECOMMENDED)** → Add `axa = { version = "0.30.0", features = ["postgres-sqlx"] }`
- **PostgreSQL with SeaORM** → Add `axa = { version = "0.30.0", features = ["postgres-seaorm"] }`
- **PostgreSQL with Diesel (no native libpq)** → Add `axa = { version = "0.30.0", features = ["postgres-diesel"] }`
- **PostgreSQL with Toasty** → Add `axa = { version = "0.30.0", features = ["postgres-toasty"] }`
- **MySQL with sqlx** → Add `axa = { version = "0.30.0", features = ["mysql-sqlx"] }`
- **MySQL with SeaORM** → Add `axa = { version = "0.30.0", features = ["mysql-seaorm"] }`
- **MySQL with Diesel (no native libmysqlclient)** → Add `axa = { version = "0.30.0", features = ["mysql-diesel"] }`
- **MySQL with Toasty** → Add `axa = { version = "0.30.0", features = ["mysql-toasty"] }`
- **SQLite with sqlx** → Add `axa = { version = "0.30.0", features = ["sqlite-sqlx"] }`
- **SQLite with SeaORM** → Add `axa = { version = "0.30.0", features = ["sqlite-seaorm"] }`
- **SQLite with Diesel** → Add `axa = { version = "0.30.0", features = ["sqlite-diesel"] }`
- **SQL Server** → Add `axa = { version = "0.30.0", features = ["mssql"] }` for `axa::mssql` (`axa-mssql`): a pool, migrations, and test resets over the `mssql` driver, beside any database feature above or none. It is not `AppContext::db`.

**Recommendation**: Use `postgres-sqlx` unless you have existing code in another library. SeaORM adds models and schema helpers. Diesel needs no C database client library. Toasty is before 1.0, and its migrations go forward only. For SQLite, sqlx, SeaORM, and Diesel are all published on crates.io (there is no SQLite Toasty crate).

---

### Step 2: Background Jobs

**Do you need to run background jobs?**

- **No** → Skip
- **Yes, with Postgres queue** → Add `axa = { version = "0.30.0", features = ["queue"] }`
- **Yes, with MySQL queue** → Add `axa-mysql-job-queue` crate (not a feature)
- **Yes, with SQLite queue** → Add `axa-sqlite-job-queue` crate (not a feature)
- **Yes, with in-process execution** → Use `BackgroundAsync` worker mode (built into core)

The `queue` feature (for Postgres) provides:
- Jobs kept in one Postgres table, `axa_queue`, with no broker
- A worker pool, in the same process or one of its own
- Retries, off unless a job asks for them, each waiting about twice as long as the last
- Recurring jobs with `Schedule::every` and cron schedules
- A lost job held for a person to review, unless it was queued as safe to repeat

The MySQL and SQLite job queues are separate crates with the same API. `axa::queue`,
`WORKER_MODE=BackgroundQueue`, and `server::run` use the Postgres one. See
[Background jobs and schedules](../../help/background-jobs/index.md).

---

### Step 3: Transactional Outbox

**Do you need reliable event publishing?**

- **No** → Skip
- **Yes, basic outbox** → Add `axa = { version = "0.30.0", features = ["outbox"] }`
- **Yes, with encrypted payloads** → Add `axa = { version = "0.30.0", features = ["outbox-encryption"] }`

The outbox feature provides:
- An event written in the same transaction as the change it reports
- At-least-once delivery, so a consumer must deduplicate on the event id
- A relay that decides, publishes, and records each event
- A record of every delivery, refusal, and failure that is only ever added to

**Note**: You must provide your own broker client. Works with Postgres only, and turns
on `queue`. See [The transactional outbox](../../help/transactional-outbox/index.md).

---

### Step 4: Authentication

**What authentication method do you need?**

- **None / Custom** → Skip
- **PASETO tokens (RECOMMENDED for new projects)** → Add `axa = { version = "0.30.0", features = ["paseto"] }`
- **Keycloak OAuth2 / OIDC** → Add `axa = { version = "0.30.0", features = ["keycloak"] }`
- **Both PASETO and Keycloak** → Add both features

**Comparison**:

| Feature | Pros | Cons | Best For |
|---------|------|------|----------|
| `paseto` | Verifies tokens with a public key set and no call to another service, supports ABAC | Another service must issue the tokens | Services behind an authentication service of your own |
| `keycloak` | Verifies tokens from a Keycloak realm, supports ABAC | Requires a Keycloak instance | Organisations that already sign in through Keycloak |

Both refuse every request without a valid token unless a path is listed as public, and
both answer a refusal as an RFC 9457 problem that says nothing about the cause. For
tokens a service issues itself, to scripts and integrations, see `api-tokens` in
[Step 17](#step-17-api-tokens).

---

### Step 5: Web Sessions

**Do you need browser-based sessions?**

- **No (API only)** → Skip
- **Yes, with cookies** → Add `axa = { version = "0.30.0", features = ["session"] }`

The `session` feature provides:
- Signed cookies, and session data encrypted in the database, with both keys required in production
- Form tokens against cross-site request forgery, with `csrf_token` and `csrf_verify`
- A session that ends a fixed time after sign-in, however busy
- A sign-out that takes effect on every replica at once
- Nothing stored for an anonymous visitor until `sign_in`

---

### Step 6: API Versioning

**Do you need API versioning?**

- **No** → Skip
- **Yes, header-based** → Add `axa = { version = "0.30.0", features = ["versioning"] }`

The `versioning` feature provides:
- `Accepts-version` header negotiation, with no version in the URL
- The current version for a request that names none
- A `406` problem, naming what is supported, for a version that is not

---

### Step 7: Caching

**Do you need caching?**

- **No** → Skip
- **Yes, Redis cache** → Add `axa = { version = "0.30.0", features = ["redis"] }`

The `redis` feature provides:
- An expiry on every entry
- `get_or_load`, which falls back to the loader on a miss, and also when Redis is down
- A time limit on every call, so an outage slows a service rather than breaking it
- `Cache::memory`, the same behaviour inside one process, for tests and development

---

### Step 8: Rate Limiting

**Do you need request rate limiting?**

- **No** → Skip
- **Yes, in-process** → Add `axa = { version = "0.30.0", features = ["ratelimit"] }`
- **Yes, shared across replicas, counted in Postgres** → Add `axa = { version = "0.30.0", features = ["ratelimit-postgres"] }`
- **Yes, shared across replicas, counted in Redis** → Add `axa = { version = "0.30.0", features = ["ratelimit-redis"] }`

The `ratelimit` feature provides:
- Per-client limits
- Per-key limits
- Failed login lockout
- IPv6 /64 subnet grouping
- Bounded memory usage

An in-process limit counts in each replica by itself, so three replicas allow three
times the limit. `ratelimit-postgres` and `ratelimit-redis` add `shared::SharedLimiter`,
one count for all of them.

---

### Step 9: Pagination

**Do you need to paginate collections?**

- **No** → Skip
- **Yes, cursor-based** → Add `axa = { version = "0.30.0", features = ["cursor-pagination"] }`

The `cursor-pagination` feature provides:
- Opaque, signed cursors
- No total, because a total would count rows the caller may not see
- `Link: rel="next"` headers
- LIKE wildcard escaping

**Note**: axa provides no page-number pagination with a total, for that reason.

---

### Step 10: Templates

**Do you need HTML templates?**

- **No** → Skip
- **Yes, Tera templates** → Add `axa = { version = "0.30.0", features = ["tera"] }`
- **Yes, Maud templates** → Add `axa = { version = "0.30.0", features = ["maud"] }`
- **Yes, MiniJinja (Jinja2) templates** → Add `axa = { version = "0.30.0", features = ["minijinja"] }`

The `tera` feature provides:
- Safe HTML escaping by default
- Custom error handling
- Template inheritance

The `maud` feature provides:
- Compile-time HTML templates
- Safe escaping by default
- Generic errors

The `minijinja` feature provides:
- Jinja2 templates, loaded and parsed at boot
- Safe HTML escaping by default
- A missing value is an error, not blank output
- Generic errors
- Template inheritance

---

### Step 11: Observability

**Do you need observability?**

- **No** → Skip
- **Yes, Prometheus metrics** → Add `axa = { version = "0.30.0", features = ["prometheus"] }`
- **Yes, with Tokio runtime and task metrics** → Add `axa = { version = "0.30.0", features = ["prometheus-tokio"] }`
- **Yes, OpenTelemetry tracing** → Add `axa = { version = "0.30.0", features = ["opentelemetry"] }`
- **Yes, redaction and diagnostics** → Add `axa = { version = "0.30.0", features = ["tracing"] }`

| Feature | Purpose |
|---------|---------|
| `prometheus` | Metrics in Prometheus text form, at `/metrics.prom` |
| `prometheus-tokio` | `prometheus`, with Tokio runtime and task metrics |
| `opentelemetry` | OTLP export of traces and request metrics, off until `OTLP_ENDPOINT` is set |
| `tracing` | Redaction of secrets in log fields, the request id deep in the code, slow spans |

Logging itself needs no feature: the core logs one line for each request with its
request id. Metric names and labels must never carry personal data.

---

### Step 12: API Documentation

**Do you need API documentation?**

- **No** → Skip
- **Yes, OpenAPI docs** → Add `axa = { version = "0.30.0", features = ["openapi"] }`

The `openapi` feature provides:
- Serving an OpenAPI document, generated by `utoipa` or written by hand
- Swagger UI, at a pinned version
- A check that the document and the mounted routes agree

It does not generate the document from the routes.

---

### Step 13: Idempotency

**Do you need idempotent writes?**

- **No** → Skip
- **Yes, idempotency keys** → Add `axa = { version = "0.30.0", features = ["idempotency"] }`

The `idempotency` feature provides:
- `Idempotency-Key` header handling
- A retry answered with the first answer, marked `Idempotent-Replayed: true`
- Keys and answers kept for 24 hours by default
- `Idempotency::sweep`, which deletes expired keys, and which the service must call on a schedule

**Note**: Works with Postgres only. See [Idempotency keys](../../help/idempotency-keys/index.md).

---

### Step 14: File Uploads

**Do you take files from callers?**

- **No** → Skip
- **Yes, multipart uploads** → Add `axa = { version = "0.30.0", features = ["upload"] }`

The `upload` feature provides:
- `upload::read`, holding a multipart body to `Limits` as the bytes arrive
- Limits on the total, each file, each text field, text held in memory, and the number of parts and files, as `413` problems
- `Limits::accept`, refusing other file types with `415`
- Files written to temporary files, deleted unless kept with `persist`, with cleaned names

Sending a file back needs no feature: `format::download` sets a safe
`content-disposition`. See [`examples/file-drop`](../../examples/file-drop).

---

### Step 15: Webhooks

**Do you send or receive webhooks?**

- **No** → Skip
- **Yes, Standard Webhooks** → Add `axa = { version = "0.30.0", features = ["webhooks"] }`

The `webhooks` feature provides:
- `Signer`, signing with HMAC-SHA256 or Ed25519 keys, several while one rotates
- `Verifier`, accepting a delivery signed by a key it knows within five minutes
- `Verified`, an extractor that runs a handler only for a verified delivery, taking
  the `Verifier` from `ctx.shared_store` with `AppContext` as the state

---

### Step 16: Outbound HTTP

**Do you fetch URLs that someone else chose**, such as webhook subscribers, avatars,
or link previews?

- **No** → Skip
- **Yes** → Add `axa = { version = "0.30.0", features = ["http-client"] }`

The `http-client` feature provides:
- `Client`, which refuses private, loopback, link-local, and cloud metadata addresses, in the URL, after its own DNS lookup, and on every redirect
- `allow_hosts` and `allow_nets` to narrow or widen what it reaches
- `bytes_limited`, reading a response body up to a limit

See [`examples/webhooks`](../../examples/webhooks), which uses both.

---

### Step 17: API Tokens

**Do you issue tokens to scripts or integrations?**

- **No** → Skip
- **Yes** → Add `axa = { version = "0.30.0", features = ["api-tokens"] }`

The `api-tokens` feature provides:
- Opaque tokens with a prefix that names the service, so a secret scanner can find a leaked one
- The secret shown once and kept only as its SHA-256 hash
- Scopes, an expiry, revocation, and the time of last use

The service keeps the token records in its own table.

---

### Step 18: Mail

**Do you send mail?**

- **No** → Skip
- **Yes** → Add `axa = { version = "0.30.0", features = ["mail"] }`

The `mail` feature provides:
- An SMTP, file, or memory transport, chosen by a URL
- Production refusing SMTP that does not use TLS

---

### Step 19: Object Storage

**Do you keep files outside the database?**

- **No** → Skip
- **Yes** → Add `axa = { version = "0.30.0", features = ["storage"] }`

The `storage` feature provides:
- A store on local disk, in memory, or on S3, chosen by a URL
- Keys that cannot climb out of the store
- Reads up to a limit, and presigned URLs on S3

---

### Other Features

| Feature | What it does |
|---------|--------------|
| `post-quantum-cryptography` | TLS key exchange prefers the hybrid `X25519MLKEM768`. See [the guide](../../help/post-quantum-cryptography/index.md) |
| `zstd` | Zstd for response compression and request decompression. It builds the C zstd library, so it needs a C compiler |
| `model` | Model errors and validation, as `axa::model` and `axa::validation`. Every database feature turns it on |
| `problem` | Nothing. RFC 9457 problems are always `axa::problem`; the name stays so that a service naming it still builds |

---

## Common Feature Combinations

### REST API with PostgreSQL

```toml
[dependencies]
axa = { version = "0.30.0", features = ["postgres-sqlx", "cursor-pagination", "ratelimit"] }
```

Suits: JSON APIs, microservices, internal tools

---

### Full-Stack Web Application

```toml
[dependencies]
axa = { 
    version = "0.30.0", 
    features = [
        "postgres-sqlx",
        "session", 
        "tera",
        "cursor-pagination",
        "ratelimit",
        "openapi"
    ] 
}
```

Suits: User-facing applications, admin panels

---

### Event-Driven Service

```toml
[dependencies]
axa = { 
    version = "0.30.0", 
    features = ["postgres-sqlx", "queue", "outbox"] 
}
```

Suits: services that publish events other services rely on

---

### API Holding Regulated Records

```toml
[dependencies]
axa = { 
    version = "0.30.0", 
    features = [
        "postgres-sqlx",
        "paseto",
        "idempotency",
        "outbox-encryption",
        "opentelemetry"
    ] 
}
```

Suits: clinical, financial, and government services. The features do not make a service
compliant by themselves: work through the
[security checklist](../../help/security-checklist/index.md) as well.

---

## Feature Comparison Matrix

Each row is a feature, and "Yes" marks the areas it covers.

| Feature | DB | Jobs | Auth | Sessions | Cache | Rate Limit | Versioning | Docs | Templates | Tracing | Metrics | Outbox |
|---------|----|------|------|----------|-------|------------|-----------|------|----------|---------|---------|--------|
| `postgres-sqlx` | Yes | | | | | | | | | | | |
| `postgres-seaorm` | Yes | | | | | | | | | | | |
| `postgres-diesel` | Yes | | | | | | | | | | | |
| `postgres-toasty` | Yes | | | | | | | | | | | |
| `mysql-sqlx` | Yes | | | | | | | | | | | |
| `mysql-seaorm` | Yes | | | | | | | | | | | |
| `mysql-diesel` | Yes | | | | | | | | | | | |
| `mysql-toasty` | Yes | | | | | | | | | | | |
| `sqlite-sqlx` | Yes | | | | | | | | | | | |
| `sqlite-seaorm` | Yes | | | | | | | | | | | |
| `sqlite-diesel` | Yes | | | | | | | | | | | |
| `queue` | Yes | Yes | | | | | | | | | | |
| `outbox` | Yes | Yes | | | | | | | | | | Yes |
| `outbox-encryption` | Yes | Yes | | | | | | | | | | Yes |
| `paseto` | | | Yes | | | | | | | | | |
| `keycloak` | | | Yes | | | | | | | | | |
| `session` | | | | Yes | | | | | | | | |
| `redis` | | | | | Yes | | | | | | | |
| `ratelimit` | | | | | | Yes | | | | | | |
| `versioning` | | | | | | | Yes | | | | | |
| `openapi` | | | | | | | | Yes | | | | |
| `tera` | | | | | | | | | Yes | | | |
| `maud` | | | | | | | | | Yes | | | |
| `minijinja` | | | | | | | | | Yes | | | |
| `tracing` | | | | | | | | | | Yes | | |
| `prometheus` | | | | | | | | | | | Yes | |
| `opentelemetry` | | | | | | | | | | Yes | Yes | |
| `idempotency` | Yes | | | | | | | | | | | |
| `cursor-pagination` | | | | | | | | | | | | |
| `upload` | | | | | | | | | | | | |
| `zstd` | | | | | | | | | | | | |
| `webhooks` | | | Yes | | | | | | | | | |
| `http-client` | | | | | | | | | | | | |
| `mssql` | Yes | | | | | | | | | | | |
| `api-tokens` | | | Yes | | | | | | | | | |
| `ratelimit-postgres` | Yes | | | | | Yes | | | | | | |
| `ratelimit-redis` | | | | | | Yes | | | | | | |
| `prometheus-tokio` | | | | | | | | | | | Yes | |
| `mail` | | | | | | | | | | | | |
| `storage` | | | | | | | | | | | | |

A row with no "Yes" adds something the columns do not name: pagination, uploads,
compression, outbound requests, mail, or object storage. In the DB column, `queue`,
`outbox`, `idempotency`, and `ratelimit-postgres` mean that the feature needs Postgres,
not that it provides `AppContext::db`.

---

## Dependency Impact

Each feature adds dependencies. Here's the impact of each:

| Feature | Additional Dependencies | Notes |
|---------|------------------------|-------|
| `postgres-sqlx` | sqlx, axa-postgres-sqlx | PostgreSQL support |
| `postgres-seaorm` | sea-orm, axa-postgres-seaorm | PostgreSQL with SeaORM |
| `postgres-diesel` | diesel, axa-postgres-diesel | PostgreSQL with Diesel, no libpq |
| `postgres-toasty` | toasty, axa-postgres-toasty | PostgreSQL with Toasty |
| `mysql-sqlx` | sqlx, axa-mysql-sqlx | MySQL support |
| `mysql-seaorm` | sea-orm, axa-mysql-seaorm | MySQL with SeaORM |
| `mysql-diesel` | diesel, axa-mysql-diesel | MySQL with Diesel, no libmysqlclient |
| `mysql-toasty` | toasty, axa-mysql-toasty | MySQL with Toasty |
| `sqlite-sqlx` | sqlx, axa-sqlite-sqlx | SQLite support |
| `sqlite-seaorm` | sea-orm, axa-sqlite-seaorm | SQLite with SeaORM |
| `sqlite-diesel` | diesel, axa-sqlite-diesel | SQLite with Diesel |
| `queue` | axa-postgres-job-queue | Requires PostgreSQL |
| `mssql` | axa-mssql, mssql | SQL Server. Not `AppContext::db` |
| `model` | validator | Turned on by every database feature |
| `outbox` | axa-transactional-outbox, and `queue` | Requires PostgreSQL |
| `outbox-encryption` | chacha20poly1305, through axa-transactional-outbox | Payloads sealed at rest |
| `paseto` | axa-paseto-auth, authentication-verifier | |
| `keycloak` | axa-keycloak-auth, axum-keycloak-auth, reqwest | Fetches the realm's published keys |
| `api-tokens` | axa-api-tokens, sha2 | |
| `session` | axa-web-session, axum_session, sqlx | Sessions kept in Postgres |
| `redis` | axa-redis-cache, redis | |
| `ratelimit` | axa-request-rate-limit | |
| `ratelimit-postgres` | sqlx, through axa-request-rate-limit | A limit shared across replicas |
| `ratelimit-redis` | redis, through axa-request-rate-limit | A limit shared across replicas |
| `mail` | axa-mail, lettre | |
| `storage` | axa-storage-with-apache-arrow-and-aws, object_store | S3 support builds an HTTP client |
| `versioning` | axa-accepts-version-negotiation | |
| `upload` | tempfile | Bounded multipart uploads, files in temporary files |
| `post-quantum-cryptography` | none beyond `rustls` | TLS key exchange that prefers the hybrid. Not for SQL Server below `Encrypt=strict` |
| `zstd` | zstd, zstd-sys | Zstd compression and decompression; builds the C zstd library, so needs a C compiler |
| `webhooks` | axa-webhooks, hmac, ed25519-dalek | Standard Webhooks signing and verifying |
| `http-client` | axa-http-client, reqwest | Outbound requests that cannot reach private addresses |
| `openapi` | axa-openapi-docs, utoipa | |
| `tera` | axa-tera-templates, tera | |
| `maud` | axa-maud-templates, maud | Compile-time templates |
| `minijinja` | axa-minijinja-templates, minijinja | Jinja2 templates |
| `tracing` | axa-tracing | |
| `prometheus` | axa-prometheus-metrics, prometheus | |
| `prometheus-tokio` | tokio-metrics, through axa-prometheus-metrics | |
| `opentelemetry` | axa-opentelemetry, opentelemetry, opentelemetry-otlp | |
| `idempotency` | axa-idempotency-key | Requires PostgreSQL |
| `cursor-pagination` | axa-cursor-pagination | |

**Recommendation**: Only enable features you actually need. Each adds to compile time,
binary size, and audit surface. `cargo tree -e features` shows what a build pulls in.
The second column names the main crates, not every transitive one.

---

## Migration Notes

### Upgrading from an earlier axa

Each release has an upgrade guide, from one release to the next, so a service several
releases behind reads each in turn. The newest is
[Upgrading to Axa 0.27](../../help/upgrading-to-0.27/index.md).

Two changes rename what this guide lists:
- [0.11](../../help/upgrading-to-0.11/index.md) moved the health routes to
  `/_health/live`, `/_health/ready`, and `/_health/startup`
- [0.12](../../help/upgrading-to-0.12/index.md) named the database features and crates
  for their database and library, so `sqlx` became `postgres-sqlx` and `axa-sqlx`
  became `axa-postgres-sqlx`, and added MySQL and SQLite

### From Loco

See [Converting a project from Loco to Axa](../../help/from-loco-into-axa/index.md) for a complete migration guide.

---

## Next Steps

1. **Start small**: Begin with core `axa` only
2. **Add features as needed**: Don't enable everything at once
3. **Test each feature**: Some features require PostgreSQL, MySQL, SQLite, or other services
4. **Monitor dependencies**: Use `cargo tree` to understand what you're pulling in
5. **Review security**: Each feature has its own security considerations

---

## See Also

- [Quick Start](../quickstart/index.md) - A first service, step by step
- [Choosing Features](../choosing-features/index.md) - From what the service does to its features
- [Configuration](../configuration/index.md) - All environment variables
- [Examples](../examples/index.md) - Real-world patterns
- [Documentation index](../README.md) - Every guide
