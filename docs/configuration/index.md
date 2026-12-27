# Configuration Guide

Every setting axa reads, its default, and what production does with it. The source is
`src/config.rs`, and [the spec](../../spec/index.md) holds the rules.

---

## Overview

axa reads its configuration from code and the process environment. There are no
config files.

1. **Defaults** are stated in code, in the `Defaults` struct
2. **Environment variables** override those defaults
3. **Production fails closed**: a value that is set but invalid, or a required one that
   is missing, stops the boot with an error naming the variable

A blank value counts as unset, because that is what a compose file sends for an unset
variable.

```rust
use axa::{Environment, config::{Config, Defaults}};

let defaults = Defaults {
    database: "my_service",
    port: 3000,
    ..Defaults::default()
};

let environment = Environment::from_env();
let config = Config::from_env(&environment, &defaults)?;
```

`Defaults::default()` names the database `app`. A service with no database sets
`database: ""`, and then production does not ask for `DB_URL`.

---

## Environment Detection

| Variable | Values | Default | Description |
|----------|--------|---------|-------------|
| `APP_ENV` | `development` or `dev`, `test`, `production` or `prod`, or any other name such as `staging` | `development` in a debug build, `production` in a release build | Names the environment |

Only `APP_ENV` names the environment. `LOCO_ENV` is not read: a service that still sets
it is refused in production, and warned elsewhere, with a message naming `APP_ENV`.

**Examples**:
```bash
# Development
APP_ENV=development cargo run

# Production
APP_ENV=production cargo run

# Staging
APP_ENV=staging cargo run
```

**Note**: Any environment name other than `development` or `test` is production-like:
it gets production's defaults and fails closed. This guide says "production" for all
of them.

---

## Server Configuration

### `Server` Struct Fields

| Field | Environment Variable | Default | Description |
|-------|---------------------|---------|-------------|
| `port` | `PORT` | 1241, or the port in `Defaults` | Listening port (a=1, x=24, a=1) |
| `binding` | `BINDING` | `localhost`, and `0.0.0.0` in production | Listening address |
| `host` | `HOST` | `http://localhost` | Public base URL, for a service that builds links |
| `shutdown_timeout_seconds` | `SHUTDOWN_TIMEOUT_SECONDS` | 25 | How long, once told to stop, requests and jobs have to finish. `0` waits for as long as they take |
| `shutdown_drain_seconds` | `SHUTDOWN_DRAIN_SECONDS` | 0 | How long, once told to stop, to keep accepting connections while `/_health/ready` answers `503`, so that a load balancer takes the service out of rotation first. `0` stops listening at once |
| `header_read_timeout_seconds` | `HTTP_REQUEST_HEADER_READ_TIMEOUT_SECONDS` | 30 | How long a client has to send a request's headers. `0` allows for ever |
| `keep_alive_timeout_seconds` | `KEEP_ALIVE_TIMEOUT_SECONDS` | 75 | How long an idle connection is kept. Keep it longer than the idle timeout of any load balancer in front. `0` keeps it for ever |
| `send_stall_timeout_seconds` | `SEND_STALL_TIMEOUT_SECONDS` | 60 | How long a client that has stopped reading may hold up a response. `0` waits for ever |
| `max_connections` | `MAX_CONNECTIONS` | 10,000 | The most connections open at once on each listener. More wait to be accepted. `0` is invalid |
| `internal_port` | `INTERNAL_PORT` | Unset | A second port for the health routes and `/metrics.prom` alone, which the main port then refuses. It must differ from `PORT` |
| `proxy_protocol_from` | `PROXY_PROTOCOL_FROM` | Empty | Addresses or CIDR ranges of load balancers whose connections start with a PROXY protocol header, version 1 or 2, naming the client |

The shutdown timeout counts from the end of the drain: with `SHUTDOWN_DRAIN_SECONDS=10`
and `SHUTDOWN_TIMEOUT_SECONDS=25`, a process may take 35 seconds to stop, so give the
orchestrator a longer grace period than that.

---

### Server Defaults by Environment

