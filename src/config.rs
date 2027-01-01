//! Service configuration, from the process environment.
//!
//! There are no config files. A service states its defaults in code with
//! [`Defaults`], and the environment overrides them. Production has no
//! default database, so a missing `DB_URL` fails at boot.
//!
//! A setting that is set but makes no sense is a mistake, and a silent default
//! would hide it: `HTTP_HSTS=tru` must not turn HSTS off. So in a
//! production-like environment it stops the boot, with an error naming the
//! variable. Elsewhere the default applies, and the problem is kept in
//! [`Logger::warnings`] for [`logger::init`] to write out. A blank value counts
//! as unset, because that is what a compose file sends for an unset variable.

use std::{
    cell::{Cell, RefCell},
    fmt,
};

use crate::{
    Environment, Error, Result,
    cli::{Cli, Command},
    client::ProxyNet,
    logger,
    worker::WorkerMode,
};

/// The default port: a=1, x=24, a=1.
pub const DEFAULT_PORT: u16 = 1241;

/// How long browsers keep to HTTPS unless `HSTS_MAX_AGE_SECONDS` says otherwise: one year.
pub const DEFAULT_HSTS_MAX_AGE: u64 = 31_536_000;

/// Production's policy unless `HTTP_CONTENT_SECURITY_POLICY` says otherwise. It suits a JSON API: a service that
/// serves pages must name what they load.
pub const DEFAULT_CSP: &str = "default-src 'none'; frame-ancestors 'none'";

/// The `permissions-policy` unless `HTTP_PERMISSIONS_POLICY` says otherwise: no camera,
/// microphone, location, payment, USB, sensors, or ad topics, for any origin.
pub const DEFAULT_PERMISSIONS_POLICY: &str = "accelerometer=(), browsing-topics=(), camera=(), \
     geolocation=(), gyroscope=(), magnetometer=(), microphone=(), payment=(), usb=()";

/// How long to wait for a database connection, unless a service or
/// `DB_CONNECT_TIMEOUT` says otherwise: five seconds, in milliseconds.
pub const DEFAULT_CONNECT_TIMEOUT: u64 = 5_000;

/// How long an idle database connection stays open, unless a service or
/// `DB_IDLE_TIMEOUT` says otherwise: ten minutes, in milliseconds.
pub const DEFAULT_IDLE_TIMEOUT: u64 = 600_000;

/// One megabyte, as a body limit.
pub const MB: usize = 1_000_000;

/// A service's own defaults.
#[derive(Debug, Clone)]
pub struct Defaults {
    /// Database name stem: `person_service` gives `person_service_test`.
    pub database: &'static str,
    /// Port when `PORT` is unset.
    pub port: u16,
    /// Port when `PORT` is unset in production, if different.
    pub production_port: Option<u16>,
    /// Largest accepted request body, in bytes.
    pub body_limit: usize,
    /// Pool size outside production.
    pub max_connections: u32,
    /// Database connection timeout, in milliseconds.
    pub connect_timeout: u64,
    /// Database idle timeout, in milliseconds.
    pub idle_timeout: u64,
    /// Whether to migrate at boot outside production. Turn this off for a
    /// service that shares a database it does not own. Production never does
    /// unless `DB_AUTO_MIGRATE` says so.
    pub auto_migrate: bool,
    /// The request time limit in seconds, `0` for none, unless
    /// `REQUEST_TIMEOUT_SECONDS` says otherwise. `None` is axa's: 60 in production and
    /// none elsewhere. A number here holds in every environment.
    pub request_timeout_seconds: Option<u64>,
    /// The CORS origins, unless `CORS_ALLOWED_ORIGINS` says otherwise. `None` is axa's:
    /// none in production and `*` elsewhere. Production refuses `*` from here too.
    pub cors_origins: Option<&'static [&'static str]>,
    /// Whether to send HSTS, unless `HTTP_HSTS` says otherwise. `None` is axa's: on in
    /// production and off elsewhere.
    pub hsts: Option<bool>,
    /// Whether to compress answers, unless `HTTP_COMPRESSION` says otherwise. `None` is
    /// axa's: on in production and off elsewhere.
    pub compression: Option<bool>,
}

impl Default for Defaults {
    fn default() -> Self {
        Self {
            database: "app",
            port: DEFAULT_PORT,
            production_port: None,
            body_limit: 2 * MB,
            max_connections: 10,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            idle_timeout: DEFAULT_IDLE_TIMEOUT,
            auto_migrate: true,
            request_timeout_seconds: None,
            cors_origins: None,
            hsts: None,
            compression: None,
        }
    }
}

/// HTTP server settings.
#[derive(Debug, Clone)]
pub struct Server {
    /// Listening port.
    pub port: u16,
    /// Listening address.
    pub binding: String,
    /// Public base URL.
    pub host: String,
    /// How long, once told to stop, to wait for requests and jobs to finish. `0`
    /// waits for as long as they take. For requests, it counts from the end of the
    /// drain.
    pub shutdown_timeout_seconds: u64,
    /// How long, once told to stop, to keep accepting connections while
    /// `/_health/ready` answers `503`, so that an orchestrator takes the service out of
    /// rotation before it stops listening. `0`, the default, stops listening at once.
    pub shutdown_drain_seconds: u64,
    /// How long a client has to send a request's headers. `0` allows for ever.
    pub header_read_timeout_seconds: u64,
    /// How long an idle connection is kept for a next request. Keep this longer than
    /// the idle timeout of any load balancer in front. `0` keeps it for ever.
    pub keep_alive_timeout_seconds: u64,
    /// How long a client that has stopped reading may hold up a response, counted from
    /// the first write it blocks. Any write that goes through starts this again, so a
    /// slow client is not cut off, and a handler with nothing to send is not affected.
    /// `0` waits for ever.
    pub send_stall_timeout_seconds: u64,
    /// The most connections open at once on each listener, the internal port having
    /// its own. More wait to be accepted.
    pub max_connections: usize,
    /// A second port, `INTERNAL_PORT`, for the health routes and metrics alone, which
    /// the main port then refuses. `None`, the default, serves them on the main port.
    pub internal_port: Option<u16>,
    /// Load balancers, from `PROXY_PROTOCOL_FROM`, whose connections start with a PROXY
    /// protocol header, version 1 or 2, naming the client. A connection from one of these
    /// without a header is closed, and one from anywhere else is served without reading
    /// one. Empty, the default, reads none.
    pub proxy_protocol_from: Vec<ProxyNet>,
}

/// How long a client has to send a request's headers unless
/// `HTTP_REQUEST_HEADER_READ_TIMEOUT_SECONDS` says otherwise.
pub const DEFAULT_HEADER_READ_TIMEOUT_SECONDS: u64 = 30;

/// How long an idle connection is kept unless `KEEP_ALIVE_TIMEOUT_SECONDS` says
/// otherwise. It beats the 60 seconds many load balancers keep a connection idle.
pub const DEFAULT_KEEP_ALIVE_TIMEOUT_SECONDS: u64 = 75;

/// How long a client that has stopped reading may hold up a response unless
/// `SEND_STALL_TIMEOUT_SECONDS` says otherwise.
pub const DEFAULT_SEND_STALL_TIMEOUT_SECONDS: u64 = 60;

/// How long shutdown waits unless `SHUTDOWN_TIMEOUT_SECONDS` says otherwise. It
/// sits under an orchestrator's usual 30 seconds before it kills a process.
pub const DEFAULT_SHUTDOWN_TIMEOUT_SECONDS: u64 = 25;

/// Logging settings.
#[derive(Debug, Clone)]
pub struct Logger {
    /// Whether to log to stdout.
    pub enable: bool,
    /// Minimum level.
    pub level: logger::LogLevel,
    /// Output format.
    pub format: logger::Format,
    /// A full `EnvFilter` string that replaces the default filter.
    pub override_filter: Option<String>,
    /// Problems found while reading the settings. Always empty in a
    /// production-like environment, where a problem stops the boot.
    pub warnings: Vec<String>,
}

/// Database settings. `Debug` hides any password in the connection string.
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is a switch of its own, read from a variable of its own"
)]
#[derive(Clone)]
pub struct Database {
    /// Connection string. Empty for a service with no database.
    pub uri: String,
    /// Smallest pool size.
    pub min_connections: u32,
    /// Largest pool size.
    pub max_connections: u32,
    /// Connection timeout, in milliseconds.
    pub connect_timeout: u64,
    /// Idle timeout, in milliseconds.
    pub idle_timeout: u64,
    /// Log every statement.
    pub enable_logging: bool,
    /// Run migrations at boot. Off in production.
    pub auto_migrate: bool,
    /// Empty the tables at boot. Only ever on under `test`.
    pub dangerously_truncate: bool,
    /// A statement timeout on every connection, in milliseconds, from
    /// `DB_STATEMENT_TIMEOUT_MS`: Postgres's `statement_timeout`, or `MySQL`'s
    /// `max_execution_time`, which stops only a read-only `SELECT`. `0`, the default,
    /// sets none.
    pub statement_timeout_ms: u64,
    /// Postgres's `application_name` on every connection, from `DB_APPLICATION_NAME`,
    /// or the database name stem in [`Defaults`]. Empty sets none. `MySQL` has no
    /// session setting for it, and none of its drivers here sends the
    /// `program_name` connection attribute, so `MySQL` connections go without.
    pub application_name: String,
    /// Open every transaction read-only, from `DB_READ_ONLY`, as for a read replica:
    /// Postgres's `default_transaction_read_only`, or `MySQL`'s
    /// `transaction_read_only`.
    pub read_only: bool,
}

/// A timeout for the route at one path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeoutOverride {
    /// The whole path, such as `/api/import`, matched exactly, trailing slashes aside:
    /// `/import` does not cover `/api/import`. The name is from when it was a suffix.
    pub path_suffix: String,
    /// The timeout, in seconds. `0` turns it off for these routes.
    pub seconds: u64,
}

/// HTTP middleware settings.
#[derive(Debug, Clone)]
pub struct Http {
    /// Largest accepted request body, in bytes.
    pub body_limit: usize,
    /// Gzip, Brotli, and deflate response compression, and Zstd with the `zstd` feature.
    pub compression: bool,
    /// Per-request timeout, in seconds. `0` turns it off.
    pub timeout_seconds: u64,
    /// Routes with their own timeout, checked in order. Set these in code,
    /// for a route such as a large upload that legitimately takes longer.
    pub timeout_overrides: Vec<TimeoutOverride>,
    /// Paths where the cross-site write guard lets a cross-site request through, such
    /// as an identity provider's `form_post` callback. Each is matched exactly, or, when
    /// it ends `/*`, such as `/forms/*`, as a prefix of the paths below it. `/*` alone is
    /// refused. Set these in code, and only for routes that check the request some
    /// other way.
    pub cross_site_paths: Vec<String>,
    /// Origins allowed by CORS. `["*"]` allows any and is refused in
    /// production-like environments. Empty sends no CORS headers.
    pub cors_origins: Vec<String>,
    /// Send `Strict-Transport-Security`.
    pub hsts: bool,
    /// How long browsers keep to HTTPS, in seconds.
    pub hsts_max_age: u64,
    /// The `content-security-policy`, if any.
    pub csp: Option<String>,
    /// The `permissions-policy`, if any.
    pub permissions_policy: Option<String>,
    /// Put the caller's tenant on the request span, so every log line for the request
    /// carries it, from `HTTP_LOG_TENANT`, off unless set. The auth crates' guards
    /// record the tenant they verified, and nothing else does. It is never a metrics
    /// label, as every new tenant would be a new series.
    pub log_tenant: bool,
    /// Proxies whose `X-Forwarded-For` entries are believed. Empty ignores the header.
    pub trusted_proxies: Vec<ProxyNet>,
}

impl fmt::Debug for Database {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Named one by one, so that a new field cannot print without a decision.
        let Self {
            uri,
            min_connections,
            max_connections,
            connect_timeout,
            idle_timeout,
            enable_logging,
            auto_migrate,
            dangerously_truncate,
            statement_timeout_ms,
            application_name,
            read_only,
        } = self;
        f.debug_struct("Database")
            .field("uri", &redact("DB_URL", uri))
            .field("min_connections", min_connections)
            .field("max_connections", max_connections)
            .field("connect_timeout", connect_timeout)
            .field("idle_timeout", idle_timeout)
            .field("enable_logging", enable_logging)
            .field("auto_migrate", auto_migrate)
            .field("dangerously_truncate", dangerously_truncate)
            .field("statement_timeout_ms", statement_timeout_ms)
            .field("application_name", application_name)
            .field("read_only", read_only)
            .finish()
    }
}

/// All service configuration.
#[derive(Debug, Clone)]
pub struct Config {
    /// HTTP server.
    pub server: Server,
    /// Logging.
    pub logger: Logger,
    /// Database.
    pub database: Database,
    /// HTTP middleware.
    pub http: Http,
    /// How background jobs run.
    pub workers: WorkerMode,
}

/// What stands in for a secret in anything printed.
pub const REDACTED: &str = "[redacted]";

/// Words that make a name secret-shaped.
const SECRET_WORDS: [&str; 11] = [
    "SECRET",
    "PASS",
    "PWD",
    "TOKEN",
    "KEY",
    "CREDENTIAL",
    "PRIVATE",
    "AUTH",
    "COOKIE",
    "SALT",
    "SIGNATURE",
];

/// Whether `name` looks like it holds a secret. It errs towards yes, because
/// the cost of a wrong yes is one hidden value.
fn secret_shaped(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    SECRET_WORDS.iter().any(|word| name.contains(word))
}

/// Where the `@` that ends a URL's user and password is, in what follows `://`. It
/// takes the last `@`, because a password may hold `/`, `?`, `#`, or `@` unescaped. An
/// `@` in the value of a query's pair, as in `h/db?email=a@example.com`, is not one,
/// but only where what comes before the query can be a host and a path. After an
/// earlier `@` that takes a path, as a bare word there may be the rest of a password.
fn userinfo_end(rest: &str) -> Option<usize> {
    let last = rest.rfind('@')?;
    let (head, tail) = rest.split_at(rest.find(['?', '#']).unwrap_or(rest.len()));
    if !tail.contains('@') {
        return Some(last);
    }
    let authority = head.split('/').next().unwrap_or("");
    let is_host = authority.ends_with(']')
        || authority
            .rsplit_once(':')
            .is_none_or(|(_, port)| port.bytes().all(|byte| byte.is_ascii_digit()));
    let in_values = tail.starts_with('?')
        && tail
            .split(['?', '&', '#'])
            .filter(|pair| pair.contains('@'))
            .all(|pair| {
                pair.split_once('=')
                    .is_some_and(|(name, _)| !name.contains('@'))
            });
    let has_path_after_userinfo = head
        .rsplit_once('@')
        .is_some_and(|(_, host)| host.contains('/'));
    if in_values && (has_path_after_userinfo || (!head.contains('@') && is_host)) {
        head.rfind('@')
    } else {
        Some(last)
    }
}

/// Hide the password in `scheme://user:password@host`, or the whole of
/// `scheme://token@host`: see [`userinfo_end`].
fn redact_userinfo(value: &str) -> String {
    let Some((scheme, rest)) = value.split_once("://") else {
        return value.to_string();
    };
    let Some(at) = userinfo_end(rest) else {
        return value.to_string();
    };
    let (userinfo, host) = rest.split_at(at);
    match userinfo.split_once(':') {
        Some((user, _)) => format!("{scheme}://{user}:{REDACTED}{host}"),
        None => format!("{scheme}://{REDACTED}{host}"),
    }
}