| Setting | Development | Test | Production |
|---------|-------------|------|------------|
| Port | `Defaults::port` or `PORT` | `Defaults::port` or `PORT` | `Defaults::production_port` if set, else `Defaults::port`, or `PORT` |
| Binding | `localhost` | `localhost` | `0.0.0.0` |
| Compression | Off | Off | On |
| Request timeout | Off | Off | 60 seconds |
| HSTS | Off | Off | On |
| Content Security Policy | None | None | `default-src 'none'; frame-ancestors 'none'` |
| CORS | Any origin | Any origin | None until listed |
| Log level | `debug` | `warn` | `info` |
| Log format | `compact` | `compact` | `json` |
| Logging to stdout | On | Off | On |
| Database pool | 1 to `Defaults::max_connections` | 1 to `Defaults::max_connections` | 2 to 20 |
| Migrate at boot | `Defaults::auto_migrate` | `Defaults::auto_migrate` | Off |
| Max connections | 10,000 | 10,000 | 10,000 |

---

## HTTP Configuration

### `Http` Struct Fields

| Field | Environment Variable | Default | Description |
|-------|---------------------|---------|-------------|
| `body_limit` | `HTTP_REQUEST_BODY_LIMIT_BYTE_COUNT` | 2,000,000 bytes | Largest accepted request body, counted on decoded bytes |
| `timeout_seconds` | `REQUEST_TIMEOUT_SECONDS` | 0 (off) in dev/test, 60 in prod | Request timeout: a `408`, or a `504` for a method that may have written. `0` turns it off |
| `hsts` | `HTTP_HSTS` | `false` in dev/test, `true` in prod | Send `Strict-Transport-Security` |
| `hsts_max_age` | `HSTS_MAX_AGE_SECONDS` | 31,536,000 (1 year) | HSTS header max-age |
| `compression` | `HTTP_COMPRESSION` | `false` in dev/test, `true` in prod | Compress responses |
| `csp` | `HTTP_CONTENT_SECURITY_POLICY` | None in dev/test, `default-src 'none'; frame-ancestors 'none'` in prod | The `content-security-policy` header. Blank sends none |
| `permissions_policy` | `HTTP_PERMISSIONS_POLICY` | A deny-list, in every environment | The `permissions-policy` header. Blank sends none |
| `cors_origins` | `CORS_ALLOWED_ORIGINS` | All origins in dev/test, none in prod | CORS allowed origins, comma-separated |
| `trusted_proxies` | `TRUSTED_PROXIES` | Empty | Proxies whose `X-Forwarded-For` entries are believed |
| `log_tenant` | `HTTP_LOG_TENANT` | `false` | Put the verified tenant on the request span |
| `timeout_overrides` | N/A, set in code | Empty | Per-route timeout overrides, each matched on the whole path |
| `cross_site_paths` | N/A, set in code | Empty | Paths where the cross-site write guard lets a cross-site write through, matched exactly, or as a prefix when one ends `/*` |

`Defaults` can also set the request timeout, CORS origins, HSTS, and compression for
every environment, with its `request_timeout_seconds`, `cors_origins`, `hsts`, and
`compression` fields. A variable still overrides each.

---

### Security Headers

Every response carries `x-content-type-options: nosniff`, `x-frame-options: DENY`,
`referrer-policy: no-referrer`, `cross-origin-opener-policy: same-origin`, and
`cross-origin-resource-policy: same-origin`. A handler's own value for a header wins.
Three more are settings:

- **HSTS**, `HTTP_HSTS`: sends `strict-transport-security: max-age=31536000;
  includeSubDomains`, with the age from `HSTS_MAX_AGE_SECONDS`. It is on in production.
  Turn it off only for a service that is not behind TLS.
- **Content Security Policy**, `HTTP_CONTENT_SECURITY_POLICY`: production's default,
  `default-src 'none'; frame-ancestors 'none'`, suits a JSON API. A service that serves
  pages must name what they load. Blank sends no policy.
- **Permissions Policy**, `HTTP_PERMISSIONS_POLICY`: the default, in every environment,
  is `accelerometer=(), browsing-topics=(), camera=(), geolocation=(), gyroscope=(),
  magnetometer=(), microphone=(), payment=(), usb=()`. A service whose pages use one of
  these, such as the camera, names its own policy. Blank sends none.

```bash
# A service that serves its own pages and scripts
HTTP_CONTENT_SECURITY_POLICY="default-src 'self'; frame-ancestors 'none'"

# A page that uses the camera on its own origin
HTTP_PERMISSIONS_POLICY="camera=(self), microphone=(), geolocation=()"
```

A policy that is not a valid header value is refused at start, by name.

---

### CORS Configuration

**Development/Test**: Any origin is allowed by default.

**Production**: No CORS headers are sent until origins are explicitly listed.

```bash
# Allow specific origins
CORS_ALLOWED_ORIGINS=https://app.example.com,https://admin.example.com

# Allow all (refused in production!)
CORS_ALLOWED_ORIGINS=*
```

A listed origin may also write from another site: the cross-site write guard, which
refuses an unsafe method or a WebSocket upgrade from another site with `403`, lets it
through.

---

### Compression Configuration

Compression is enabled in production by default. Supported algorithms:
- Gzip
- Brotli
- Deflate
- Zstd, with the `zstd` feature, which is off by default as it builds the C zstd library

```bash
# Disable compression
HTTP_COMPRESSION=false
```

No variable chooses among the algorithms: the client's `accept-encoding` does. A
response that sets a cookie or says `no-store` is never compressed.

---

## Database Configuration

### Connection Settings

| Field | Environment Variable | Default | Description |
|-------|---------------------|---------|-------------|
| `uri` | `DB_URL`, or a file `DB_URL_FILE` names | A local database in dev/test, none in prod | Connection string. Setting both is refused in every environment |
| `min_connections` | `DB_MIN_CONNECTIONS` | 1, and 2 in prod, never more than the maximum | Minimum pool connections |
| `max_connections` | `DB_MAX_CONNECTIONS` | 10 or `Defaults::max_connections`, and 20 in prod | Maximum pool connections. `0` is invalid |
| `connect_timeout` | `DB_CONNECT_TIMEOUT` | 5000 ms | Connection timeout |
| `idle_timeout` | `DB_IDLE_TIMEOUT` | 600000 ms (10 min) | Idle connection timeout |
| `enable_logging` | `DB_LOGGING` | `false` | Log SQL statements |
| `statement_timeout_ms` | `DB_STATEMENT_TIMEOUT_MS` | `0`, none | Postgres `statement_timeout`, or MySQL `max_execution_time`, which stops only a read-only `SELECT`, on every connection |
| `application_name` | `DB_APPLICATION_NAME` | The database name stem | Postgres `application_name`, shown in `pg_stat_activity`. MySQL has none |
| `read_only` | `DB_READ_ONLY` | `false` | Open every Postgres or MySQL transaction read-only |
| `auto_migrate` | `DB_AUTO_MIGRATE` | `Defaults::auto_migrate`, `true` unless set, in dev/test; `false` in prod | Run migrations at boot |
| `dangerously_truncate` | N/A | `true` under `test` only | Empty the tables at boot. No variable sets it |

`DB_ALLOW_INSECURE` is a variable with no field: see below. With a SQLite database,
`DB_STATEMENT_TIMEOUT_MS` and `DB_READ_ONLY` are invalid rather than ignored.

---

### Pool setting support

`check` warns when a nonblank setting has no effect on the selected Axa pool.
The same rules apply for every database supported by that adapter.

| Adapter | DB_MIN_CONNECTIONS | DB_IDLE_TIMEOUT | DB_LOGGING |
|---|---|---|---|
| sqlx | Yes | Yes | No |
| SeaORM | Yes | Yes | Yes |
| Diesel | No | No | No |
| Toasty | No | Yes | No |

### Database URL by Environment

With `DB_URL` unset, development and test use a local database named for the database
stem in `Defaults` and the environment. Which one depends on the database feature:

| Database feature | Local URL in development |
|------------------|--------------------------|
| Postgres, or none | `postgres://postgres:postgres@localhost:5432/my_service_development` |
| MySQL | `mysql://root@localhost:3306/my_service_development` |
| SQLite | `sqlite://my_service_development.sqlite3?mode=rwc` |

Under `test` the name ends `_test`. Production has no default: with a database stem set
and no `DB_URL`, the boot fails with `DB_URL is required in production`.

**Production requirement**: `DB_URL` must demand TLS, with `sslmode` set to `require`,
`verify-ca`, or `verify-full` for Postgres, or `ssl-mode` set to `REQUIRED`, `VERIFY_CA`,
or `VERIFY_IDENTITY` for MySQL. A database on this machine, by loopback address, Unix
socket, or SQLite file, is exempt, if every host the URL names is on this machine, in its
address, `host`, and `hostaddr`. A `PGHOSTADDR` naming another machine is refused beside
it. `DB_ALLOW_INSECURE=true` lifts the rule.

`require` and `REQUIRED` encrypt without checking who answers. Only `verify-full` and
`VERIFY_IDENTITY` check that, so prefer them where the network is not your own.