/// Where a value of a `key=value` pair ends, which depends on how the pairs are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    /// A URL's query, where `&` ends a value.
    Url,
    /// `key=value;key=value`, where `;` ends a value.
    Semicolon,
    /// `key=value key=value`, where whitespace ends a value.
    Keyword,
    /// A `;` that may be a separator or part of a value.
    Unsure,
}

/// The [`Form`] of `value`, decided for the whole of it before any pair is read.
fn form_of(value: &str) -> Form {
    let url = value.trim_start().split_once("://").filter(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-' | ':'))
    });
    // A URL with `;` properties, as a JDBC one, has a `;` before any query.
    let properties = url.is_some_and(|(_, rest)| {
        rest.find(';')
            .is_some_and(|at| rest.find('?').is_none_or(|query| at < query))
    });
    if url.is_some() && !properties {
        Form::Url
    } else if !value.contains(';') {
        Form::Keyword
    } else if value
        .split(';')
        .skip(usize::from(properties))
        .all(is_property)
    {
        Form::Semicolon
    } else {
        Form::Unsure
    }
}

/// Whether `segment`, between two `;`, can only be one property of a `;`-delimited string,
/// and not part of a value of a keyword string.
fn is_property(segment: &str) -> bool {
    if segment.trim().is_empty() {
        return true;
    }
    let Some((key, value)) = segment.split_once('=') else {
        return false;
    };
    let mut words = key.split_ascii_whitespace();
    let after_another = words.next().and_then(|_| words.next_back());
    let keyword = after_another.is_some_and(|word| {
        [
            "application_name",
            "connect_timeout",
            "dbname",
            "host",
            "hostaddr",
            "port",
            "sslmode",
            "sslrootcert",
        ]
        .contains(&word)
    });
    !keyword
        && !value
            .split_ascii_whitespace()
            .skip(1)
            .any(|word| word.contains('='))
}

/// How much of `rest`, which starts at a secret value, to hide. Where it cannot be told
/// that the value has ended, that is all of it.
fn secret_len(form: Form, rest: &str) -> usize {
    let all = rest.len();
    let (end, more_of_it) = match form {
        Form::Unsure => return all,
        Form::Semicolon => return rest.find(';').unwrap_or(all),
        Form::Url => {
            let Some((value, after)) = rest.split_once('&') else {
                return all;
            };
            let next = after.split('&').find(|pair| !pair.is_empty());
            (value.len(), next.is_some_and(|pair| !pair.contains('=')))
        }
        Form::Keyword => {
            let Some(end) = rest.find(|c: char| c.is_ascii_whitespace()) else {
                return all;
            };
            let next = rest.split_at(end).1.trim_ascii_start();
            let after_key =
                next.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '_');
            let is_pair =
                after_key.len() < next.len() && after_key.trim_ascii_start().starts_with('=');
            (end, !next.is_empty() && !is_pair)
        }
    };
    if more_of_it { all } else { end }
}

/// Write a secret value, which starts `rest` after any blanks, as [`REDACTED`], and give
/// what follows it.
fn redact_value<'a>(form: Form, rest: &'a str, out: &mut String) -> &'a str {
    let value = rest.trim_start_matches([' ', '\t']);
    if let Some(blanks) = rest.strip_suffix(value) {
        out.push_str(blanks);
    }
    out.push_str(REDACTED);
    value.split_at(secret_len(form, value)).1
}

fn redact_pairs(value: &str) -> String {
    let form = form_of(value);
    let mut out = String::new();
    let mut rest = value;
    // Keys are looked for between any of the separators, and a secret value then ends
    // only where its form says.
    while !rest.is_empty() {
        let sep_len = rest
            .find(|c: char| !c.is_ascii_whitespace() && !matches!(c, '?' | '&' | ';' | ','))
            .unwrap_or(rest.len());
        let (sep, after_sep) = rest.split_at(sep_len);
        out.push_str(sep);
        rest = after_sep;
        if rest.is_empty() {
            break;
        }
        let tok_end = rest
            .find(|c: char| c.is_ascii_whitespace() || matches!(c, '?' | '&' | ';' | ','))
            .unwrap_or(rest.len());
        let (token, after_tok) = rest.split_at(tok_end);
        if let Some((key, _)) = token.split_once('=') {
            if secret_shaped(key) {
                out.push_str(key);
                out.push('=');
                let (_, after_eq) = rest.split_at(key.len());
                let after_eq = after_eq.strip_prefix('=').unwrap_or(after_eq);
                rest = redact_value(form, after_eq, &mut out);
            } else {
                out.push_str(token);
                rest = after_tok;
            }
            continue;
        }
        let ws_len = after_tok
            .find(|c: char| c != ' ' && c != '\t')
            .unwrap_or(after_tok.len());
        let (ws, after_ws) = after_tok.split_at(ws_len);
        if let Some(after_eq) = after_ws.strip_prefix('=') {
            out.push_str(token);
            out.push_str(ws);
            out.push('=');
            rest = if secret_shaped(token) {
                redact_value(form, after_eq, &mut out)
            } else {
                after_eq
            };
        } else {
            out.push_str(token);
            rest = after_tok;
        }
    }
    out
}

/// `value` as it is safe to print for the setting `name`. A secret-shaped name
/// hides the whole value. Otherwise a password in a URL, and any secret-shaped
/// `key=value` pair, are hidden. A quoted or braced value could hold a separator, so one
/// that mentions a secret at all is hidden whole.
///
/// # Examples
///
/// ```
/// use axa::config::redact;
///
/// assert_eq!(redact("API_TOKEN", "abc"), "[redacted]");
/// assert_eq!(
///     redact("DB_URL", "postgres://me:hunter2@db/app"),
///     "postgres://me:[redacted]@db/app"
/// );
/// assert_eq!(redact("PORT", "8000"), "8000");
/// ```
#[must_use]
pub fn redact(name: &str, value: &str) -> String {
    if secret_shaped(name) || (value.contains(['\'', '"', '{', '}']) && secret_shaped(value)) {
        return REDACTED.to_string();
    }
    redact_pairs(&redact_userinfo(value))
}

/// The database settings, from `DB_` variables.
fn database<F: Fn(&str) -> Option<String>>(
    vars: &Settings<F>,
    defaults: &Defaults,
    environment: &Environment,
    uri: String,
) -> Database {
    let production = environment.is_production_like();
    let test = *environment == Environment::Test;
    let (min_connections, max_connections) = pool_size(vars, defaults, production);
    Database {
        uri,
        min_connections,
        max_connections,
        connect_timeout: vars.parsed("DB_CONNECT_TIMEOUT", defaults.connect_timeout),
        idle_timeout: vars.parsed("DB_IDLE_TIMEOUT", defaults.idle_timeout),
        enable_logging: vars.flag("DB_LOGGING", false),
        auto_migrate: vars.flag("DB_AUTO_MIGRATE", defaults.auto_migrate && !production),
        dangerously_truncate: test,
        statement_timeout_ms: vars.parsed("DB_STATEMENT_TIMEOUT_MS", 0),
        application_name: application_name(vars, defaults.database),
        read_only: vars.flag("DB_READ_ONLY", false),
    }
}

/// Whether `name` is an application name Postgres keeps as it is: ASCII letters,
/// digits, `_`, `.`, and `-`, from 1 to 63 bytes.
fn is_application_name(name: &str) -> bool {
    (1..=63).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
}

/// `DB_APPLICATION_NAME`, or the database name stem, which names the service, when it
/// is one Postgres keeps as it is. A set name that is not is a problem.
fn application_name<F: Fn(&str) -> Option<String>>(vars: &Settings<F>, stem: &str) -> String {
    match vars.optional("DB_APPLICATION_NAME") {
        Some(name) if is_application_name(name.trim()) => name.trim().to_string(),
        Some(name) => {
            vars.invalid(
                "DB_APPLICATION_NAME",
                &name,
                "ASCII letters, digits, `_`, `.`, and `-`, at most 63",
            );
            String::new()
        }
        None if is_application_name(stem) => stem.to_string(),
        None => String::new(),
    }
}

/// A statement timeout or read-only mode works only on Postgres and `MySQL`, so asking
/// for either with `SQLite` is a problem, rather than a setting silently ignored.
#[cfg(any(
    axa_db = "sqlite_sqlx",
    axa_db = "sqlite_seaorm",
    axa_db = "sqlite_diesel"
))]
fn session_settings_need_postgres_or_mysql<F: Fn(&str) -> Option<String>>(
    vars: &Settings<F>,
    database: &Database,
) {
    if database.statement_timeout_ms > 0 || database.read_only {
        vars.problem(
            "DB_STATEMENT_TIMEOUT_MS and DB_READ_ONLY work only with a Postgres or MySQL \
             database"
                .to_string(),
        );
    }
}

#[cfg(not(any(
    axa_db = "sqlite_sqlx",
    axa_db = "sqlite_seaorm",
    axa_db = "sqlite_diesel"
)))]
fn session_settings_need_postgres_or_mysql<F: Fn(&str) -> Option<String>>(
    _vars: &Settings<F>,
    _database: &Database,
) {
}

/// Settings `axa` once read under another name, and the name it reads now, or `None`
/// for one it reads no longer. [`Config::from_lookup`] refuses each in production and
/// warns about it elsewhere, as [`Settings::renamed`] says.
pub const RENAMED: &[(&str, Option<&str>)] = &[
    ("DATABASE_URL", Some("DB_URL")),
    (
        "BODY_LIMIT_BYTES",
        Some("HTTP_REQUEST_BODY_LIMIT_BYTE_COUNT"),
    ),
    (
        "HEADER_READ_TIMEOUT_SECONDS",
        Some("HTTP_REQUEST_HEADER_READ_TIMEOUT_SECONDS"),
    ),
    ("HTTP_CSP", Some("HTTP_CONTENT_SECURITY_POLICY")),
    ("LOCO_ENV", Some("APP_ENV")),
];

/// The settings only a listening server uses, which a task does not read: see
/// [`Config::for_task_from_lookup`]. `HOST` is not one, as a task may build links with it.
pub const LISTENER_ONLY: &[&str] = &[
    "PORT",
    "BINDING",
    "INTERNAL_PORT",
    "PROXY_PROTOCOL_FROM",
    "HTTP_REQUEST_HEADER_READ_TIMEOUT_SECONDS",
    "KEEP_ALIVE_TIMEOUT_SECONDS",
    "SEND_STALL_TIMEOUT_SECONDS",
    "MAX_CONNECTIONS",
    "SHUTDOWN_TIMEOUT_SECONDS",
    "SHUTDOWN_DRAIN_SECONDS",
    "HTTP_REQUEST_BODY_LIMIT_BYTE_COUNT",
    "HTTP_COMPRESSION",
    "REQUEST_TIMEOUT_SECONDS",
    "CORS_ALLOWED_ORIGINS",
    "TRUSTED_PROXIES",
    "HTTP_HSTS",
    "HSTS_MAX_AGE_SECONDS",
    "HTTP_CONTENT_SECURITY_POLICY",
    "HTTP_PERMISSIONS_POLICY",
    "HTTP_LOG_TENANT",
];

/// Whether `name` is in [`LISTENER_ONLY`], or is an old name of one in [`RENAMED`].
fn listener_only(name: &str) -> bool {
    let current = RENAMED
        .iter()
        .find(|(old, _)| *old == name)
        .and_then(|(_, new)| *new)
        .unwrap_or(name);
    LISTENER_ONLY.contains(&current)
}

/// Note each of [`RENAMED`] that is set, and in production refuse at once, naming them.
fn refuse_renamed<F: Fn(&str) -> Option<String>>(
    vars: &Settings<F>,
    production: bool,
) -> Result<()> {
    let renamed = RENAMED
        .iter()
        .filter(|(old, new)| vars.renamed(old, *new))
        .count();
    if production && renamed > 0 {
        return Err(Error::string(&format!(
            "invalid settings: {}",
            vars.problems.borrow().join("; ")
        )));
    }
    Ok(())
}

/// Typed reads of a service's settings, with Axa's rules: a blank value counts as
/// unset, a value that is set but invalid is a problem, the problems are named all at
/// once, and no secret is ever quoted.
///
/// [`Config`] reads Axa's own settings with it, and a service reads its own the same
/// way. [`Settings::finish`] then refuses to boot a production-like environment with
/// any problem, and elsewhere hands the problems back as warnings. A problem noted with
/// [`Settings::refuse`], or by [`Settings::retired`], is refused in every environment.
///
/// # Examples
///
/// ```
/// use axa::{Environment, config::Settings};
///
/// let settings = Settings::from_lookup(&Environment::Production, |name| match name {
///     "UPSTREAM_URL" => Some("https://upstream.example".to_string()),
///     "UPSTREAM_RETRIES" => Some("three".to_string()),
///     _ => None,
/// });
/// let url = settings.required("UPSTREAM_URL");
/// let retries: u32 = settings.parsed("UPSTREAM_RETRIES", 3);
/// let token = settings.secret("UPSTREAM_TOKEN");
/// assert_eq!(url.as_deref(), Some("https://upstream.example"));
/// assert_eq!((retries, token), (3, None));
///
/// let error = settings.finish().unwrap_err();
/// assert!(error.to_string().contains("UPSTREAM_RETRIES"));
/// ```
pub struct Settings<F> {
    lookup: F,
    production: bool,
    problems: RefCell<Vec<String>>,
    refused: Cell<bool>,
}

/// A variable of the process environment. One that is set and is not UTF-8 is read with
/// `U+FFFD` in place of what cannot be, so it is refused as a bad value and not passed
/// over as an unset one (CFG-13).
pub(crate) fn process_var(name: &str) -> Option<String> {
    std::env::var_os(name).map(|value| as_text(&value))
}

fn as_text(value: &std::ffi::OsStr) -> String {
    value.to_string_lossy().into_owned()
}

impl Settings<fn(&str) -> Option<String>> {
    /// Read settings for `environment` from the process environment.
    #[must_use]
    pub fn from_env(environment: &Environment) -> Self {
        Settings::from_lookup(environment, process_var)
    }
}

impl<F: Fn(&str) -> Option<String>> fmt::Debug for Settings<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Settings")
            .field("production", &self.production)
            .field("problems", &self.problems.borrow())
            .field("refused", &self.refused.get())
            .finish_non_exhaustive()
    }
}

impl<F: Fn(&str) -> Option<String>> Settings<F> {
    /// Read settings for `environment` through `lookup`, which gives the value of a
    /// variable, or `None` when it is unset.
    pub fn from_lookup(environment: &Environment, lookup: F) -> Self {
        Self {
            lookup,
            production: environment.is_production_like(),
            problems: RefCell::new(Vec::new()),
            refused: Cell::new(false),
        }
    }

    /// The value of `name`, when it is set to something other than blanks.
    pub fn optional(&self, name: &str) -> Option<String> {
        (self.lookup)(name).filter(|value| !value.trim().is_empty())
    }