---

### Connection Pool Settings

```rust
use axa::config::Defaults;

let defaults = Defaults {
    max_connections: 20,      // Max connections in pool, outside production
    connect_timeout: 10_000,   // 10 seconds
    idle_timeout: 300_000,    // 5 minutes
    ..Defaults::default()
};
```

Or via environment, which is the only way to change production's pool size:
```bash
DB_MAX_CONNECTIONS=20
DB_CONNECT_TIMEOUT=10000
DB_IDLE_TIMEOUT=300000
```

---

## Logging Configuration

### `Logger` Struct Fields

| Field | Environment Variable | Default | Description |
|-------|---------------------|---------|-------------|
| `level` | `LOG_LEVEL` | `debug` in dev, `warn` in test, `info` in prod | Log level |
| `format` | `LOG_FORMAT` | `compact` in dev/test, `json` in prod | Log format |
| `enable` | `LOG_ENABLE` | `true`, and `false` in test | Log to stdout |
| `override_filter` | `LOG_FILTER` | Unset | A filter that replaces the default one |
| `warnings` | N/A | Empty | Problems found while reading the settings, outside production |

The default filter shows the service itself, named by the first argument of
`logger::init`, and `axa`, `sea_orm_migration`, `tower_http`, and `sqlx::query`, each at
the level above.

---

### Log Levels

Valid values: `off`, `error`, `warn`, `info`, `debug`, `trace`

```bash
LOG_LEVEL=debug
LOG_LEVEL=info
```

---

### Log Formats

| Format | Description |
|--------|-------------|
| `compact` | One line for each event |
| `pretty` | Several lines for each event, for reading at a terminal |
| `json` | One JSON object for each event, for a log pipeline |

Colour is used only when stdout is a terminal.

```bash
LOG_FORMAT=json
LOG_FORMAT=compact
```

---

### RUST_LOG Integration

`logger::init` reads `RUST_LOG` itself, as a filter in `tracing`'s `EnvFilter` syntax.
When it is set and valid it replaces the filter, ahead of `LOG_FILTER` and `LOG_LEVEL`.
`LOG_FORMAT` and `LOG_ENABLE` still apply.

```bash
# Replace the filter
RUST_LOG=my_service=debug,tower_http=warn
```

A blank or invalid `RUST_LOG` is passed over, in production too: it is not one of the
settings `Config` reads, so it does not stop a boot and `check` does not print it. To
turn stdout logging off, set `LOG_ENABLE=false` or `LOG_LEVEL=off`.

---

## Worker Configuration

### `WorkerMode`

`WORKER_MODE` says how `BackgroundWorker::perform_later` runs a job. The value is the
mode's name, spelled exactly.

| Mode | Description | Default |
|------|-------------|---------|
| `BackgroundQueue` | Enqueue on the Postgres queue for a worker process | In every environment but `test` |
| `ForegroundBlocking` | Run the job inside the request | In `test` |
| `BackgroundAsync` | Spawn the job on the current runtime, with nothing kept if the process stops | Never |

```bash
WORKER_MODE=BackgroundAsync
```

---

## Proxy Configuration

### Trusted Proxies

| Field | Environment Variable | Default | Description |
|-------|---------------------|---------|-------------|
| `http.trusted_proxies` | `TRUSTED_PROXIES` | Empty (ignore `X-Forwarded-For`) | Comma-separated list of proxy IPs/CIDRs |

```bash
# Single IP
TRUSTED_PROXIES=10.0.0.1

# Multiple IPs
TRUSTED_PROXIES=10.0.0.1,10.0.0.2

# CIDR ranges
TRUSTED_PROXIES=10.0.0.0/24,172.16.0.0/12

# IPv6
TRUSTED_PROXIES=::1,2001:db8::/32
```

**Effect**: The client's address is the machine that connected, unless that machine is
a trusted proxy. Then axa:
1. Reads `X-Forwarded-For` from its last entry leftwards
2. Passes over each entry that is itself a trusted proxy
3. Takes the first entry that is not as the client's address

An entry the caller wrote itself sits to the left of the one the proxy appended, so it
is never reached. A list with any entry that cannot be read trusts no proxy, and is
refused in production.

### PROXY Protocol

| Field | Environment Variable | Default | Description |
|-------|---------------------|---------|-------------|
| `server.proxy_protocol_from` | `PROXY_PROTOCOL_FROM` | Empty (read no header) | Comma-separated list of load balancer IPs/CIDRs |