    /// Note a problem when `old`, a name the service no longer reads, is set, naming
    /// `new`, the one it reads in its place, or saying it is gone when `new` is `None`.
    /// So a deploy config that still sets an old name is refused in production rather
    /// than run on a default nobody chose, and is warned about elsewhere. Returns
    /// whether `old` was set.
    pub fn renamed(&self, old: &str, new: Option<&str>) -> bool {
        let Some(problem) = self.renamed_problem(old, new) else {
            return false;
        };
        self.problem(problem);
        true
    }

    /// [`Settings::renamed`], but refused in every environment, as by
    /// [`Settings::refuse`], for a service whose own rule is that an old name never
    /// boots, in development and tests as in production. Returns whether `old` was set.
    pub fn retired(&self, old: &str, new: Option<&str>) -> bool {
        let Some(problem) = self.renamed_problem(old, new) else {
            return false;
        };
        self.refuse(problem);
        true
    }

    fn renamed_problem(&self, old: &str, new: Option<&str>) -> Option<String> {
        self.optional(old)?;
        Some(match new {
            Some(new) => format!("{old} is no longer read: set {new}"),
            None => format!("{old} is no longer read, and nothing takes its place"),
        })
    }

    /// The value of `name`. An unset one is a problem.
    pub fn required(&self, name: &str) -> Option<String> {
        let value = self.optional(name);
        if value.is_none() {
            self.problem(format!("{name} is required"));
        }
        value
    }

    /// The value of `name`, or of the file `{name}_FILE` names, so that a secret can be
    /// mounted as a file rather than set in the environment. The file's last line ending
    /// is dropped, and a file of blanks counts as unset. Both set, or a file that cannot
    /// be read, is a problem, and gives `None`. The problem names the variable and not
    /// its value, which may be the secret, set under the wrong name.
    pub fn secret(&self, name: &str) -> Option<String> {
        match axa_environment::secret_from_lookup(name, |var| self.optional(var)) {
            Ok(value) => value,
            Err(error) => {
                // Never quotes the path or value, which may be the secret itself when
                // someone sets the wrong one of the two names.
                self.problem(error.to_string());
                None
            }
        }
    }

    /// [`Settings::secret`], and an unset one is a problem.
    pub fn required_secret(&self, name: &str) -> Option<String> {
        let before = self.problems.borrow().len();
        let value = self.secret(name);
        // A secret refused for being set twice, or unreadable, is a problem already.
        if value.is_none() && self.problems.borrow().len() == before {
            self.problem(format!("{name} or {name}_FILE is required"));
        }
        value
    }

    /// Note that `name` holds an invalid `value`, which is shown through [`redact`].
    /// `expected` says what it should be, as in "a port number".
    pub fn invalid(&self, name: &str, value: &str, expected: &str) {
        let shown = redact(name, value);
        self.problem(format!("{name}={shown:?} is not {expected}"));
    }

    /// Note a problem with the settings. It must quote no secret.
    pub fn problem(&self, problem: impl Into<String>) {
        self.problems.borrow_mut().push(problem.into());
    }

    /// Note a problem that [`Settings::finish`] refuses in every environment, not only
    /// a production-like one. It must quote no secret.
    pub fn refuse(&self, problem: impl Into<String>) {
        self.refused.set(true);
        self.problem(problem);
    }

    /// The value of `name`, or `default` when unset. A blank value is kept.
    pub fn text(&self, name: &str, default: &str) -> String {
        (self.lookup)(name).unwrap_or_else(|| default.to_string())
    }

    /// The parsed value of `name`, or `default` when unset. An unparsable
    /// value also gives `default`, and is a problem.
    pub fn parsed<T: std::str::FromStr>(&self, name: &str, default: T) -> T {
        let Some(value) = self.optional(name) else {
            return default;
        };
        value.trim().parse().unwrap_or_else(|_| {
            self.invalid(name, &value, "a valid number");
            default
        })
    }

    /// The boolean value of `name`, or `default` when unset. `1`, `true`,
    /// `yes`, and `on` mean true, and `0`, `false`, `no`, and `off` mean false.
    /// Anything else also gives `default`, and is a problem: a typo for "on" must
    /// not read as "off".
    pub fn flag(&self, name: &str, default: bool) -> bool {
        let Some(value) = self.optional(name) else {
            return default;
        };
        match value.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => true,
            "0" | "false" | "no" | "off" => false,
            _ => {
                self.invalid(name, &value, "one of 1, true, yes, on, 0, false, no, off");
                default
            }
        }
    }

    /// The value of `name` as read by `from_name`, or `default` when unset. A
    /// name it does not know also gives `default`, and is a problem.
    pub fn named<T>(&self, name: &str, default: T, from_name: impl Fn(&str) -> Option<T>) -> T {
        let Some(value) = self.optional(name) else {
            return default;
        };
        from_name(&value).unwrap_or_else(|| {
            self.invalid(name, &value, "a name this setting knows");
            default
        })
    }

    /// The problems so far.
    pub fn problems(&self) -> Vec<String> {
        self.problems.borrow().clone()
    }

    /// End the reading. Fail closed: a production service that misread a setting would
    /// run with something nobody chose, and a warning there is read too late.
    ///
    /// # Errors
    ///
    /// Fails in a production-like environment when there is any problem, and in every
    /// environment when one was noted with [`Settings::refuse`], naming them all.
    /// Otherwise it gives the problems back, for the service to log as warnings.
    pub fn finish(self) -> Result<Vec<String>> {
        let problems = self.problems.into_inner();
        if (self.production || self.refused.get()) && !problems.is_empty() {
            return Err(Error::string(&format!(
                "invalid settings: {}",
                problems.join("; ")
            )));
        }
        Ok(problems)
    }

    /// The log filter from `LOG_FILTER`. One that does not parse is noted and
    /// dropped, as [`logger::init_env_filter`] would pass over it.
    fn log_filter(&self) -> Option<String> {
        let filter = self.optional("LOG_FILTER")?;
        if tracing_subscriber::EnvFilter::try_new(&filter).is_err() {
            self.invalid("LOG_FILTER", &filter, "a valid log filter");
            return None;
        }
        Some(filter)
    }
}

/// The worker mode with this name, if there is one.
fn worker_mode(name: &str) -> Option<WorkerMode> {
    match name.trim() {
        "ForegroundBlocking" => Some(WorkerMode::ForegroundBlocking),
        "BackgroundAsync" => Some(WorkerMode::BackgroundAsync),
        "BackgroundQueue" => Some(WorkerMode::BackgroundQueue),
        _ => None,
    }
}

/// Decode percent-escapes in a query key or value, returning `None` on malformed `%`
/// sequences or invalid UTF-8 so security checks fail closed.
fn decode_query_component(raw: &str) -> Option<String> {
    if !raw.contains('%') {
        return Some(raw.to_string());
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0_usize;
    while let Some(&byte) = bytes.get(index) {
        if byte == b'%' {
            let hi = bytes.get(index.checked_add(1)?).copied()?;
            let lo = bytes.get(index.checked_add(2)?).copied()?;
            if !(hi.is_ascii_hexdigit() && lo.is_ascii_hexdigit()) {
                return None;
            }
            let hex = [hi, lo];
            let decoded = std::str::from_utf8(&hex)
                .ok()
                .and_then(|s| u8::from_str_radix(s, 16).ok())?;
            out.push(decoded);
            index = index.checked_add(3)?;
        } else {
            out.push(byte);
            index = index.checked_add(1)?;
        }
    }
    String::from_utf8(out).ok()
}

/// How far a connection string lets its traffic go unencrypted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Traffic {
    /// Nowhere: it demands TLS, or the database is a file.
    Private,
    /// No further than this machine. `postgres` is whether a Postgres driver reads it,
    /// and so `PGHOSTADDR` too.
    Local { postgres: bool },
    /// It may cross a network.
    Exposed,
}

/// How far a connection string lets its traffic go unencrypted. An address that cannot
/// be read, or a database this does not know, counts as [`Traffic::Exposed`], so it
/// fails closed.
///
/// Postgres demands TLS with `sslmode` of `require`, `verify-ca`, or `verify-full`, and
/// MySQL and MariaDB with `ssl-mode` of `REQUIRED`, `VERIFY_CA`, or `VERIFY_IDENTITY`.
/// `require` and `REQUIRED` count, though they encrypt without checking who answers:
/// only `verify-full` and `VERIFY_IDENTITY` check that. A SQLite database is a file on
/// this machine, so it always stays private.
///
/// The drivers read one URL differently, so it must be private as any of them reads it.
/// Some take the last of a repeated parameter, or either spelling of `sslmode`: each one
/// given must demand TLS. Some take `host` or `hostaddr` in place of the address, some
/// add them to it, and some pass `hostaddr` over: every host named must be local.
fn traffic(uri: &str) -> Traffic {
    if uri
        .get(..7)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("sqlite:"))
    {
        return Traffic::Private;
    }
    // Strip any fragment before parsing authority or query parameters.
    let uri = uri.split_once('#').map_or(uri, |(before, _)| before);
    let Some((scheme, rest)) = uri.split_once("://") else {
        return Traffic::Exposed;
    };
    let postgres = match scheme.to_ascii_lowercase().as_str() {
        "postgres" | "postgresql" => true,
        "mysql" | "mariadb" => false,
        _ => return Traffic::Exposed,
    };
    let (location, query) = rest.split_once('?').unwrap_or((rest, ""));
    let mut parameters: Vec<(String, String)> = Vec::new();
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let Some((raw_name, raw_value)) = pair.split_once('=') else {
            continue;
        };
        let (Some(name), Some(value)) = (
            decode_query_component(raw_name),
            decode_query_component(raw_value),
        ) else {
            return Traffic::Exposed;
        };
        parameters.push((name, value));
    }
    // Every value given for a parameter, in order.
    let given = |wanted: &'static str| {
        parameters
            .iter()
            .filter(move |(name, value)| name == wanted && !value.is_empty())
            .map(|(_, value)| value.as_str())
    };
    let (own, other, demanding) = if postgres {
        (
            "sslmode",
            "ssl-mode",
            ["require", "verify-ca", "verify-full"],
        )
    } else {
        (
            "ssl-mode",
            "sslmode",
            ["required", "verify_ca", "verify_identity"],
        )
    };
    let demands = |mode: &str| demanding.iter().any(|safe| mode.eq_ignore_ascii_case(safe));
    if given(own).next().is_some() && given(own).chain(given(other)).all(demands) {
        return Traffic::Private;
    }
    let authority = location.split('/').next().unwrap_or("");
    let address = authority.rsplit('@').next().unwrap_or("");
    let address_is_local = |entry: &str| authority_host(entry).is_some_and(is_loopback_host);
    let local = if postgres {
        let named = !address.is_empty() || given("host").chain(given("hostaddr")).next().is_some();
        // A Postgres address, `host`, and `hostaddr` may each list several.
        named
            && (address.is_empty() || address.split(',').all(address_is_local))
            && given("host").all(|list| list.split(',').all(is_local_postgres_host))
            && given("hostaddr").all(is_loopback_list)
    } else if address.is_empty() {
        // MySQL and MariaDB pass `host` and `hostaddr` over: only a local address, or a
        // Unix `socket` with none, stays on this machine.
        given("socket").next().is_some() && given("socket").all(|socket| socket.starts_with('/'))
    } else {
        !address.contains(',') && address_is_local(address)
    };
    if local {
        Traffic::Local { postgres }
    } else {
        Traffic::Exposed
    }
}

/// Whether every address in a comma-separated `hostaddr` is loopback.
fn is_loopback_list(list: &str) -> bool {
    list.split(',')
        .all(|entry| matches!(entry.trim(), "127.0.0.1" | "::1"))
}

/// Extract the host part of a single `host[:port]` or `[ipv6][:port]` authority entry.
fn authority_host(entry: &str) -> Option<&str> {
    if let Some(bracketed) = entry.strip_prefix('[') {
        let (host, tail) = bracketed.split_once(']')?;
        if !tail.is_empty() && !tail.starts_with(':') {
            return None;
        }
        Some(host)
    } else {
        Some(entry.split(':').next().unwrap_or(""))
    }
}

/// Whether `host` names this machine over loopback.
fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost") || matches!(host, "127.0.0.1" | "::1")
}

/// Whether a Postgres `host` query entry stays on this machine (loopback or Unix socket).
fn is_local_postgres_host(host: &str) -> bool {
    host.starts_with('/') || is_loopback_host(host)
}

/// The connection string. Fail closed: a production service must never fall
/// back to a guessed local database.
fn database_uri<F: Fn(&str) -> Option<String>>(
    vars: &Settings<F>,
    environment: &Environment,
    defaults: &Defaults,
) -> Result<String> {
    let noted = vars.problems.borrow().len();
    let uri = vars.secret("DB_URL");
    // Both DB_URL and DB_URL_FILE set, or a file that cannot be read: guessing a local
    // database instead would hide the mistake anywhere.
    if let Some(problem) = vars.problems.borrow().get(noted) {
        return Err(Error::string(problem));
    }
    match uri {
        // `PGHOSTADDR` moves a Postgres connection to another machine, whatever host the
        // URL names.
        Some(uri)
            if environment.is_production_like()
                && traffic(&uri) == (Traffic::Local { postgres: true })
                && vars
                    .optional("PGHOSTADDR")
                    .is_some_and(|list| !is_loopback_list(&list))
                && !vars.flag("DB_ALLOW_INSECURE", false) =>
        {
            Err(Error::string(
                "PGHOSTADDR sends DB_URL's connections to another machine, and DB_URL does \
                 not demand TLS: unset PGHOSTADDR, or set sslmode to require, verify-ca, or \
                 verify-full, unless DB_ALLOW_INSECURE is set",
            ))
        }
        Some(uri)
            if environment.is_production_like()
                && traffic(&uri) == Traffic::Exposed
                && !vars.flag("DB_ALLOW_INSECURE", false) =>
        {
            Err(Error::string(
                "DB_URL must demand TLS in production, with sslmode set to require, \
                 verify-ca, or verify-full for Postgres, or ssl-mode set to REQUIRED, \
                 VERIFY_CA, or VERIFY_IDENTITY for MySQL, unless DB_ALLOW_INSECURE is set",
            ))
        }
        Some(uri) => Ok(uri),
        None if defaults.database.is_empty() => Ok(String::new()),
        None if environment.is_production_like() => {
            Err(Error::string("DB_URL is required in production"))
        }
        None => Ok(local_database_uri(defaults.database, environment)),
    }
}

/// The database a development or test build uses when `DB_URL` is unset: one on this
/// machine, for the database `AppContext::db` holds.
#[cfg(any(
    axa_db = "mysql_sqlx",
    axa_db = "mysql_seaorm",
    axa_db = "mysql_diesel",
    axa_db = "mysql_toasty"
))]
fn local_database_uri(database: &str, environment: &Environment) -> String {
    format!("mysql://root@localhost:3306/{database}_{environment}")
}

#[cfg(any(
    axa_db = "sqlite_sqlx",
    axa_db = "sqlite_seaorm",
    axa_db = "sqlite_diesel"
))]
fn local_database_uri(database: &str, environment: &Environment) -> String {
    format!("sqlite://{database}_{environment}.sqlite3?mode=rwc")
}

#[cfg(not(any(
    axa_db = "mysql_sqlx",
    axa_db = "mysql_seaorm",
    axa_db = "mysql_diesel",
    axa_db = "mysql_toasty",
    axa_db = "sqlite_sqlx",
    axa_db = "sqlite_seaorm",
    axa_db = "sqlite_diesel"
)))]
fn local_database_uri(database: &str, environment: &Environment) -> String {
    format!("postgres://postgres:postgres@localhost:5432/{database}_{environment}")
}