Set this for a load balancer that passes TCP through and names the client in a PROXY
protocol header, version 1 or 2, such as an AWS Network Load Balancer with the header
turned on.

```bash
PROXY_PROTOCOL_FROM=10.0.0.0/24
```

- A connection from a listed range must start with the header. One without it, or
  with a bad one, is closed.
- A connection from anywhere else is served with no header read, so a header it sends
  is not believed.
- The address the header names is the connection's address, which `TRUSTED_PROXIES`
  then applies to.
- The internal port, `INTERNAL_PORT`, takes no PROXY header from anyone, as probes and
  scrapes reach it directly.

Listing a range whose balancer does not send the header closes every connection from
it, so change the balancer and this setting together.

---

## All Environment Variables

Run the service's `check` command to print the effective value of each, with secrets
redacted, without touching the database.

### Core Variables

| Variable | Type | Required in Prod | Default | Description |
|----------|------|------------------|---------|-------------|
| `APP_ENV` | String | No | `development` (debug build) or `production` (release build) | Environment name |
| `PORT` | Number | No | 1241 | Server port |
| `BINDING` | String | No | `localhost` (dev) / `0.0.0.0` (prod) | Listening address |
| `HOST` | String | No | `http://localhost` | Public base URL |

### Server Variables

| Variable | Type | Required in Prod | Default | Description |
|----------|------|------------------|---------|-------------|
| `SHUTDOWN_TIMEOUT_SECONDS` | Number | No | 25 | How long requests and jobs have to finish at shutdown |
| `SHUTDOWN_DRAIN_SECONDS` | Number | No | 0 | How long to keep accepting connections, not ready, before that |
| `HTTP_REQUEST_HEADER_READ_TIMEOUT_SECONDS` | Number | No | 30 | Header read timeout |
| `KEEP_ALIVE_TIMEOUT_SECONDS` | Number | No | 75 | Idle connection timeout |
| `SEND_STALL_TIMEOUT_SECONDS` | Number | No | 60 | Send stall timeout |
| `MAX_CONNECTIONS` | Number | No | 10000 | Maximum connections open at once, on each listener |
| `INTERNAL_PORT` | Number | No | unset | A port for the health routes and `/metrics.prom` alone, refused by the main port |
| `PROXY_PROTOCOL_FROM` | String | No | (empty) | Comma-separated load balancer IPs/CIDRs that send a PROXY protocol header |

### HTTP Variables

| Variable | Type | Required in Prod | Default | Description |
|----------|------|------------------|---------|-------------|
| `HTTP_REQUEST_BODY_LIMIT_BYTE_COUNT` | Number | No | 2,000,000 | Request body limit |
| `REQUEST_TIMEOUT_SECONDS` | Number | No | 60 (prod) / 0 (dev) | Request timeout |
| `HTTP_COMPRESSION` | Boolean | No | `true` (prod) / `false` (dev) | Enable compression |
| `HTTP_HSTS` | Boolean | No | `true` (prod) / `false` (dev) | Send `Strict-Transport-Security` |
| `HSTS_MAX_AGE_SECONDS` | Number | No | 31,536,000 | HSTS max-age |
| `HTTP_CONTENT_SECURITY_POLICY` | String | No | `default-src 'none'; frame-ancestors 'none'` (prod) / none (dev) | Content Security Policy. Blank sends none |
| `HTTP_PERMISSIONS_POLICY` | String | No | A deny-list | Permissions Policy. Blank sends none |
| `CORS_ALLOWED_ORIGINS` | String | No | All (dev) / None (prod) | CORS allowed origins |
| `HTTP_LOG_TENANT` | Boolean | No | `false` | Put the verified tenant on the request span |

### Database Variables

| Variable | Type | Required in Prod | Default | Description |
|----------|------|------------------|---------|-------------|
| `DB_URL` | String | **Yes (if database configured)** | A local database (dev) | Connection string, or `DB_URL_FILE` naming a file that holds it |
| `DB_MIN_CONNECTIONS` | Number | No | 1 (dev) / 2 (prod) | Min pool connections |
| `DB_MAX_CONNECTIONS` | Number | No | 10 (dev) / 20 (prod) | Max pool connections |
| `DB_CONNECT_TIMEOUT` | Number | No | 5000 | Connection timeout (ms) |
| `DB_IDLE_TIMEOUT` | Number | No | 600000 | Idle timeout (ms) |
| `DB_LOGGING` | Boolean | No | `false` | Log SQL statements |
| `DB_STATEMENT_TIMEOUT_MS` | Number | No | `0` | Postgres or MySQL statement timeout (ms), `0` for none |
| `DB_APPLICATION_NAME` | String | No | Database name stem | Postgres application name: ASCII letters, digits, `_`, `.`, and `-`, at most 63 |
| `DB_READ_ONLY` | Boolean | No | `false` | Read-only Postgres or MySQL transactions |
| `DB_AUTO_MIGRATE` | Boolean | No | `false` (prod) / `true` (dev) | Auto-migrate at boot |
| `DB_ALLOW_INSECURE` | Boolean | No | `false` | Allow a `DB_URL` that does not demand TLS in prod |

### Logging Variables

| Variable | Type | Required in Prod | Default | Description |
|----------|------|------------------|---------|-------------|
| `LOG_ENABLE` | Boolean | No | `true` / `false` (test) | Log to stdout |
| `LOG_LEVEL` | String | No | `info` (prod) / `debug` (dev) / `warn` (test) | Log level |
| `LOG_FORMAT` | String | No | `json` (prod) / `compact` (dev) | Log format |
| `LOG_FILTER` | String | No | (not set) | A filter that replaces the default one |
| `RUST_LOG` | String | No | (not set) | A filter that replaces every other. Read by `logger::init`, and passed over when invalid |

### Worker Variables

| Variable | Type | Required in Prod | Default | Description |
|----------|------|------------------|---------|-------------|
| `WORKER_MODE` | String | No | `BackgroundQueue` / `ForegroundBlocking` (test) | Worker mode |

### Proxy Variables

| Variable | Type | Required in Prod | Default | Description |
|----------|------|------------------|---------|-------------|
| `TRUSTED_PROXIES` | String | No | (empty) | Comma-separated proxy IPs/CIDRs |

### Boolean Values

A Boolean is `1`, `true`, `yes`, or `on` for true, and `0`, `false`, `no`, or `off` for false,
in any case. Anything else is invalid: a typo for "on" must not read as "off".

### Renamed Variables

axa once read these names. Each is refused in production, and warned about elsewhere,
with a message naming the one to set:

| Old name | Set instead |
|----------|-------------|
| `DATABASE_URL` | `DB_URL` |
| `BODY_LIMIT_BYTES` | `HTTP_REQUEST_BODY_LIMIT_BYTE_COUNT` |
| `HEADER_READ_TIMEOUT_SECONDS` | `HTTP_REQUEST_HEADER_READ_TIMEOUT_SECONDS` |
| `HTTP_CSP` | `HTTP_CONTENT_SECURITY_POLICY` |
| `LOCO_ENV` | `APP_ENV` |

### Other Variables

`AXA_DESTROY_DATA=true` is needed, in development or test only, before a command that
destroys data, such as `db reset`, will run. `AXA_TEST_DB_URL` is read by `axa-test`, not
by a service.

---

## Configuration Validation

In production and production-like environments, axa **fails closed** on invalid configuration:

```bash
# These will cause boot failure in production:

# Invalid number
REQUEST_TIMEOUT_SECONDS=abc

# Out of range
PORT=70000

# Unknown flag value
HTTP_COMPRESSION=maybe

# Missing required database URL
# (when service has a database configured)
DB_URL=
```

In development and test, an invalid value falls back to its default, and
`logger::init` writes a warning to stderr. Two mistakes stop the boot in every
environment: `DB_URL` and `DB_URL_FILE` both set, and a `DB_URL_FILE` that cannot be read.

A task, built with `Config::for_task`, does not listen, so it does not read the
listener's settings and is not refused for one of them. It still reads the database,
logging, and worker settings.

---

## A Service's Own Settings

`config::Settings` reads a service's own variables with the same rules: a blank value
counts as unset, an invalid one is a problem, every problem is named at once, and no
secret is quoted. `finish` refuses a production-like boot with any problem, and elsewhere
gives the problems back as warnings.

```rust
use axa::{Environment, config::Settings};

let environment = Environment::from_env();
let settings = Settings::from_env(&environment);
let upstream = settings.required("UPSTREAM_URL");
let retries: u32 = settings.parsed("UPSTREAM_RETRIES", 3);
let token = settings.required_secret("UPSTREAM_TOKEN");
for warning in settings.finish()? {
    tracing::warn!("{warning}");
}
```