/// The allowed origins. Development serves browser dev servers on other ports,
/// so it allows any. Production sends no CORS headers until origins are listed.
/// `MAX_CONNECTIONS`, which must leave room for at least one.
fn connection_limit<F: Fn(&str) -> Option<String>>(vars: &Settings<F>) -> usize {
    let max = vars.parsed("MAX_CONNECTIONS", crate::server::MAX_CONNECTIONS);
    if max == 0 {
        vars.invalid("MAX_CONNECTIONS", "0", "at least 1");
        return crate::server::MAX_CONNECTIONS;
    }
    max
}

/// Ranges as the comma-separated list they are read from.
fn joined(nets: &[ProxyNet]) -> String {
    nets.iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

/// `TRUSTED_PROXIES` or `PROXY_PROTOCOL_FROM`, as a comma-separated list. A list with
/// any bad entry is noted, and none are trusted, which is the side to fail on.
fn proxy_nets<F: Fn(&str) -> Option<String>>(vars: &Settings<F>, name: &str) -> Vec<ProxyNet> {
    let Some(list) = vars.optional(name) else {
        return Vec::new();
    };
    list.split(',')
        .map(|net| net.trim().parse())
        .collect::<std::result::Result<_, _>>()
        .unwrap_or_else(|_| {
            vars.invalid(name, &list, "addresses or CIDR ranges");
            Vec::new()
        })
}

fn cors_origins<F: Fn(&str) -> Option<String>>(
    vars: &Settings<F>,
    defaults: &Defaults,
    production: bool,
) -> Result<Vec<String>> {
    let origins: Vec<String> = match (vars.lookup)("CORS_ALLOWED_ORIGINS") {
        Some(list) => list
            .split(',')
            .map(str::trim)
            .filter(|origin| !origin.is_empty())
            .map(str::to_string)
            .collect(),
        None => match defaults.cors_origins {
            Some(origins) => origins.iter().map(|origin| (*origin).to_string()).collect(),
            None if production => Vec::new(),
            None => vec!["*".to_string()],
        },
    };
    if production && origins.iter().any(|origin| origin == "*") {
        return Err(Error::string(
            "CORS_ALLOWED_ORIGINS must list origins in production, not *",
        ));
    }
    Ok(origins)
}

/// `INTERNAL_PORT`, unless unset or `0`. One that is the main port is a problem, and
/// unset.
fn internal_port<F: Fn(&str) -> Option<String>>(vars: &Settings<F>, port: u16) -> Option<u16> {
    let internal = vars.parsed("INTERNAL_PORT", 0_u16);
    if internal != 0 && internal == port {
        vars.problem(format!("INTERNAL_PORT={internal} is the same as PORT"));
        return None;
    }
    (internal != 0).then_some(internal)
}

/// The smallest and largest pool sizes. An unset smallest size follows a small
/// largest one, so `DB_MAX_CONNECTIONS=1` works alone. A pool that cannot exist is
/// noted, and the default applies.
fn pool_size<F: Fn(&str) -> Option<String>>(
    vars: &Settings<F>,
    defaults: &Defaults,
    production: bool,
) -> (u32, u32) {
    let default_max = if production {
        20
    } else {
        defaults.max_connections
    };
    let mut max = vars.parsed("DB_MAX_CONNECTIONS", default_max);
    if max == 0 {
        vars.invalid("DB_MAX_CONNECTIONS", "0", "at least 1");
        max = default_max;
    }
    let default_min = if production { 2 } else { 1 }.min(max);
    let min = vars.parsed("DB_MIN_CONNECTIONS", default_min);
    if min > max {
        let shown = min.to_string();
        vars.invalid("DB_MIN_CONNECTIONS", &shown, "at most DB_MAX_CONNECTIONS");
        return (default_min, max);
    }
    (min, max)
}

/// The policy from `HTTP_CONTENT_SECURITY_POLICY`, where blank means none, or production's default when unset.
fn content_security_policy<F: Fn(&str) -> Option<String>>(
    vars: &Settings<F>,
    production: bool,
) -> Option<String> {
    match (vars.lookup)("HTTP_CONTENT_SECURITY_POLICY") {
        Some(policy) if policy.trim().is_empty() => None,
        Some(policy) => Some(policy),
        None if production => Some(DEFAULT_CSP.to_string()),
        None => None,
    }
}

/// The policy from `HTTP_PERMISSIONS_POLICY`, where blank means none, or the deny-list
/// when unset.
fn permissions_policy<F: Fn(&str) -> Option<String>>(vars: &Settings<F>) -> Option<String> {
    match (vars.lookup)("HTTP_PERMISSIONS_POLICY") {
        Some(policy) if policy.trim().is_empty() => None,
        Some(policy) => Some(policy),
        None => Some(DEFAULT_PERMISSIONS_POLICY.to_string()),
    }
}

impl Config {
    /// Build configuration for `environment`, reading overrides from the
    /// process environment. See [`Config::from_lookup`].
    ///
    /// # Errors
    ///
    /// Fails in production as [`Config::from_lookup`] does.
    pub fn from_env(environment: &Environment, defaults: &Defaults) -> Result<Self> {
        Self::from_lookup(environment, defaults, process_var)
    }

    /// Build configuration for a task, reading overrides from the process environment.
    /// See [`Config::for_task_from_lookup`].
    ///
    /// # Errors
    ///
    /// As [`Config::for_task_from_lookup`].
    pub fn for_task(environment: &Environment, defaults: &Defaults) -> Result<Self> {
        Self::for_task_from_lookup(environment, defaults, process_var)
    }

    /// Build configuration for a task, which does not listen: as
    /// [`Config::from_lookup`], but the settings in [`LISTENER_ONLY`], and the old names
    /// of them in [`RENAMED`], are not read and keep their defaults. So a task an operator
    /// runs while the service is misconfigured, such as one that checks a restored
    /// backup, is not refused for a port or a CORS origin it never uses. The database,
    /// logging, and worker settings are read and refused as they are for a start.
    ///
    /// ```
    /// use axa::{Environment, config::{Config, Defaults}};
    ///
    /// let defaults = Defaults { database: "", ..Defaults::default() };
    /// let lookup = |name: &str| (name == "CORS_ALLOWED_ORIGINS").then(|| "*".to_string());
    /// assert!(Config::from_lookup(&Environment::Production, &defaults, lookup).is_err());
    /// assert!(Config::for_task_from_lookup(&Environment::Production, &defaults, lookup).is_ok());
    /// ```
    ///
    /// # Errors
    ///
    /// As [`Config::from_lookup`], for every setting a task reads.
    pub fn for_task_from_lookup(
        environment: &Environment,
        defaults: &Defaults,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Result<Self> {
        Self::from_lookup(environment, defaults, |name| {
            if listener_only(name) {
                None
            } else {
                lookup(name)
            }
        })
    }

    /// Build configuration for `environment`, reading overrides through
    /// `lookup`.
    ///
    /// # Examples
    ///
    /// ```
    /// use axa::config::{Config, Defaults};
    /// use axa::Environment;
    ///
    /// let config = Config::from_lookup(
    ///     &Environment::Development,
    ///     &Defaults::default(),
    ///     |name| (name == "PORT").then(|| "8000".to_string()),
    /// )
    /// .unwrap();
    /// assert_eq!(config.server.port, 8000);
    /// ```
    ///
    /// # Errors
    ///
    /// Fails in a production-like environment when there is no `DB_URL`
    /// and the service has a database, when `*` is given as a CORS origin, or
    /// when any setting is set but invalid. The error names the variable and
    /// its value, unless the name is secret-shaped.
    pub fn from_lookup(
        environment: &Environment,
        defaults: &Defaults,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Result<Self> {
        let vars = Settings::from_lookup(environment, lookup);
        let production = environment.is_production_like();
        let test = *environment == Environment::Test;

        // Before anything else is read, so that a production service that still sets an
        // old name is told the new one, rather than that the new one is missing.
        refuse_renamed(&vars, production)?;

        let uri = database_uri(&vars, environment, defaults)?;
        let cors_origins = cors_origins(&vars, defaults, production)?;

        let level = if test {
            logger::LogLevel::Warn
        } else if production {
            logger::LogLevel::Info
        } else {
            logger::LogLevel::Debug
        };
        let workers = if test {
            WorkerMode::ForegroundBlocking
        } else {
            WorkerMode::BackgroundQueue
        };

        let mut config = Self {
            server: Server {
                port: vars.parsed(
                    "PORT",
                    defaults
                        .production_port
                        .filter(|_| production)
                        .unwrap_or(defaults.port),
                ),
                binding: vars.text("BINDING", if production { "0.0.0.0" } else { "localhost" }),
                host: vars.text("HOST", "http://localhost"),
                shutdown_timeout_seconds: vars
                    .parsed("SHUTDOWN_TIMEOUT_SECONDS", DEFAULT_SHUTDOWN_TIMEOUT_SECONDS),
                shutdown_drain_seconds: vars.parsed("SHUTDOWN_DRAIN_SECONDS", 0),
                header_read_timeout_seconds: vars.parsed(
                    "HTTP_REQUEST_HEADER_READ_TIMEOUT_SECONDS",
                    DEFAULT_HEADER_READ_TIMEOUT_SECONDS,
                ),
                keep_alive_timeout_seconds: vars.parsed(
                    "KEEP_ALIVE_TIMEOUT_SECONDS",
                    DEFAULT_KEEP_ALIVE_TIMEOUT_SECONDS,
                ),
                send_stall_timeout_seconds: vars.parsed(
                    "SEND_STALL_TIMEOUT_SECONDS",
                    DEFAULT_SEND_STALL_TIMEOUT_SECONDS,
                ),
                max_connections: connection_limit(&vars),
                internal_port: None,
                proxy_protocol_from: proxy_nets(&vars, "PROXY_PROTOCOL_FROM"),
            },
            logger: Logger {
                enable: vars.flag("LOG_ENABLE", !test),
                level: vars.named("LOG_LEVEL", level, logger::LogLevel::from_name),
                format: vars.named(
                    "LOG_FORMAT",
                    if production {
                        logger::Format::Json
                    } else {
                        logger::Format::Compact
                    },
                    logger::Format::from_name,
                ),
                override_filter: vars.log_filter(),
                warnings: Vec::new(),
            },
            database: database(&vars, defaults, environment, uri),
            http: Http {
                body_limit: vars.parsed("HTTP_REQUEST_BODY_LIMIT_BYTE_COUNT", defaults.body_limit),
                compression: vars.flag(
                    "HTTP_COMPRESSION",
                    defaults.compression.unwrap_or(production),
                ),
                timeout_seconds: vars.parsed(
                    "REQUEST_TIMEOUT_SECONDS",
                    defaults
                        .request_timeout_seconds
                        .unwrap_or(if production { 60 } else { 0 }),
                ),
                timeout_overrides: Vec::new(),
                cross_site_paths: Vec::new(),
                cors_origins,
                trusted_proxies: proxy_nets(&vars, "TRUSTED_PROXIES"),
                hsts: vars.flag("HTTP_HSTS", defaults.hsts.unwrap_or(production)),
                hsts_max_age: vars.parsed("HSTS_MAX_AGE_SECONDS", DEFAULT_HSTS_MAX_AGE),
                csp: content_security_policy(&vars, production),
                permissions_policy: permissions_policy(&vars),
                log_tenant: vars.flag("HTTP_LOG_TENANT", false),
            },
            workers: vars.named("WORKER_MODE", workers, worker_mode),
        };

        session_settings_need_postgres_or_mysql(&vars, &config.database);
        config.server.internal_port = internal_port(&vars, config.server.port);

        // Fail closed: a production service that misread a setting would run
        // with something nobody chose, and a warning there is read too late.
        let problems = vars.problems.into_inner();
        if production && !problems.is_empty() {
            return Err(Error::string(&format!(
                "invalid settings: {}",
                problems.join("; ")
            )));
        }
        config.logger.warnings = problems;
        Ok(config)
    }

    /// Apply the command line's overrides: `start`'s `--binding` and `--port`, and
    /// `health`'s `--port`.
    pub fn apply_cli(&mut self, cli: &Cli) {
        match &cli.command {
            Command::Start { binding, port, .. } => {
                if let Some(binding) = binding {
                    self.server.binding.clone_from(binding);
                }
                if let Some(port) = port {
                    self.server.port = *port;
                }
            }
            Command::Health {
                port: Some(port), ..
            } => self.server.port = *port,
            _ => {}
        }
    }

    /// The effective settings as `(variable, value)`, safe to print: every
    /// value has been through [`redact`]. The three lower-case names,
    /// `dangerously_truncate`, `timeout_overrides`, and `cross_site_paths`, are
    /// not variables, because no variable sets them.
    #[must_use]
    pub fn settings(&self) -> Vec<(&'static str, String)> {
        let Self {
            server,
            logger,
            database,
            http,
            workers,
        } = self;
        let internal_port = server
            .internal_port
            .map_or_else(String::new, |p| p.to_string());
        [
            ("PORT", server.port.to_string()),
            ("BINDING", server.binding.clone()),
            ("HOST", server.host.clone()),
            (
                "HTTP_REQUEST_HEADER_READ_TIMEOUT_SECONDS",
                self.server.header_read_timeout_seconds.to_string(),
            ),
            ("INTERNAL_PORT", internal_port),
            ("PROXY_PROTOCOL_FROM", joined(&server.proxy_protocol_from)),
            (
                "KEEP_ALIVE_TIMEOUT_SECONDS",
                server.keep_alive_timeout_seconds.to_string(),
            ),
            (
                "SEND_STALL_TIMEOUT_SECONDS",
                server.send_stall_timeout_seconds.to_string(),
            ),
            ("MAX_CONNECTIONS", server.max_connections.to_string()),
            (
                "SHUTDOWN_TIMEOUT_SECONDS",
                server.shutdown_timeout_seconds.to_string(),
            ),
            (
                "SHUTDOWN_DRAIN_SECONDS",
                server.shutdown_drain_seconds.to_string(),
            ),
            ("LOG_ENABLE", logger.enable.to_string()),
            ("LOG_LEVEL", logger.level.to_string()),
            ("LOG_FORMAT", logger.format.to_string()),
            (
                "LOG_FILTER",
                logger.override_filter.clone().unwrap_or(String::new()),
            ),
            ("DB_URL", database.uri.clone()),
            ("DB_MIN_CONNECTIONS", database.min_connections.to_string()),
            ("DB_MAX_CONNECTIONS", database.max_connections.to_string()),
            ("DB_CONNECT_TIMEOUT", database.connect_timeout.to_string()),
            ("DB_IDLE_TIMEOUT", database.idle_timeout.to_string()),
            ("DB_LOGGING", database.enable_logging.to_string()),
            ("DB_AUTO_MIGRATE", database.auto_migrate.to_string()),
            (
                "DB_STATEMENT_TIMEOUT_MS",
                database.statement_timeout_ms.to_string(),
            ),
            ("DB_APPLICATION_NAME", database.application_name.clone()),
            ("DB_READ_ONLY", database.read_only.to_string()),
            (
                "dangerously_truncate",
                database.dangerously_truncate.to_string(),
            ),
            (
                "HTTP_REQUEST_BODY_LIMIT_BYTE_COUNT",
                http.body_limit.to_string(),
            ),
            ("HTTP_COMPRESSION", http.compression.to_string()),
            ("REQUEST_TIMEOUT_SECONDS", http.timeout_seconds.to_string()),
            (
                "timeout_overrides",
                http.timeout_overrides
                    .iter()
                    .map(|limit| format!("{}:{}", limit.path_suffix, limit.seconds))
                    .collect::<Vec<_>>()
                    .join(","),
            ),
            ("cross_site_paths", http.cross_site_paths.join(",")),
            ("CORS_ALLOWED_ORIGINS", http.cors_origins.join(",")),
            ("TRUSTED_PROXIES", joined(&http.trusted_proxies)),
            ("HTTP_HSTS", http.hsts.to_string()),
            ("HSTS_MAX_AGE_SECONDS", http.hsts_max_age.to_string()),
            (
                "HTTP_CONTENT_SECURITY_POLICY",
                http.csp.clone().unwrap_or(String::new()),
            ),
            (
                "HTTP_PERMISSIONS_POLICY",
                http.permissions_policy.clone().unwrap_or(String::new()),
            ),
            ("HTTP_LOG_TENANT", http.log_tenant.to_string()),
            ("WORKER_MODE", format!("{workers:?}")),
        ]
        .map(|(name, value)| (name, redact(name, &value)))
        .to_vec()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn each_worker_mode_is_read_by_its_name_and_no_other_name_is() {
        for (name, mode) in [
            ("ForegroundBlocking", WorkerMode::ForegroundBlocking),
            (" BackgroundAsync ", WorkerMode::BackgroundAsync),
            ("BackgroundQueue", WorkerMode::BackgroundQueue),
        ] {
            assert_eq!(super::worker_mode(name), Some(mode), "{name:?}");
        }
        for other in ["", "foreground", "Background"] {
            assert_eq!(super::worker_mode(other), None, "{other:?}");
        }
    }

    use super::*;
    use std::collections::HashMap;

    #[test]
    fn the_process_environment_readers_agree_with_the_lookup_form() {
        let settings = Settings::from_env(&Environment::Test);
        assert_eq!(settings.problems(), Vec::<String>::new());
        // An unset name reads as unset, whatever else the process has set.
        assert_eq!(settings.optional("AXA_SURELY_UNSET_SETTING_7F3A"), None);
        let defaults = Defaults {
            database: "svc",
            ..Defaults::default()
        };
        let from_env = Config::from_env(&Environment::Test, &defaults).is_ok();
        let from_lookup = Config::from_lookup(&Environment::Test, &defaults, |name| {
            std::env::var(name).ok()
        })
        .is_ok();
        assert_eq!(from_env, from_lookup);
    }

    #[cfg(unix)]
    #[test]
    fn a_value_that_is_not_utf8_is_refused_and_not_taken_for_unset() {
        use std::os::unix::ffi::OsStringExt as _;
        let read = as_text(&std::ffi::OsString::from_vec(b"3\xff0".to_vec()));
        assert_eq!(read, "3\u{fffd}0");
        let error = with(
            &[
                ("DB_URL", "postgres://db/app?sslmode=verify-full"),
                ("REQUEST_TIMEOUT_SECONDS", &read),
            ],
            &Environment::Production,
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("REQUEST_TIMEOUT_SECONDS"),
            "{error}"
        );
    }

    fn with(pairs: &[(&str, &str)], environment: &Environment) -> Result<Config> {
        let vars: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        let defaults = Defaults {
            database: "svc",
            ..Defaults::default()
        };
        Config::from_lookup(environment, &defaults, |name| vars.get(name).cloned())
    }

    #[test]
    fn axa_reads_the_environment_through_the_lighter_crate() {
        let environment: axa_environment::Environment = Environment::Test;
        assert_eq!(environment, crate::environment::Environment::Test);
        assert_eq!(crate::environment::VARIABLES, ["APP_ENV"]);
    }

    #[test]
    fn default_port_is_1241() {
        assert_eq!(Defaults::default().port, 1241);
        assert_eq!(DEFAULT_PORT, 1241);
    }

    #[test]
    fn development_and_test_get_a_local_database_named_for_the_environment() {
        let dev = with(&[], &Environment::Development).unwrap();
        assert!(
            dev.database.uri.contains("svc_development"),
            "{}",
            dev.database.uri
        );
        let test = with(&[], &Environment::Test).unwrap();
        assert!(
            test.database.uri.contains("svc_test"),
            "{}",
            test.database.uri
        );
    }

    #[test]
    fn the_local_database_is_the_database_the_context_holds_and_names_no_framework() {
        #[cfg(any(
            axa_db = "mysql_sqlx",
            axa_db = "mysql_seaorm",
            axa_db = "mysql_diesel",
            axa_db = "mysql_toasty"
        ))]
        let expected = "mysql://root@localhost:3306/svc_development";
        #[cfg(any(
            axa_db = "sqlite_sqlx",
            axa_db = "sqlite_seaorm",
            axa_db = "sqlite_diesel"
        ))]
        let expected = "sqlite://svc_development.sqlite3?mode=rwc";
        #[cfg(not(any(
            axa_db = "mysql_sqlx",
            axa_db = "mysql_seaorm",
            axa_db = "mysql_diesel",
            axa_db = "mysql_toasty",
            axa_db = "sqlite_sqlx",
            axa_db = "sqlite_seaorm",
            axa_db = "sqlite_diesel"
        )))]
        let expected = "postgres://postgres:postgres@localhost:5432/svc_development";
        let dev = with(&[], &Environment::Development).unwrap();
        assert_eq!(dev.database.uri, expected);
    }

    #[test]
    fn production_refuses_to_boot_without_a_database_url() {
        let error = with(&[], &Environment::Production).unwrap_err();
        assert!(error.to_string().contains("DB_URL"));
    }

    #[test]
    fn production_refuses_a_database_url_that_could_go_in_the_clear() {
        for uri in [
            "postgres://me:pw@db.internal/app",
            "postgres://me:pw@db.internal/app?sslmode=prefer",
            "postgres://me:pw@db.internal/app?sslmode=disable",
            "postgres://me:pw@db.internal/app?sslmode=require&sslmode=disable",
            "postgres://localhost:pw@db.internal/app",
            "postgres://localhost/app?hostaddr=10.0.0.5",
            "postgres://db.internal/app?hostaddr=127.0.0.1&host=db.internal",
            // Each is local, or demands TLS, only as one driver reads it.
            "postgres://me:pw@db.internal/app?hostaddr=127.0.0.1",
            "postgres://me:pw@db.internal/app?host=localhost",
            "postgres://me:pw@db.internal/app?host=/var/run/postgresql",
            "postgres:///app?host=db.internal&host=localhost",
            "postgres://me:pw@db.internal/app?sslmode=require&ssl-mode=disable",
            "postgres://me:pw@db.internal/app?ssl-mode=disable&sslmode=require",
            "postgres://me:pw@db.internal/app?sslmode=disable&sslmode=require",
            "mysql://me:pw@db.internal/app?ssl-mode=REQUIRED&sslmode=DISABLED",
            "mysql://me:pw@/app?socket=relative.sock&socket=/var/run/mysqld/mysqld.sock",
            "postgres://db.internal/app?hostaddr=10.0.0.5&host=localhost",
            "postgres://localhost:5432,db.internal:5432/app",
            "postgres://[::1]:5432,db.internal:5432/app",
            "postgres:///app?host=/var/run/postgresql,db.internal",
            "postgres://db.internal/app#?sslmode=require",
            "mysql://me:pw@db.internal/app?host=localhost",
            "mysql://me:pw@db.internal/app?hostaddr=127.0.0.1",
            "mysql://me:pw@db.internal/app?sslmode=REQUIRED",
            "mysql://me:pw@db.internal/app#?ssl-mode=REQUIRED",
            "postgres:///app",
            "not a url",
        ] {
            let error = with(&[("DB_URL", uri)], &Environment::Production).unwrap_err();
            assert!(error.to_string().contains("sslmode"), "{uri}");
            assert!(!error.to_string().contains("pw"), "{uri}");
            let allowed = [("DB_URL", uri), ("DB_ALLOW_INSECURE", "true")];
            assert!(with(&allowed, &Environment::Production).is_ok(), "{uri}");
            assert!(with(&[("DB_URL", uri)], &Environment::Development).is_ok());
        }
    }

    #[test]
    fn a_name_axa_no_longer_reads_is_refused_in_production_naming_its_replacement() {
        let url = ("DB_URL", "postgres://localhost/x");
        for (old, new) in RENAMED {
            let new = new.unwrap();
            // Alone, as a deploy config that was never updated sets it.
            let error = with(&[(old, "1")], &Environment::Production)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains(&format!("{old} is no longer read: set {new}")),
                "{error}"
            );
            let warned = with(&[url, (old, "1")], &Environment::Development).unwrap();
            assert!(
                warned
                    .logger
                    .warnings
                    .iter()
                    .any(|warning| warning.contains(old)),
                "{old}: {:?}",
                warned.logger.warnings
            );
        }
        // Blank counts as unset, as every setting does.
        assert!(with(&[url, ("DATABASE_URL", " ")], &Environment::Production).is_ok());
    }

    #[test]
    fn a_service_names_its_own_retired_settings_too() {
        let set = |name: &str| (name == "SVC_OLD").then(|| "on".to_string());
        let settings = Settings::from_lookup(&Environment::Production, set);
        assert!(settings.renamed("SVC_OLD", Some("SVC_NEW")));
        assert!(!settings.renamed("SVC_UNSET", None));
        let error = settings.finish().unwrap_err().to_string();
        assert!(
            error.contains("SVC_OLD is no longer read: set SVC_NEW"),
            "{error}"
        );
        let gone = Settings::from_lookup(&Environment::Development, set);
        gone.renamed("SVC_OLD", None);
        assert_eq!(
            gone.finish().unwrap(),
            ["SVC_OLD is no longer read, and nothing takes its place"]
        );
    }

    #[test]
    fn a_service_may_refuse_its_retired_settings_in_every_environment() {
        let set = |name: &str| (name == "SVC_OLD").then(|| "on".to_string());
        for environment in [
            Environment::Development,
            Environment::Test,
            Environment::Production,
        ] {
            let settings = Settings::from_lookup(&environment, set);
            assert!(settings.retired("SVC_OLD", Some("SVC_NEW")));
            assert!(!settings.retired("SVC_UNSET", None));
            let _: u32 = settings.parsed("SVC_OLD", 1);
            let error = settings.finish().unwrap_err().to_string();
            // The refusal names every problem, the warnings with it.
            assert!(
                error.contains("SVC_OLD is no longer read: set SVC_NEW")
                    && error.contains("SVC_OLD=\"on\" is not a valid number"),
                "{environment:?}: {error}"
            );
        }
        // Blank counts as unset, and with nothing set nothing is refused.
        let blank = |name: &str| (name == "SVC_OLD").then(|| " ".to_string());
        let settings = Settings::from_lookup(&Environment::Development, blank);
        assert!(!settings.retired("SVC_OLD", None));
        assert_eq!(settings.finish().unwrap(), Vec::<String>::new());
    }

    #[test]
    fn a_refused_problem_fails_every_environment_and_others_only_production() {
        let read = |environment| {
            let settings = Settings::from_lookup(&environment, |_: &str| None);
            settings.problem("SVC_REGION is not served");
            settings
        };
        let development = read(Environment::Development);
        assert_eq!(development.finish().unwrap(), ["SVC_REGION is not served"]);
        let development = read(Environment::Development);
        development.refuse("SVC_MODE=legacy is gone");
        assert_eq!(
            development.problems(),
            ["SVC_REGION is not served", "SVC_MODE=legacy is gone"]
        );
        let error = development.finish().unwrap_err().to_string();
        assert!(
            error.contains("SVC_REGION is not served; SVC_MODE=legacy is gone"),
            "{error}"
        );
    }

    #[test]
    fn trusted_proxies_are_read_and_a_bad_list_trusts_none() {
        let url = ("DB_URL", "postgres://localhost/x");
        let config = with(
            &[url, ("TRUSTED_PROXIES", "10.0.0.0/8, 192.168.1.1")],
            &Environment::Production,
        )
        .unwrap();
        assert_eq!(config.http.trusted_proxies.len(), 2);

        let unset = with(&[url], &Environment::Production).unwrap();
        assert_eq!(unset.http.trusted_proxies.len(), 0);

        let bad = [url, ("TRUSTED_PROXIES", "10.0.0.0/8, nonsense")];
        assert!(with(&bad, &Environment::Production).is_err());
        let config = with(&bad, &Environment::Development).unwrap();
        assert_eq!(config.http.trusted_proxies.len(), 0);
    }

    #[test]
    fn proxy_protocol_ranges_are_read_and_a_bad_list_reads_from_none() {
        let url = ("DB_URL", "postgres://localhost/x");
        let config = with(
            &[url, ("PROXY_PROTOCOL_FROM", "10.0.0.0/8, fd00::/8")],
            &Environment::Production,
        )
        .unwrap();
        assert_eq!(config.server.proxy_protocol_from.len(), 2);
        assert!(
            config
                .settings()
                .contains(&("PROXY_PROTOCOL_FROM", "10.0.0.0/8,fd00::/8".to_string()))
        );

        let unset = with(&[url], &Environment::Production).unwrap();
        assert_eq!(unset.server.proxy_protocol_from, []);

        let bad = [url, ("PROXY_PROTOCOL_FROM", "10.0.0.0/33")];
        assert!(with(&bad, &Environment::Production).is_err());
        let config = with(&bad, &Environment::Development).unwrap();
        assert_eq!(config.server.proxy_protocol_from, []);
    }

    #[test]
    fn the_connection_limit_is_a_setting_and_cannot_be_zero() {
        let url = ("DB_URL", "postgres://localhost/x");
        let config = with(&[url, ("MAX_CONNECTIONS", "500")], &Environment::Production).unwrap();
        assert_eq!(config.server.max_connections, 500);
        let config = with(&[url], &Environment::Production).unwrap();
        assert_eq!(
            config.server.max_connections,
            crate::server::MAX_CONNECTIONS
        );
        assert!(with(&[url, ("MAX_CONNECTIONS", "0")], &Environment::Production).is_err());
    }

    #[test]
    fn the_send_stall_limit_is_a_setting() {
        let url = ("DB_URL", "postgres://localhost/x");
        let config = with(&[url], &Environment::Production).unwrap();
        assert_eq!(config.server.send_stall_timeout_seconds, 60);
        let set = [url, ("SEND_STALL_TIMEOUT_SECONDS", "0")];
        let config = with(&set, &Environment::Production).unwrap();
        assert_eq!(config.server.send_stall_timeout_seconds, 0);
        assert!(
            config
                .settings()
                .contains(&("SEND_STALL_TIMEOUT_SECONDS", "0".to_string()))
        );
    }

    #[test]
    fn debug_output_never_prints_a_password() {
        for uri in [
            "postgres://me:hunter2@db.internal/app",
            "postgres://db.internal/app?password=hunter2",
        ] {
            let config = with(&[("DB_URL", uri)], &Environment::Development).unwrap();
            let printed = format!("{config:?}");
            assert!(!printed.contains("hunter2"), "{printed}");
            assert!(printed.contains("db.internal"), "{printed}");
        }
    }

    #[test]
    fn production_accepts_a_database_url_that_stays_private() {
        for uri in [
            "postgres://me:pw@db.internal/app?sslmode=require",
            "postgres://me:pw@db.internal/app?sslmode=VERIFY-FULL",
            "postgresql://db.internal/app?application_name=x&sslmode=verify-ca",
            "postgres://me:pw@localhost:5432/app",
            "postgres://127.0.0.1/app",
            "postgres://[::1]:5432/app",
            "postgres:///app?host=/var/run/postgresql",
            "postgres:///app?host=%2fvar%2frun%2fpostgresql",
            "postgres://localhost:5432,127.0.0.1:5433/app",
            "postgres://localhost/app?hostaddr=127.0.0.1&host=localhost",
            "postgres://db.internal/app?sslmode=require&ssl-mode=require",
        ] {
            assert!(
                with(&[("DB_URL", uri)], &Environment::Production).is_ok(),
                "{uri}"
            );
        }
    }

    #[test]
    fn production_refuses_a_pghostaddr_that_leaves_this_machine_in_the_clear() {
        let local = ("DB_URL", "postgres://me:pw@localhost/app");
        for address in ["10.0.0.5", "127.0.0.1,10.0.0.5"] {
            let moved = ("PGHOSTADDR", address);
            let error = with(&[local, moved], &Environment::Production)
                .unwrap_err()
                .to_string();
            assert!(error.contains("PGHOSTADDR"), "{error}");
            assert!(!error.contains("pw"), "{error}");
            let allowed = [local, moved, ("DB_ALLOW_INSECURE", "true")];
            assert!(with(&allowed, &Environment::Production).is_ok());
            assert!(with(&[local, moved], &Environment::Development).is_ok());
            for unmoved in [
                "postgres://db.internal/app?sslmode=require",
                "mysql://me:pw@localhost/app",
                "sqlite://app.db",
            ] {
                let pairs = [("DB_URL", unmoved), moved];
                assert!(with(&pairs, &Environment::Production).is_ok(), "{unmoved}");
            }
        }
        for address in ["127.0.0.1", "::1", " "] {
            let pairs = [local, ("PGHOSTADDR", address)];
            assert!(with(&pairs, &Environment::Production).is_ok(), "{address}");
        }
    }

    #[test]
    fn production_asks_each_database_for_its_own_tls_setting() {
        for uri in [
            "mysql://me:pw@db.internal/app?ssl-mode=REQUIRED",
            "mysql://me:pw@db.internal/app?ssl-mode=verify_identity",
            "mariadb://db.internal/app?ssl-mode=VERIFY_CA",
            "mysql://me:pw@localhost:3306/app",
            "mysql://me:pw@/app?socket=/var/run/mysqld/mysqld.sock",
            "mysql://me:pw@/app?socket=%2fvar%2frun%2fmysqld%2fmysqld.sock",
            "sqlite://var/lib/app/data.sqlite3",
            "sqlite::memory:",
            "SQLITE://app.db",
        ] {
            assert!(
                with(&[("DB_URL", uri)], &Environment::Production).is_ok(),
                "{uri}"
            );
        }
        for uri in [
            "mysql://me:pw@db.internal/app",
            "mysql://me:pw@db.internal/app?ssl-mode=PREFERRED",
            "mysql://me:pw@db.internal/app?ssl-mode=DISABLED",
            // Postgres's spelling means nothing to MySQL, and MySQL's nothing to Postgres.
            "mysql://me:pw@db.internal/app?sslmode=require",
            "mysql://me:pw@db.internal/app?socket=/var/run/mysqld/mysqld.sock",
            "mysql://me:pw@/app?socket=relative.sock",
            "postgres://me:pw@db.internal/app?sslmode=REQUIRED",
            "postgres://me:pw@db.internal/app?ssl-mode=require",
            "postgres://me:pw@db.internal/app?sslmode=%zz",
            "postgres:///app?host=%2fvar%2frun%zz",
            "oracle://me:pw@db.internal/app?sslmode=require",
        ] {
            let error = with(&[("DB_URL", uri)], &Environment::Production).unwrap_err();
            assert!(error.to_string().contains("ssl-mode"), "{uri}");
            assert!(!error.to_string().contains("pw"), "{uri}");
        }
    }

    #[test]
    fn production_refuses_a_blank_database_url() {
        let error = with(&[("DB_URL", " ")], &Environment::Production).unwrap_err();
        assert!(error.to_string().contains("DB_URL"));
    }

    #[test]
    fn a_service_with_no_database_boots_in_production_without_one() {
        let defaults = Defaults {
            database: "",
            ..Defaults::default()
        };
        let config = Config::from_lookup(&Environment::Production, &defaults, |_| None).unwrap();
        assert_eq!(config.database.uri, "");
    }

    #[test]
    fn only_tests_ever_truncate() {
        let url = [("DB_URL", "postgres://localhost/x")];
        assert!(
            with(&[], &Environment::Test)
                .unwrap()
                .database
                .dangerously_truncate
        );
        assert!(
            !with(&[], &Environment::Development)
                .unwrap()
                .database
                .dangerously_truncate
        );
        assert!(
            !with(&url, &Environment::Production)
                .unwrap()
                .database
                .dangerously_truncate
        );
    }

    #[test]
    fn production_does_not_migrate_at_boot_by_default() {
        let config = with(
            &[("DB_URL", "postgres://localhost/x")],
            &Environment::Production,
        )
        .unwrap();
        assert!(!config.database.auto_migrate);
    }

    #[test]
    fn the_database_timeouts_suit_a_real_database() {
        let config = with(
            &[("DB_URL", "postgres://localhost/x")],
            &Environment::Production,
        )
        .unwrap();
        assert_eq!(config.database.connect_timeout, 5_000);
        assert_eq!(config.database.idle_timeout, 600_000);
    }

    #[test]
    fn a_service_can_state_its_own_database_defaults() {
        let defaults = Defaults {
            database: "svc",
            connect_timeout: 10_000,
            idle_timeout: 30_000,
            auto_migrate: false,
            ..Defaults::default()
        };
        let config = Config::from_lookup(&Environment::Development, &defaults, |_| None).unwrap();
        assert_eq!(config.database.connect_timeout, 10_000);
        assert_eq!(config.database.idle_timeout, 30_000);
        assert!(!config.database.auto_migrate);
        let lookup = |name: &str| (name == "DB_AUTO_MIGRATE").then(|| "on".to_string());
        let config = Config::from_lookup(&Environment::Development, &defaults, lookup).unwrap();
        assert!(config.database.auto_migrate);
    }

    #[test]
    fn a_service_can_state_its_own_http_defaults() {
        let defaults = Defaults {
            database: "",
            request_timeout_seconds: Some(10),
            cors_origins: Some(&["https://app.example"]),
            hsts: Some(false),
            compression: Some(false),
            ..Defaults::default()
        };
        for environment in [Environment::Development, Environment::Production] {
            let config = Config::from_lookup(&environment, &defaults, |_| None).unwrap();
            assert_eq!(config.http.timeout_seconds, 10, "{environment}");
            assert_eq!(config.http.cors_origins, ["https://app.example"]);
            assert!(
                !config.http.hsts && !config.http.compression,
                "{environment}"
            );
        }
        let lookup = |name: &str| match name {
            "REQUEST_TIMEOUT_SECONDS" => Some("30".to_string()),
            "CORS_ALLOWED_ORIGINS" => Some("https://other.example".to_string()),
            "HTTP_HSTS" | "HTTP_COMPRESSION" => Some("on".to_string()),
            _ => None,
        };
        let config = Config::from_lookup(&Environment::Production, &defaults, lookup).unwrap();
        assert_eq!(config.http.timeout_seconds, 30);
        assert_eq!(config.http.cors_origins, ["https://other.example"]);
        assert!(config.http.hsts && config.http.compression);
    }

    #[test]
    fn production_refuses_a_wildcard_cors_origin_from_a_services_defaults() {
        let defaults = Defaults {
            database: "",
            cors_origins: Some(&["*"]),
            ..Defaults::default()
        };
        let error = Config::from_lookup(&Environment::Production, &defaults, |_| None).unwrap_err();
        assert!(
            error.to_string().contains("CORS_ALLOWED_ORIGINS"),
            "{error}"
        );
        let config = Config::from_lookup(&Environment::Development, &defaults, |_| None).unwrap();
        assert_eq!(config.http.cors_origins, ["*"]);
    }

    #[test]
    fn a_task_is_not_refused_for_a_setting_only_the_listener_reads() {
        let defaults = Defaults {
            database: "",
            ..Defaults::default()
        };
        let listener = |name: &str| match name {
            "CORS_ALLOWED_ORIGINS" => Some("*".to_string()),
            "PORT" | "HTTP_HSTS" => Some("nope".to_string()),
            "HEADER_READ_TIMEOUT_SECONDS" => Some("5".to_string()),
            _ => None,
        };
        let production = Environment::Production;
        assert!(Config::from_lookup(&production, &defaults, listener).is_err());
        assert_eq!(listener("CORS_ALLOWED_ORIGINS").as_deref(), Some("*"));
        assert_eq!(listener("PORT").as_deref(), Some("nope"));
        let config = Config::for_task_from_lookup(&production, &defaults, listener).unwrap();
        assert_eq!(config.server.port, defaults.port);
        assert_eq!(config.http.cors_origins, Vec::<String>::new());
        assert_eq!(config.logger.warnings, Vec::<String>::new());

        // What a task reads is refused as it is for a start.
        let task = |name: &str| match name {
            "DB_READ_ONLY" | "LOG_LEVEL" => Some("tru".to_string()),
            "HOST" => Some("https://example.org".to_string()),
            _ => listener(name),
        };
        let error = Config::for_task_from_lookup(&production, &defaults, task).unwrap_err();
        assert!(error.to_string().contains("LOG_LEVEL"), "{error}");
        let config =
            Config::for_task_from_lookup(&Environment::Development, &defaults, task).unwrap();
        assert_eq!(config.server.host, "https://example.org");
    }

    #[test]
    fn every_listener_only_name_is_a_setting_axa_reads() {
        let config = with(&[], &Environment::Development).unwrap();
        let names: Vec<&str> = config
            .settings()
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        for name in LISTENER_ONLY {
            assert!(names.contains(name), "{name}");
        }
        assert!(!LISTENER_ONLY.contains(&"HOST"));
    }

    #[test]
    fn development_migrates_at_boot_by_default() {
        assert!(
            with(&[], &Environment::Development)
                .unwrap()
                .database
                .auto_migrate
        );
    }

    #[test]
    fn a_small_largest_pool_size_carries_the_smallest_with_it() {
        let pairs = [
            ("DB_URL", "postgres://localhost/x"),
            ("DB_MAX_CONNECTIONS", "1"),
        ];
        let config = with(&pairs, &Environment::Production).unwrap();
        assert_eq!(config.database.min_connections, 1);
        assert_eq!(config.database.max_connections, 1);
    }

    #[test]
    fn a_pool_that_cannot_exist_is_refused() {
        let url = ("DB_URL", "postgres://localhost/x");
        let pairs = [
            url,
            ("DB_MIN_CONNECTIONS", "9"),
            ("DB_MAX_CONNECTIONS", "3"),
        ];
        let text = with(&pairs, &Environment::Production)
            .unwrap_err()
            .to_string();
        assert!(text.contains("DB_MIN_CONNECTIONS"), "{text}");
        let pairs = [url, ("DB_MAX_CONNECTIONS", "0")];
        let text = with(&pairs, &Environment::Production)
            .unwrap_err()
            .to_string();
        assert!(text.contains("DB_MAX_CONNECTIONS"), "{text}");
        let config = with(&[("DB_MAX_CONNECTIONS", "0")], &Environment::Development).unwrap();
        assert_eq!(config.database.max_connections, 10);
        assert!(config.logger.warnings[0].contains("DB_MAX_CONNECTIONS"));
    }

    #[test]
    fn production_sends_a_strict_policy_by_default() {
        let config = with(
            &[("DB_URL", "postgres://localhost/x")],
            &Environment::Production,
        )
        .unwrap();
        assert_eq!(config.http.csp.as_deref(), Some(DEFAULT_CSP));
        assert_eq!(config.http.hsts_max_age, DEFAULT_HSTS_MAX_AGE);
    }

    #[test]
    fn the_permissions_policy_is_a_deny_list_unless_named_or_blanked() {
        let config = with(&[], &Environment::Development).unwrap();
        assert_eq!(
            config.http.permissions_policy.as_deref(),
            Some(DEFAULT_PERMISSIONS_POLICY)
        );
        let named = with(
            &[("HTTP_PERMISSIONS_POLICY", "camera=(self)")],
            &Environment::Development,
        )
        .unwrap();
        assert_eq!(
            named.http.permissions_policy.as_deref(),
            Some("camera=(self)")
        );
        let blank = with(
            &[("HTTP_PERMISSIONS_POLICY", " ")],
            &Environment::Development,
        )
        .unwrap();
        assert_eq!(blank.http.permissions_policy, None);
    }

    #[test]
    fn the_tenant_is_logged_only_when_asked_for() {
        let url = ("DB_URL", "postgres://localhost/x");
        for environment in [Environment::Development, Environment::Production] {
            let config = with(&[url], &environment).unwrap();
            assert!(!config.http.log_tenant, "{environment:?}");
        }
        let on = with(
            &[url, ("HTTP_LOG_TENANT", "true")],
            &Environment::Production,
        )
        .unwrap();
        assert!(on.http.log_tenant);
        let typo = [url, ("HTTP_LOG_TENANT", "ture")];
        assert!(with(&typo, &Environment::Production).is_err());
    }

    #[test]
    fn development_sends_no_policy_by_default() {
        let config = with(&[], &Environment::Development).unwrap();
        assert_eq!(config.http.csp, None);
    }

    #[test]
    fn a_service_can_name_its_own_policy_or_none() {
        let pairs = [
            ("DB_URL", "postgres://localhost/x"),
            ("HTTP_CONTENT_SECURITY_POLICY", "default-src 'self'"),
        ];
        let config = with(&pairs, &Environment::Production).unwrap();
        assert_eq!(config.http.csp.as_deref(), Some("default-src 'self'"));
        let pairs = [
            ("DB_URL", "postgres://localhost/x"),
            ("HTTP_CONTENT_SECURITY_POLICY", " "),
        ];
        assert_eq!(
            with(&pairs, &Environment::Production).unwrap().http.csp,
            None
        );
    }

    #[test]
    fn the_hsts_max_age_can_be_set() {
        let pairs = [
            ("DB_URL", "postgres://localhost/x"),
            ("HSTS_MAX_AGE_SECONDS", "63072000"),
        ];
        let config = with(&pairs, &Environment::Production).unwrap();
        assert_eq!(config.http.hsts_max_age, 63_072_000);
    }

    #[test]
    fn production_refuses_a_wildcard_cors_origin() {
        let pairs = [
            ("DB_URL", "postgres://localhost/x"),
            ("CORS_ALLOWED_ORIGINS", "*"),
        ];
        let error = with(&pairs, &Environment::Production).unwrap_err();
        assert!(error.to_string().contains("CORS_ALLOWED_ORIGINS"));
    }

    #[test]
    fn production_sends_no_cors_headers_until_origins_are_listed() {
        let url = ("DB_URL", "postgres://localhost/x");
        let none = with(&[url], &Environment::Production).unwrap();
        assert_eq!(none.http.cors_origins, Vec::<String>::new());
        let listed = with(
            &[
                url,
                (
                    "CORS_ALLOWED_ORIGINS",
                    " https://a.example , https://b.example ,",
                ),
            ],
            &Environment::Production,
        )
        .unwrap();
        assert_eq!(
            listed.http.cors_origins,
            ["https://a.example", "https://b.example"]
        );
    }

    #[test]
    fn production_port_applies_only_in_production() {
        let defaults = Defaults {
            port: 5150,
            production_port: Some(8080),
            database: "svc",
            ..Defaults::default()
        };
        let lookup = |name: &str| (name == "DB_URL").then(|| "postgres://localhost/x".to_string());
        let dev = Config::from_lookup(&Environment::Development, &defaults, lookup).unwrap();
        assert_eq!(dev.server.port, 5150);
        let prod = Config::from_lookup(&Environment::Production, &defaults, lookup).unwrap();
        assert_eq!(prod.server.port, 8080);
    }

    #[test]
    fn an_internal_port_is_set_apart_from_the_main_one() {
        let config = with(&[], &Environment::Development).unwrap();
        assert_eq!(config.server.internal_port, None);
        let config = with(&[("INTERNAL_PORT", "9090")], &Environment::Development).unwrap();
        assert_eq!(config.server.internal_port, Some(9090));
        let config = with(&[("INTERNAL_PORT", "0")], &Environment::Development).unwrap();
        assert_eq!(config.server.internal_port, None);
        let config = with(
            &[("PORT", "8000"), ("INTERNAL_PORT", "8000")],
            &Environment::Development,
        )
        .unwrap();
        assert_eq!(config.server.internal_port, None);
        assert!(
            config.logger.warnings[0].contains("INTERNAL_PORT"),
            "{:?}",
            config.logger.warnings
        );
    }

    #[test]
    fn an_unparsable_number_falls_back_to_the_default_with_a_warning() {
        let config = with(&[("PORT", "not-a-port")], &Environment::Development).unwrap();
        assert_eq!(config.server.port, DEFAULT_PORT);
        assert!(config.logger.warnings[0].contains("PORT"));
        assert!(config.logger.warnings[0].contains("not-a-port"));
    }

    #[test]
    fn session_settings_are_read_and_named_for_the_service_by_default() {
        let config = with(&[], &Environment::Development).unwrap();
        assert_eq!(config.database.statement_timeout_ms, 0);
        assert_eq!(config.database.application_name, "svc");
        assert!(!config.database.read_only);
        let pairs = [
            ("DB_STATEMENT_TIMEOUT_MS", "5000"),
            ("DB_APPLICATION_NAME", "orders-api"),
            ("DB_READ_ONLY", "true"),
        ];
        let config = with(&pairs, &Environment::Development).unwrap();
        assert_eq!(config.database.statement_timeout_ms, 5000);
        assert_eq!(config.database.application_name, "orders-api");
        assert!(config.database.read_only);
        let printed = format!("{:?}", config.settings());
        for name in [
            "DB_STATEMENT_TIMEOUT_MS",
            "DB_APPLICATION_NAME",
            "DB_READ_ONLY",
        ] {
            assert!(printed.contains(name), "{name}");
        }
    }

    #[test]
    fn production_refuses_an_application_name_postgres_would_change() {
        for name in ["has space", "é", "a;b"] {
            let pairs = [
                ("DB_URL", "postgres://localhost/x"),
                ("DB_APPLICATION_NAME", name),
            ];
            let error = with(&pairs, &Environment::Production).unwrap_err();
            assert!(error.to_string().contains("DB_APPLICATION_NAME"), "{name}");
        }
        let config = with(
            &[("DB_APPLICATION_NAME", "has space")],
            &Environment::Development,
        )
        .unwrap();
        assert_eq!(config.database.application_name, "");

        // With none set, the database name names the service only when Postgres keeps it.
        let named = |database: &'static str| {
            let defaults = Defaults {
                database,
                ..Defaults::default()
            };
            Config::from_lookup(&Environment::Development, &defaults, |_| None)
                .unwrap()
                .database
                .application_name
        };
        assert_eq!(named("orders"), "orders");
        assert_eq!(named("has space"), "");
    }

    /// Only a `SQLite` build can ask for what only Postgres and `MySQL` have.
    #[cfg(any(
        axa_db = "sqlite_sqlx",
        axa_db = "sqlite_seaorm",
        axa_db = "sqlite_diesel"
    ))]
    #[test]
    fn production_refuses_session_settings_on_sqlite() {
        for pair in [
            ("DB_STATEMENT_TIMEOUT_MS", "5000"),
            ("DB_READ_ONLY", "true"),
        ] {
            let error = with(
                &[("DB_URL", "sqlite://x.sqlite3"), pair],
                &Environment::Production,
            )
            .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("only with a Postgres or MySQL database"),
                "{error}"
            );
        }
    }

    /// A `MySQL` build takes the statement timeout and read-only mode, in production too.
    #[cfg(any(
        axa_db = "mysql_sqlx",
        axa_db = "mysql_seaorm",
        axa_db = "mysql_diesel",
        axa_db = "mysql_toasty"
    ))]
    #[test]
    fn production_takes_session_settings_on_mysql() {
        let config = with(
            &[
                ("DB_URL", "mysql://localhost/x"),
                ("DB_STATEMENT_TIMEOUT_MS", "5000"),
                ("DB_READ_ONLY", "true"),
            ],
            &Environment::Production,
        )
        .unwrap();
        assert_eq!(config.database.statement_timeout_ms, 5000);
        assert!(config.database.read_only);
    }

    #[test]
    fn production_refuses_an_unparsable_number() {
        for name in [
            "PORT",
            "HTTP_REQUEST_BODY_LIMIT_BYTE_COUNT",
            "REQUEST_TIMEOUT_SECONDS",
            "DB_MAX_CONNECTIONS",
        ] {
            let pairs = [("DB_URL", "postgres://localhost/x"), (name, "12x")];
            let error = with(&pairs, &Environment::Production).unwrap_err();
            let text = error.to_string();
            assert!(text.contains(name) && text.contains("12x"), "{text}");
        }
    }

    #[test]
    fn a_number_out_of_range_is_refused() {
        let pairs = [("DB_URL", "postgres://localhost/x"), ("PORT", "70000")];
        assert!(with(&pairs, &Environment::Production).is_err());
    }

    #[test]
    fn every_problem_is_named_at_once() {
        let pairs = [
            ("DB_URL", "postgres://localhost/x"),
            ("PORT", "x"),
            ("HTTP_HSTS", "tru"),
        ];
        let text = with(&pairs, &Environment::Production)
            .unwrap_err()
            .to_string();
        assert!(
            text.contains("PORT") && text.contains("HTTP_HSTS"),
            "{text}"
        );
    }

    #[test]
    fn valid_settings_raise_no_warnings() {
        let pairs = [
            ("PORT", " 8000 "),
            ("HTTP_HSTS", "off"),
            ("LOG_LEVEL", "warn"),
            ("LOG_FORMAT", "pretty"),
            ("LOG_FILTER", "my_service=trace"),
            ("WORKER_MODE", "BackgroundAsync"),
        ];
        let config = with(&pairs, &Environment::Development).unwrap();
        assert_eq!(config.logger.warnings, Vec::<String>::new());
        assert_eq!(config.server.port, 8000);
    }

    #[test]
    fn a_blank_value_counts_as_unset() {
        let pairs = [
            ("DB_URL", "postgres://localhost/x"),
            ("PORT", ""),
            ("HTTP_HSTS", " "),
        ];
        let config = with(&pairs, &Environment::Production).unwrap();
        assert_eq!(config.server.port, DEFAULT_PORT);
        assert!(config.http.hsts);
    }

    #[test]
    fn flags_accept_the_usual_spellings() {
        for value in ["1", "true", "YES", " on "] {
            let config = with(&[("HTTP_COMPRESSION", value)], &Environment::Development).unwrap();
            assert!(config.http.compression, "{value}");
        }
        let url = ("DB_URL", "postgres://localhost/x");
        for value in ["0", "false", "NO", " off "] {
            let pairs = [url, ("HTTP_HSTS", value)];
            let config = with(&pairs, &Environment::Production).unwrap();
            assert!(!config.http.hsts, "{value}");
            assert_eq!(config.logger.warnings, Vec::<String>::new());
        }
    }

    #[test]
    fn production_refuses_a_flag_it_does_not_know() {
        let pairs = [("DB_URL", "postgres://localhost/x"), ("HTTP_HSTS", "tru")];
        let text = with(&pairs, &Environment::Production)
            .unwrap_err()
            .to_string();
        assert!(text.contains("HTTP_HSTS") && text.contains("tru"), "{text}");
    }

    #[test]
    fn a_flag_it_does_not_know_keeps_its_default_with_a_warning() {
        let on = Environment::Other("staging".to_string());
        assert!(with(&[("DB_LOGGING", "nope")], &on).is_err());
        let config = with(&[("HTTP_COMPRESSION", "nope")], &Environment::Development).unwrap();
        assert!(!config.http.compression);
        assert!(config.logger.warnings[0].contains("HTTP_COMPRESSION"));
        let config = with(&[("LOG_ENABLE", "nope")], &Environment::Development).unwrap();
        assert!(config.logger.enable);
    }

    #[test]
    fn production_refuses_a_name_it_does_not_know() {
        for name in ["LOG_LEVEL", "LOG_FORMAT", "WORKER_MODE"] {
            let pairs = [("DB_URL", "postgres://localhost/x"), (name, "nonsense")];
            let error = with(&pairs, &Environment::Production).unwrap_err();
            assert!(error.to_string().contains(name), "{name}");
        }
    }

    #[test]
    fn a_bad_log_filter_is_refused_and_never_reaches_the_logger() {
        let pairs = [
            ("DB_URL", "postgres://localhost/x"),
            ("LOG_FILTER", "a=b=c"),
        ];
        let error = with(&pairs, &Environment::Production).unwrap_err();
        assert!(error.to_string().contains("LOG_FILTER"));
        let config = with(&[("LOG_FILTER", "a=b=c")], &Environment::Development).unwrap();
        assert_eq!(config.logger.override_filter, None);
    }

    #[test]
    fn an_invalid_value_under_a_secret_name_is_not_printed() {
        let vars = Settings::from_lookup(&Environment::Development, |_: &str| {
            Some("hunter2".to_string())
        });
        let _: u16 = vars.parsed("REDIS_PASSWORD_LENGTH", 1);
        let problems = vars.finish().unwrap();
        assert!(problems[0].contains("REDIS_PASSWORD_LENGTH"));
        assert!(!problems[0].contains("hunter2"), "{}", problems[0]);
    }

    #[test]
    fn redact_hides_secret_shaped_names() {
        for name in [
            "API_KEY",
            "jwt_secret",
            "DB_PASSWORD",
            "AUTH_TOKEN",
            "SIGNING_KEY",
        ] {
            assert_eq!(redact(name, "abc"), REDACTED, "{name}");
        }
        assert_eq!(redact("PORT", "abc"), "abc");
    }

    #[test]
    fn redact_hides_the_password_in_a_url() {
        let cases = [
            (
                "postgres://me:pw@h:5432/db",
                "postgres://me:[redacted]@h:5432/db",
            ),
            ("postgres://me:p/w@h/db", "postgres://me:[redacted]@h/db"),
            ("postgres://me:p@w@h/db", "postgres://me:[redacted]@h/db"),
            ("redis://token@h", "redis://[redacted]@h"),
            // A password that was not percent-encoded.
            ("postgres://me:p?w@h/db", "postgres://me:[redacted]@h/db"),
            ("postgres://me:p#w@h/db", "postgres://me:[redacted]@h/db"),
            ("postgres://me:12?w@h/db", "postgres://me:[redacted]@h/db"),
            ("postgres://me:p@w?x@h/db", "postgres://me:[redacted]@h/db"),
            ("postgres://me:p?w=1@h/db", "postgres://me:[redacted]@h/db"),
            (
                "postgres://me:p@w?x=1@h/db",
                "postgres://me:[redacted]@h/db",
            ),
            ("redis://to?ken@h", "redis://[redacted]@h"),
            // An address in a query is not one.
            (
                "postgres://me:pw@h:5432/db?email=a@example.com",
                "postgres://me:[redacted]@h:5432/db?email=a@example.com",
            ),
            (
                "postgres://[::1]/db?email=a@example.com",
                "postgres://[::1]/db?email=a@example.com",
            ),
            ("postgres://h:5432/db", "postgres://h:5432/db"),
            ("http://localhost", "http://localhost"),
        ];
        for (value, want) in cases {
            assert_eq!(redact("DB_URL", value), want);
        }
    }

    #[test]
    fn redact_hides_secret_pairs() {
        let cases = [
            (
                "postgres://h/db?password=pw&sslmode=require",
                "postgres://h/db?password=[redacted]&sslmode=require",
            ),
            (
                "host=h password=pw dbname=db",
                "host=h password=[redacted] dbname=db",
            ),
            (
                "host=h\tpassword=pw\ndbname=db",
                "host=h\tpassword=[redacted]\ndbname=db",
            ),
            ("host=h password='a b' dbname=db", REDACTED),
            (
                "host=h password = pw dbname=db",
                "host=h password = [redacted] dbname=db",
            ),
            (
                "Server=db; Pwd = s e c r e t; Database=app",
                "Server=db; Pwd = [redacted]; Database=app",
            ),
            ("Pwd={my;pw}", REDACTED),
            (
                "postgres://h/db?email=a@example.com",
                "postgres://h/db?email=a@example.com",
            ),
            ("sslmode=require", "sslmode=require"),
        ];
        for (value, want) in cases {
            assert_eq!(redact("DB_URL", value), want);
        }
    }

    #[test]
    fn redact_hides_a_whole_secret_value_in_each_form() {
        let cases = [
            // Semicolon-delimited: only `;` ends a value.
            (
                "server=tcp:db,1433;user=sa;password=XQ1?XQ2;database=app",
                "server=tcp:db,1433;user=sa;password=[redacted];database=app",
            ),
            (
                "server=db;password=XQ1&XQ2;database=app",
                "server=db;password=[redacted];database=app",
            ),
            (
                "server=db;password = XQ1,XQ2;database=app",
                "server=db;password = [redacted];database=app",
            ),
            (
                "jdbc:sqlserver://db:1433;password=XQ1&XQ2;encrypt=true",
                "jdbc:sqlserver://db:1433;password=[redacted];encrypt=true",
            ),
            // Keyword: only whitespace ends a value.
            (
                "host=db password=XQ1,XQ2 dbname=app",
                "host=db password=[redacted] dbname=app",
            ),
            (
                "host=db password=XQ1&XQ2?XQ3 dbname=app",
                "host=db password=[redacted] dbname=app",
            ),
            // A URL's query: only `&` ends a value.
            (
                "postgres://db/app?user=me&password=XQ1,XQ2&sslmode=require",
                "postgres://db/app?user=me&password=[redacted]&sslmode=require",
            ),
            (
                "postgres://db/app?password=XQ1;XQ2",
                "postgres://db/app?password=[redacted]",
            ),
            (
                "postgres://db/app?password=XQ1#XQ2?XQ3",
                "postgres://db/app?password=[redacted]",
            ),
            // Where it cannot be told where a value ends, the rest is hidden.
            (
                "postgres://db/app?password=XQ1&XQ2&sslmode=require",
                "postgres://db/app?password=[redacted]",
            ),
            (
                "host=db password=XQ1 XQ2 dbname=app",
                "host=db password=[redacted]",
            ),
            (
                "host=db password=XQ1;XQ2 dbname=app",
                "host=db password=[redacted]",
            ),
            ("password=XQ1;XQ2 dbname=app", "password=[redacted]"),
            ("password=XQ1;XQ2=XQ3 dbname=app", "password=[redacted]"),
            (
                "server=db;password=XQ1;XQ2;database=app",
                "server=db;password=[redacted]",
            ),
            (
                "host=db password= XQ1 dbname=app",
                "host=db password= [redacted] dbname=app",
            ),
        ];
        for (value, want) in cases {
            assert_eq!(redact("UPSTREAM", value), want, "{value}");
        }
    }

    #[test]
    fn every_setting_passes_through_redaction() {
        let config = with(
            &[
                ("DB_URL", "postgres://me:hunter2@h/db"),
                ("HOST", "https://me:hunter3@example.org"),
                ("LOG_FILTER", "svc=info"),
            ],
            &Environment::Development,
        )
        .unwrap();
        let text = format!("{:?}", config.settings());
        assert!(!text.contains("hunter"), "{text}");
    }

    #[test]
    fn the_command_line_overrides_only_what_start_and_health_give() {
        use clap::Parser;
        let parse = |args: &[&str]| Cli::try_parse_from(args).unwrap();
        let mut config = with(&[], &Environment::Development).unwrap();
        config.apply_cli(&parse(&["svc", "check"]));
        assert_eq!(config.server.port, DEFAULT_PORT);
        config.apply_cli(&parse(&["svc", "start", "--port", "9000"]));
        assert_eq!(config.server.port, 9000);
        assert_eq!(config.server.binding, "localhost");
        config.apply_cli(&parse(&["svc", "start", "--binding", "0.0.0.0"]));
        assert_eq!(config.server.binding, "0.0.0.0");
        assert_eq!(config.server.port, 9000);
        config.apply_cli(&parse(&["svc", "health"]));
        assert_eq!(config.server.port, 9000, "no port, no change");
        config.apply_cli(&parse(&["svc", "health", "--port", "9100"]));
        assert_eq!(config.server.port, 9100);
        assert_eq!(config.server.binding, "0.0.0.0");
    }

    #[test]
    fn tests_run_jobs_in_the_foreground() {
        assert_eq!(
            with(&[], &Environment::Test).unwrap().workers,
            WorkerMode::ForegroundBlocking
        );
        let config = with(&[("WORKER_MODE", "BackgroundAsync")], &Environment::Test).unwrap();
        assert_eq!(config.workers, WorkerMode::BackgroundAsync);
    }

    /// Settings read from `pairs`, for `environment`.
    fn reader<'a>(
        pairs: &'a [(&'a str, &'a str)],
        environment: &Environment,
    ) -> Settings<impl Fn(&str) -> Option<String> + 'a> {
        Settings::from_lookup(environment, move |name: &str| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_string())
        })
    }

    /// A file holding `text`, in a directory of this test's own, removed on drop.
    struct SecretFile(std::path::PathBuf);

    impl SecretFile {
        fn new(test: &str, contents: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("axa-{test}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("secret");
            std::fs::write(&path, contents).unwrap();
            Self(path)
        }

        fn path(&self) -> &str {
            self.0.to_str().unwrap()
        }
    }

    impl Drop for SecretFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(self.0.parent().unwrap());
        }
    }

    #[test]
    fn a_service_reads_its_own_settings_with_the_same_rules() {
        let pairs = [
            ("UPSTREAM_URL", "https://upstream.example"),
            ("UPSTREAM_RETRIES", " 5 "),
            ("UPSTREAM_GZIP", "on"),
            ("UPSTREAM_REGION", "  "),
        ];
        let settings = reader(&pairs, &Environment::Production);
        assert_eq!(
            settings.required("UPSTREAM_URL").as_deref(),
            Some("https://upstream.example")
        );
        assert_eq!(settings.parsed::<u32>("UPSTREAM_RETRIES", 3), 5);
        assert!(settings.flag("UPSTREAM_GZIP", false));
        assert_eq!(settings.optional("UPSTREAM_REGION"), None);
        assert_eq!(settings.text("UPSTREAM_REGION", "eu"), "  ");
        assert_eq!(settings.finish().unwrap(), Vec::<String>::new());
    }

    #[test]
    fn production_refuses_a_services_problems_and_development_warns() {
        let pairs = [("UPSTREAM_RETRIES", "three"), ("UPSTREAM_GZIP", "tru")];
        let read = |environment| {
            let settings = reader(&pairs, environment);
            let _: u32 = settings.parsed("UPSTREAM_RETRIES", 3);
            let _ = settings.flag("UPSTREAM_GZIP", false);
            let _ = settings.required("UPSTREAM_URL");
            settings.problem("UPSTREAM_REGION is not served");
            settings.finish()
        };
        let error = read(&Environment::Production).unwrap_err().to_string();
        for name in [
            "UPSTREAM_RETRIES",
            "UPSTREAM_GZIP",
            "UPSTREAM_URL is required",
            "UPSTREAM_REGION",
        ] {
            assert!(error.contains(name), "{name} in {error}");
        }
        let warnings = read(&Environment::Development).unwrap();
        assert_eq!(warnings.len(), 4, "{warnings:?}");
    }

    #[test]
    fn a_services_secret_is_never_quoted() {
        let pairs = [("UPSTREAM_TOKEN_LENGTH", "hunter2")];
        let settings = reader(&pairs, &Environment::Development);
        let _: u32 = settings.parsed("UPSTREAM_TOKEN_LENGTH", 1);
        settings.invalid("UPSTREAM_URL", "https://me:hunter2@upstream", "reachable");
        let warnings = settings.finish().unwrap().join("; ");
        assert!(warnings.contains("UPSTREAM_TOKEN_LENGTH"), "{warnings}");
        assert!(!warnings.contains("hunter2"), "{warnings}");
        let debug = settings_debug();
        assert!(!debug.contains("hunter2"), "{debug}");
        // It still says what it holds, short of the values.
        assert!(debug.starts_with("Settings {"), "{debug}");
        assert!(debug.contains("production: false"), "{debug}");
    }

    /// The `Debug` text of settings that hold a secret.
    fn settings_debug() -> String {
        let pairs = [("UPSTREAM_TOKEN", "hunter2")];
        format!("{:?}", reader(&pairs, &Environment::Development))
    }

    #[test]
    fn a_secret_may_come_from_a_file() {
        let file = SecretFile::new("secret-file", "hunter2\r\n");
        let pairs = [("UPSTREAM_TOKEN_FILE", file.path())];
        let settings = reader(&pairs, &Environment::Production);
        assert_eq!(
            settings.secret("UPSTREAM_TOKEN").as_deref(),
            Some("hunter2")
        );
        assert_eq!(settings.finish().unwrap(), Vec::<String>::new());

        let pairs = [("UPSTREAM_TOKEN", "hunter2")];
        let settings = reader(&pairs, &Environment::Production);
        assert_eq!(
            settings.required_secret("UPSTREAM_TOKEN").as_deref(),
            Some("hunter2")
        );
        assert!(settings.finish().is_ok());
    }

    #[test]
    fn a_secret_set_twice_or_unreadable_is_refused() {
        let file = SecretFile::new("secret-twice", "hunter2");
        let twice = [
            ("UPSTREAM_TOKEN", "hunter3"),
            ("UPSTREAM_TOKEN_FILE", file.path()),
        ];
        let settings = reader(&twice, &Environment::Production);
        assert_eq!(settings.required_secret("UPSTREAM_TOKEN"), None);
        let error = settings.finish().unwrap_err().to_string();
        assert!(error.contains("both set"), "{error}");
        assert!(!error.contains("hunter"), "{error}");
        assert!(!error.contains("required"), "{error}");

        let missing = [("UPSTREAM_TOKEN_FILE", "/no/such/axa/secret")];
        let settings = reader(&missing, &Environment::Production);
        assert_eq!(settings.secret("UPSTREAM_TOKEN"), None);
        let error = settings.finish().unwrap_err().to_string();
        assert!(error.contains("UPSTREAM_TOKEN_FILE"), "{error}");

        // The secret itself, set under the name for a file.
        let mistaken = [("UPSTREAM_TOKEN_FILE", "hunter2")];
        let settings = reader(&mistaken, &Environment::Production);
        assert_eq!(settings.secret("UPSTREAM_TOKEN"), None);
        let error = settings.finish().unwrap_err().to_string();
        assert!(error.contains("UPSTREAM_TOKEN_FILE"), "{error}");
        assert!(!error.contains("hunter2"), "{error}");
        let mistaken = [("DB_URL_FILE", "postgres://me:hunter2@db/svc")];
        let error = with(&mistaken, &Environment::Production)
            .unwrap_err()
            .to_string();
        assert!(error.contains("DB_URL_FILE"), "{error}");
        assert!(!error.contains("hunter2"), "{error}");
    }

    #[test]
    fn a_required_secret_that_is_unset_or_blank_is_a_problem() {
        let blank = SecretFile::new("secret-blank", " \n");
        for pairs in [vec![], vec![("UPSTREAM_TOKEN_FILE", blank.path())]] {
            let settings = reader(&pairs, &Environment::Production);
            assert_eq!(settings.required_secret("UPSTREAM_TOKEN"), None);
            let error = settings.finish().unwrap_err().to_string();
            assert!(
                error.contains("UPSTREAM_TOKEN or UPSTREAM_TOKEN_FILE is required"),
                "{error}"
            );
        }
        let settings = reader(&[], &Environment::Production);
        assert_eq!(settings.secret("UPSTREAM_TOKEN"), None);
        assert!(settings.finish().is_ok());
    }

    #[test]
    fn the_database_url_may_come_from_a_file() {
        let file = SecretFile::new("db-url-file", "postgres://me:hunter2@localhost/svc\n");
        let config = with(&[("DB_URL_FILE", file.path())], &Environment::Production).unwrap();
        assert_eq!(config.database.uri, "postgres://me:hunter2@localhost/svc");
        let both = [
            ("DB_URL", "postgres://localhost/svc"),
            ("DB_URL_FILE", file.path()),
        ];
        let error = with(&both, &Environment::Production)
            .unwrap_err()
            .to_string();
        assert!(error.contains("DB_URL and DB_URL_FILE"), "{error}");
        assert!(!error.contains("hunter2"), "{error}");
    }

    #[test]
    fn for_task_and_authority_host_and_timeout_overrides_settings_work() {
        let defaults = Defaults {
            database: "",
            ..Defaults::default()
        };
        let mut cfg = Config::for_task(&Environment::Test, &defaults).unwrap();
        cfg.server.internal_port = Some(9090);
        cfg.http.timeout_overrides = vec![TimeoutOverride {
            path_suffix: "/slow".to_string(),
            seconds: 120,
        }];
        let pairs = cfg.settings();
        let entry = pairs.iter().find(|(k, _)| *k == "timeout_overrides");
        assert_eq!(entry.map(|(_, v)| v.as_str()), Some("/slow:120"));
        let internal = pairs.iter().find(|(k, _)| *k == "INTERNAL_PORT");
        assert_eq!(internal.map(|(_, v)| v.as_str()), Some("9090"));

        assert_eq!(authority_host("[::1"), None);
        assert_eq!(authority_host("[::1]junk"), None);
        assert_eq!(authority_host("[::1]:5432"), Some("::1"));
    }

    #[test]
    fn redact_secret_pairs_and_database_traffic_cover_delimiters_and_valueless_params() {
        assert_eq!(redact_pairs("host=localhost;"), "host=localhost;");
        assert_eq!(
            redact_pairs("Server=db;Password=my secret,pass;User=sa"),
            "Server=db;Password=[redacted];User=sa"
        );
        assert_eq!(
            redact_pairs("host = localhost password = secret"),
            "host = localhost password = [redacted]"
        );
        assert_eq!(
            traffic("postgres://db.example.com/app?flag&sslmode=require"),
            Traffic::Private
        );
        // `u8::from_str_radix` accepts a leading `+`, so `%+a` must be rejected by both hex guards.
        assert_eq!(decode_query_component("%+a"), None);
        assert_eq!(decode_query_component("%20").as_deref(), Some(" "));
        assert!(process_var("PATH").is_some_and(|path| !path.is_empty()));
        assert_eq!(process_var("AXA_DEFINITELY_UNSET_VAR_XYZ"), None);
    }
}