A secret, read with `secret` or `required_secret`, may instead come from a file that
`{NAME}_FILE` names, as a mounted Kubernetes or Docker secret is. The file's last line
ending is dropped. Setting both `NAME` and `NAME_FILE`, or naming a file that cannot be
read, is a problem. `DB_URL` reads the same way, from `DB_URL_FILE`, and either mistake
there stops the boot in every environment.

A setting the service once read under another name is noted with
`settings.renamed("UPSTREAM_HOST", Some("UPSTREAM_URL"))`, which, like any problem, is
refused in production and a warning elsewhere. Where the service's rule is that an old
name never boots, in development and tests too, use `settings.retired(..)` in its place.
`settings.refuse(sentence)` notes any problem that way.

---

## Configuration Precedence

axa resolves a setting in this order, highest first:

1. **The command line**, for the binding and port only: `start --binding` and
   `start --port`, and `health --port`, applied with `Config::apply_cli`
2. **Environment variables** (e.g., `PORT=8080`)
3. **Service defaults**, the fields a service sets in `Defaults`
4. **axa defaults**, from `Defaults::default()`, some of which differ by environment,
   such as compression being on in production

---

## Testing Configuration

Use `Config::from_lookup` to test configuration without touching the process environment:

```rust
use axa::{Environment, config::{Config, Defaults}};

#[test]
fn test_production_config() {
    let environment = Environment::Production;

    let config = Config::from_lookup(
        &environment,
        &Defaults::default(),
        |name| match name {
            // A database on this machine needs no TLS, in production too.
            "DB_URL" => Some("postgres://user:pass@localhost/db".to_string()),
            _ => None,
        },
    ).unwrap();

    assert!(environment.is_production_like());
    assert_eq!(config.database.uri, "postgres://user:pass@localhost/db");
    assert!(config.http.hsts);
    assert_eq!(config.server.binding, "0.0.0.0");
}
```

---

## Configuration Warnings

Outside production, the problems found while reading the settings are kept in
`config.logger.warnings`, and `logger::init` writes each to stderr, where neither a log
level nor `LOG_ENABLE=false` can hide it. In production the list is always empty, as
any problem stops the boot. To check them in code:

```rust
use axa::{Environment, config::{Config, Defaults}};

let environment = Environment::from_env();
let config = Config::from_env(&environment, &Defaults::default())?;

// Check for warnings
if !config.logger.warnings.is_empty() {
    eprintln!("Configuration warnings:");
    for warning in &config.logger.warnings {
        eprintln!("  - {}", warning);
    }
}
```

---

## Debug Output

`Config::settings` gives the effective settings as `(variable, value)` pairs that are
safe to print: a password in a URL, and the value of any name that looks like a
secret, is replaced with `[redacted]`. The `check` command prints the same list.

<!-- listing: continues -->
```rust
for (name, value) in config.settings() {
    println!("{name}={value}");
}
```

`Config` also implements `Debug`, which hides the password in `DB_URL`.

---

## Complete Example

```rust
use axa::{Environment, config::{Config, Defaults, MB}, logger, prelude::*, server};

#[tokio::main]
async fn main() -> Result<()> {
    // 1. Define defaults
    let defaults = Defaults {
        database: "", // No database. Name one, and production requires DB_URL
        port: 3000,
        production_port: Some(8080),
        body_limit: 10 * MB,
        ..Defaults::default()
    };

    // 2. Load environment and configuration
    let environment = Environment::from_env();
    let config = Config::from_env(&environment, &defaults)?;

    // 3. Initialize logging, which also writes any configuration warnings to stderr
    logger::init("my_service", &config.logger);

    // 4. Create the context, which takes the config, so keep the server settings first
    let server_config = config.server.clone();
    let ctx = AppContext::new(environment, (), config);
    let router = AppRoutes::with_default_routes()
        .into_app(ctx)?;

    // 5. Serve until SIGTERM or Ctrl-C
    server::serve(router, &server_config).await
}
```

---

## See Also

- [Quick Start](../quickstart/index.md) - A first service, step by step
- [Feature Selection](../features/index.md) - Which features to turn on
- [Examples](../examples/index.md) - Patterns that compile
- [Security checklist](../../help/security-checklist/index.md) - What to check before production
- [Documentation index](../README.md) - Every guide