#[cfg(test)]
mod properties {
    use proptest::prelude::*;

    use super::{decode_query_component, redact};

    proptest! {
        #[test]
        fn redact_hides_secrets_in_urls_and_keyword_pairs(
            scheme in "(postgres|postgresql|mysql|redis|https)",
            user in "[a-zA-Z][a-zA-Z0-9_-]{0,12}",
            host in "[a-z0-9.-]{1,20}",
            secret in "[A-Za-z0-9_!%^*]{8,24}",
        ) {
            let url = format!("{scheme}://{user}:{secret}@{host}/app?sslmode=require");
            let url_out = redact("DB_URL", &url);
            prop_assert!(!url_out.contains(&secret), "{}", url_out);

            let kw = format!("host={host} password = {secret} dbname=app");
            let kw_out = redact("DB_URL", &kw);
            prop_assert!(!kw_out.contains(&secret), "{}", kw_out);

            let braced = format!("Server={host};Pwd={{{secret}}};Database=app");
            let braced_out = redact("DB_URL", &braced);
            prop_assert!(!braced_out.contains(&secret), "{}", braced_out);
        }

        /// A secret may hold any character that does not end a value in its form.
        #[test]
        fn redact_hides_secrets_holding_the_other_forms_delimiters(
            semicolon in "[,&?#%=a-z]{0,6}",
            keyword in "[;,&?#%a-z]{0,6}",
            query in "[;,?#%a-z]{0,6}",
        ) {
            for (value, secret) in [
                (
                    format!("server=db;password=XQ{semicolon}QX;database=app"),
                    &semicolon,
                ),
                (format!("host=db password=XQ{keyword}QX dbname=app"), &keyword),
                (format!("password=XQ{keyword}QX dbname=app"), &keyword),
                (format!("postgres://db/app?password=XQ{query}QX&a=b"), &query),
            ] {
                let shown = redact("UPSTREAM", &value);
                prop_assert!(
                    !shown.contains("XQ") && !shown.contains("QX"),
                    "{value} {secret} -> {shown}"
                );
            }
        }

        #[test]
        fn decode_query_component_round_trips_safe_ascii_and_rejects_bad_escapes(
            raw in "[a-zA-Z0-9._~-]{0,32}",
            bad_hex in "[^0-9a-fA-F]",
        ) {
            let decoded = decode_query_component(&raw);
            prop_assert_eq!(decoded.as_deref(), Some(raw.as_str()));
            let incomplete = format!("{raw}%a");
            prop_assert!(decode_query_component(&incomplete).is_none());
            let invalid = format!("{raw}%{bad_hex}0");
            prop_assert!(decode_query_component(&invalid).is_none());
        }
    }
}
