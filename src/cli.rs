//! The command line every service shares.
//!
//! A service parses [`Cli`] in `main` and matches on [`Command`] itself, so
//! the flow stays visible in its own code:
//!
//! ```text
//! service start [--worker | --all] [--binding ADDR] [--port PORT]
//! service db migrate | down [STEPS] | reset | status | truncate
//! service task [NAME] [KEY:VALUE ...]
//! service check
//! service health [--ready] [--port PORT]
//! ```

use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    process::ExitCode,
    time::Duration,
};

use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand, error::ErrorKind};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
};

use crate::{
    Environment, Error, Result,
    config::{Config, Defaults, redact},
    task::Vars,
};

/// The variable that confirms a command which destroys data. It must be `true`.
pub const DESTROY_DATA_VAR: &str = "AXA_DESTROY_DATA";

/// Parsed command line.
///
/// Read it with [`parse`], which gives `--help` and `--version` the service's
/// own name. `Cli::parse()` works too, and says nothing about the service. Both
/// refuse a command that must not destroy data here, and so does
/// `Cli::try_parse()`. `Cli::parse_from` and `Cli::try_parse_from` read no process
/// arguments, are for tests, and refuse nothing.
#[derive(Debug, Args)]
#[command(about = None, long_about = None)]
pub struct Cli {
    /// What to do.
    #[command(subcommand)]
    pub command: Command,
    /// Environment, overriding `APP_ENV`. It cannot make a deployment development or test.
    #[arg(short, long, global = true)]
    pub environment: Option<String>,
}

/// A subcommand.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run the service.
    Start {
        /// Run only the job worker.
        #[arg(short, long, conflicts_with = "all")]
        worker: bool,
        /// Run the server and the job worker together.
        #[arg(short, long, alias = "server-and-worker")]
        all: bool,
        /// Override the listening address.
        #[arg(short, long)]
        binding: Option<String>,
        /// Override the listening port.
        #[arg(short, long)]
        port: Option<u16>,
    },
    /// Manage the database.
    Db {
        /// Database action.
        #[command(subcommand)]
        command: DbCommand,
    },
    /// Run a named task, or list them when no name is given.
    Task {
        /// The task's name.
        name: Option<String>,
        /// `key:value` arguments.
        params: Vec<String>,
    },
    /// Validate the configuration, print the effective settings with secrets
    /// redacted, and exit. Touches no database or other dependency.
    Check,
    /// Ask the running server on this machine whether it is live, or with
    /// `--ready` ready, for an image with no `curl`. Exits non-zero if not.
    Health {
        /// Ask `/_health/ready` rather than `/_health/live`.
        #[arg(short, long)]
        ready: bool,
        /// Override the port to ask on.
        #[arg(short, long)]
        port: Option<u16>,
    },
}

/// A database action.
#[derive(Debug, Subcommand)]
pub enum DbCommand {
    /// Apply pending migrations.
    Migrate,
    /// Revert migrations.
    Down {
        /// How many to revert.
        #[arg(default_value_t = 1)]
        steps: u32,
    },
    /// Drop everything and reapply all migrations.
    Reset,
    /// Show which migrations have run.
    Status,
    /// Delete all rows.
    Truncate,
}

impl DbCommand {
    /// Whether this destroys data: `down`, `reset`, and `truncate`.
    #[must_use]
    pub const fn destroys_data(&self) -> bool {
        matches!(self, Self::Down { .. } | Self::Reset | Self::Truncate)
    }
}

/// Why `cli` must not run here, or `None` if it may.
///
/// `process` is the environment the process runs in, whatever `--environment`
/// says, so that the flag cannot talk a production process out of this: both
/// must allow it.
fn refusal(cli: &Cli, process: &Environment, confirmed: Option<&str>) -> Option<String> {
    let Command::Db { command } = &cli.command else {
        return None;
    };
    let chosen = cli.environment.as_deref().map(Environment::parse);
    let allowed = process.may_destroy_data(confirmed)
        && chosen
            .as_ref()
            .is_none_or(|environment| environment.may_destroy_data(confirmed));
    (command.destroys_data() && !allowed).then(|| {
        format!(
            "refused: `db down`, `db reset`, and `db truncate` destroy data, so they run \
             only in development or test, with {DESTROY_DATA_VAR}=true"
        )
    })
}

/// Why `--environment` must not be taken here, or `None` if it may.
///
/// `named` is what `APP_ENV` holds, if anything. Where it names production, or any
/// environment treated as production, the flag cannot make the process development or
/// test, which would turn off what protects a deployment. With `APP_ENV` unset nothing
/// disagrees with the flag, and it stands. `health` changes nothing and is let through.
fn weakening(cli: &Cli, named: Option<&str>) -> Option<String> {
    let command = match &cli.command {
        Command::Start { .. } => "start",
        Command::Db { .. } => "db",
        Command::Task { .. } => "task",
        Command::Check => "check",
        Command::Health { .. } => return None,
    };
    let named = named.filter(|name| !name.trim().is_empty())?;
    let process = Environment::parse(named);
    let chosen = cli.environment.as_deref().map(Environment::parse)?;
    if !process.is_production_like() || chosen.is_production_like() {
        return None;
    }
    // It is the operator's own text, and may hold anything.
    let process = process.to_string().escape_debug().to_string();
    let treated = if process == "production" {
        "a production deployment"
    } else {
        "a deployment, which gets production's rules, as any name but development and test does"
    };
    let last = if command == "check" {
        "Then run `check` again.".to_string()
    } else {
        format!("Then run `check` in place of `{command}` to see the settings it would use.")
    };
    Some(format!(
        "refused: `{command}` did not run, because --environment and APP_ENV disagree.

  APP_ENV        {process}
  --environment  {chosen}

APP_ENV says this process is {treated}.
--environment {chosen} would turn off what protects one. The service could then:

  - connect to a remote database without TLS
  - use a local database when DB_URL is missing
  - accept requests from any CORS origin
  - only warn about a setting that is not valid, and carry on without it
  - apply database migrations when it starts
  - run tasks meant for development only, such as loading test data

Nothing was started, and nothing was changed.

To fix this, do one of these:

  1. If this is a real deployment, leave out `--environment {chosen}` (or `-e {chosen}`).
     Look for it in the command you typed, or in the start command of the container,
     service unit, or script that ran this.

  2. If this is meant to be {chosen}, set APP_ENV={chosen} and leave out --environment.
     First check that DB_URL does not name a production database. APP_ENV may be set in
     your shell, a .env file, the container image, or the deployment's settings.

{last}"
    ))
}

/// Why reading the command line stopped.
#[derive(Debug)]
enum Stop {
    /// A bad argument, `--help`, or `--version`, for `clap` to answer.
    Clap(clap::Error),
    /// A command [`refusal`] or [`weakening`] keeps from running here.
    Refused(String),
}

/// Read `args` with `command`, then refuse what must not run in a process whose
/// `APP_ENV` is `named`, given the value of [`DESTROY_DATA_VAR`]. Every reader of the process's own command line goes
/// through this, so none can leave the refusal out.
fn read_from<I, T>(
    command: clap::Command,
    args: I,
    named: Option<&str>,
    confirmed: Option<&str>,
) -> std::result::Result<Cli, Stop>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let matches = command.try_get_matches_from(args).map_err(Stop::Clap)?;
    let cli = Cli::from_arg_matches(&matches).map_err(Stop::Clap)?;
    let process = Environment::resolve(named, cfg!(debug_assertions));
    match refusal(&cli, &process, confirmed).or_else(|| weakening(&cli, named)) {
        Some(message) => Err(Stop::Refused(message)),
        None => Ok(cli),
    }
}

/// [`read_from`] on this process's arguments and environment.
fn read(command: clap::Command) -> std::result::Result<Cli, Stop> {
    let confirmed = crate::config::process_var(DESTROY_DATA_VAR);
    read_from(
        command,
        std::env::args_os(),
        Environment::name().as_deref(),
        confirmed.as_deref(),
    )
}

/// [`read`], exiting as `clap` does on a bad argument, and with `1` on a refusal.
fn read_or_exit(command: clap::Command) -> Cli {
    match read(command) {
        Ok(cli) => cli,
        Err(Stop::Clap(error)) => error.exit(),
        Err(Stop::Refused(message)) => {
            eprintln!("{message}");
            std::process::exit(1);
        }
    }
}

// Written out rather than derived, so that `Cli::parse()` cannot leave the guard out:
// a service calling it is not told to read this.
impl CommandFactory for Cli {
    fn command() -> clap::Command {
        Self::augment_args(clap::Command::new(env!("CARGO_PKG_NAME")))
    }

    fn command_for_update() -> clap::Command {
        Self::augment_args_for_update(clap::Command::new(env!("CARGO_PKG_NAME")))
    }
}

fn stop_to_clap(stop: Stop) -> clap::Error {
    match stop {
        Stop::Clap(error) => error,
        Stop::Refused(message) => Cli::command().error(ErrorKind::InvalidValue, message),
    }
}

impl Parser for Cli {
    fn parse() -> Self {
        read_or_exit(Self::command())
    }

    fn try_parse() -> std::result::Result<Self, clap::Error> {
        read(Self::command()).map_err(stop_to_clap)
    }
}

/// The command line under a service's own name, version, and description.
fn command(name: &'static str, version: &'static str, about: &'static str) -> clap::Command {
    Cli::command().name(name).version(version).about(about)
}

/// Read the process's arguments, answering `--help` and `--version` for the
/// service rather than for this crate. Cargo fills these in for the crate that
/// writes them, so they must be written in the service:
///
/// ```no_run
/// let cli = axa::cli::parse(
///     env!("CARGO_PKG_NAME"),
///     env!("CARGO_PKG_VERSION"),
///     env!("CARGO_PKG_DESCRIPTION"),
/// );
/// ```
///
/// Exits as `clap` does on a bad argument, on `--help`, and on `--version`.
/// Exits non-zero, before the service runs anything, on a command that destroys
/// data outside development and test, or without [`DESTROY_DATA_VAR`] set to
/// `true`. Exits the same way, saying how to put it right, when `APP_ENV` names
/// production, or another deployment, and `--environment` says development or test, for
/// any command but `health`. `Cli::parse()` refuses the same. A service that flattens [`Command`] into a
/// parser of its own has neither, and must call `Environment::may_destroy_data` itself.
#[must_use]
pub fn parse(name: &'static str, version: &'static str, about: &'static str) -> Cli {
    read_or_exit(command(name, version, about))
}

/// Parse `key:value` task arguments.
///
/// # Errors
///
/// Fails on an argument with no `:`.
pub fn parse_vars(params: &[String]) -> Result<Vars> {
    let pairs = params
        .iter()
        .map(|param| {
            param
                .split_once(':')
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .ok_or_else(|| Error::Message(format!("expected key:value, got {param}")))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(Vars::from_cli_args(pairs))
}

impl Cli {
    /// The environment the command runs in: `--environment` when it is given, and
    /// otherwise `APP_ENV`, as [`Environment::from_env`] reads it.
    #[must_use]
    pub fn environment(&self) -> Environment {
        self.environment
            .as_deref()
            .map_or_else(Environment::from_env, Environment::parse)
    }

    /// The configuration for this command, read from the process environment: see
    /// [`Cli::config_from_lookup`].
    ///
    /// # Errors
    ///
    /// As [`Config::from_lookup`].
    pub fn config(&self, environment: &Environment, defaults: &Defaults) -> Result<Config> {
        self.config_from_lookup(environment, defaults, crate::config::process_var)
    }

    /// The configuration for this command: [`Config::for_task_from_lookup`] for `task`,
    /// which does not listen and so is not refused for a setting only a server reads,
    /// and [`Config::from_lookup`] for any other, with the command's `--binding` and
    /// `--port` applied, as [`Config::apply_cli`] does.
    ///
    /// # Errors
    ///
    /// As [`Config::from_lookup`].
    pub fn config_from_lookup(
        &self,
        environment: &Environment,
        defaults: &Defaults,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Result<Config> {
        let mut config = if matches!(self.command, Command::Task { .. }) {
            Config::for_task_from_lookup(environment, defaults, lookup)?
        } else {
            Config::from_lookup(environment, defaults, lookup)?
        };
        config.apply_cli(self);
        Ok(config)
    }
}

/// Answer `check` and `health`, which open nothing, so a service calls this first and
/// they work with its database or store missing. `None` for any other command, which is
/// the service's to run.
///
/// ```no_run
/// # async fn run(cli: axa::cli::Cli) -> axa::Result<()> {
/// use axa::config::Defaults;
///
/// let environment = cli.environment();
/// let defaults = Defaults::default();
/// if let Some(answered) = axa::cli::answer(&cli, &environment, &defaults).await {
///     return answered;
/// }
/// let config = cli.config(&environment, &defaults)?;
/// # Ok(())
/// # }
/// ```
pub async fn answer(
    cli: &Cli,
    environment: &Environment,
    defaults: &Defaults,
) -> Option<Result<()>> {
    answer_from(cli, environment, defaults, crate::config::process_var).await
}

/// [`answer`], reading settings through `lookup` rather than the process environment.
pub async fn answer_from(
    cli: &Cli,
    environment: &Environment,
    defaults: &Defaults,
    lookup: impl Fn(&str) -> Option<String>,
) -> Option<Result<()>> {
    match &cli.command {
        Command::Check => Some(check_with(environment, defaults, lookup)),
        Command::Health { ready, port } => {
            Some(health_from(environment, defaults, *ready, *port, lookup).await)
        }
        Command::Start { .. } | Command::Db { .. } | Command::Task { .. } => None,
    }
}

/// Run the `check` command: read the configuration as a real start would, and
/// print the report. Call it before connecting to anything.
///
/// This covers the settings `axa` reads. A service's own settings are its to
/// check, and [`redact`] is there for printing them.
///
/// # Errors
///
/// Fails when the configuration is refused, so `main` exits non-zero.
pub fn check(environment: &Environment, defaults: &Defaults) -> Result<()> {
    check_with(environment, defaults, crate::config::process_var)
}

/// [`check`], reading settings through `lookup` rather than the process environment,
/// so that a test, or a service that reads its settings from elsewhere, can run it.
///
/// # Errors
///
/// As [`check`].
pub fn check_with(
    environment: &Environment,
    defaults: &Defaults,
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<()> {
    check_with_extra(environment, defaults, &[], lookup)
}

/// [`check_with`], appending additional `(NAME, VALUE)` settings (for example from
/// `OidcSettings::redacted_settings`, `KeySetSource::redacted_settings`,
/// `MacKeyRing::redacted_settings`, or the service's own settings). Each extra pair is
/// also passed through [`redact`] before printing, as [`check_report_with_extra`] says.
///
/// # Errors
///
/// As [`check`].
pub fn check_with_extra(
    environment: &Environment,
    defaults: &Defaults,
    extra: &[(String, String)],
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<()> {
    let report = check_report_with_extra(environment, defaults, extra, lookup)?;
    print!("{report}");
    Ok(())
}

/// How long `health` waits for the server, from connecting to its answer.
pub const HEALTH_TIMEOUT: Duration = Duration::from_secs(5);

/// The `health` command: ask the server on this machine, at the configured binding
/// and its internal port if it has one, or else its port, for [`crate::health::LIVE`], or [`crate::health::READY`] with `ready`.
/// A binding to every address, such as `0.0.0.0`, is asked on loopback.
///
/// # Errors
///
/// Fails when the configuration is refused, the server cannot be reached in
/// [`HEALTH_TIMEOUT`], or it answers other than `2xx`, so `main` exits non-zero.
pub async fn health(
    environment: &Environment,
    defaults: &Defaults,
    ready: bool,
    port: Option<u16>,
) -> Result<()> {
    health_from(
        environment,
        defaults,
        ready,
        port,
        crate::config::process_var,
    )
    .await
}

/// [`health`], reading settings through `lookup` rather than the process environment.
///
/// # Errors
///
/// As [`health`].
pub async fn health_from(
    environment: &Environment,
    defaults: &Defaults,
    ready: bool,
    port: Option<u16>,
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<()> {
    let config = Config::from_lookup(environment, defaults, lookup)?;
    health_with(&config, ready, port).await
}

/// [`health`], for a configuration the service already holds, such as one with
/// settings of its own, rather than one read again from the process environment.
///
/// # Errors
///
/// When the server cannot be reached in [`HEALTH_TIMEOUT`], or answers other than
/// `2xx`.
pub async fn health_with(config: &Config, ready: bool, port: Option<u16>) -> Result<()> {
    let port = port
        .or(config.server.internal_port)
        .unwrap_or(config.server.port);
    let path = if ready {
        crate::health::READY
    } else {
        crate::health::LIVE
    };
    probe(&config.server.binding, port, path, HEALTH_TIMEOUT).await?;
    println!("{path}: ok");
    Ok(())
}

/// Ask `GET path` of the server at `binding` and `port`, and succeed on a `2xx`. A
/// binding to every address is asked on loopback.
///
/// # Errors
///
/// Fails when the server cannot be reached within `timeout`, or answers other than
/// `2xx`.
pub async fn probe(binding: &str, port: u16, path: &str, timeout: Duration) -> Result<()> {
    if !path.starts_with('/')
        || path
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte == b' ')
    {
        return Err(Error::string("health probe path is invalid"));
    }
    let host = match binding.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST).to_string(),
        Ok(IpAddr::V6(ip)) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST).to_string(),
        _ => binding.to_string(),
    };
    let ask = async {
        let mut stream = TcpStream::connect((host.as_str(), port)).await?;
        let request =
            format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).await?;
        let mut head = Vec::with_capacity(64);
        BufReader::new(stream.take(8192))
            .read_until(b'\n', &mut head)
            .await?;
        Ok::<_, std::io::Error>(head)
    };
    let head = tokio::time::timeout(timeout, ask)
        .await
        .map_err(|_| Error::string(&format!("{path}: no answer from port {port} in time")))?
        .map_err(|error| Error::string(&format!("{path}: port {port}: {error}")))?;
    let status = head
        .strip_suffix(b"\r\n")
        .and_then(|line| {
            line.strip_prefix(b"HTTP/1.1 ")
                .or_else(|| line.strip_prefix(b"HTTP/1.0 "))
        })
        // The reason phrase permits horizontal tabs, visible text and obs-text.
        .filter(|rest| {
            rest.get(3) == Some(&b' ')
                && rest
                    .iter()
                    .all(|byte| *byte == b'\t' || !byte.is_ascii_control())
        })
        .and_then(|rest| rest.get(..3))
        .and_then(|code| axum::http::StatusCode::from_bytes(code).ok())
        .map(|code| code.as_u16());
    match status {
        Some(code) if (200..300).contains(&code) => Ok(()),
        Some(code) => Err(Error::string(&format!("{path}: answered {code}"))),
        None => Err(Error::string(&format!("{path}: not an HTTP answer"))),
    }
}

/// Settings in the shared configuration that the selected pool cannot apply.
fn unsupported_pool_settings(adapter: &str) -> &'static [&'static str] {
    match adapter {
        "diesel" => &["DB_MIN_CONNECTIONS", "DB_IDLE_TIMEOUT", "DB_LOGGING"],
        "toasty" => &["DB_MIN_CONNECTIONS", "DB_LOGGING"],
        "sqlx" => &["DB_LOGGING"],
        _ => &[],
    }
}

/// The ends of the names that the crates' `redacted_settings` give to rows that hold no
/// secret, though `TOKEN` or `KEY` in them makes them look as if they might.
const PUBLIC_SUMMARY_ROWS: [&str; 7] = [
    "_AUDIT_MAC_KEY_ID",
    "_AUDIT_MAC_RETIRED_KEY_COUNT",
    "_PASETO_ALLOW_EMPTY_KEYS",
    "_PASETO_KEYS_REFRESH_SECS",
    "_PASETO_KEYS_URL",
    "_TOKEN_AUDIENCE",
    "_TOKEN_ISSUER",
];

/// The value of one of `check`'s extra rows as it is safe to print. A row the crates'
/// summaries leave public is masked by what its value holds, not by its name.
fn shown_extra(name: &str, value: &str) -> String {
    if value == "<unset>" {
        value.to_string()
    } else if PUBLIC_SUMMARY_ROWS.iter().any(|row| name.ends_with(row)) {
        redact("", value)
    } else {
        redact(name, value)
    }
}

/// The text the `check` command prints, reading settings through `lookup`.
/// Each line is one setting. Anything secret-shaped is replaced by
/// [`crate::config::REDACTED`].
///
/// # Errors
///
/// Fails when the configuration is refused.
pub fn check_report(
    environment: &Environment,
    defaults: &Defaults,
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<String> {
    check_report_with_extra(environment, defaults, &[], lookup)
}

/// [`check_report`], appending `extra` settings (each passed through [`redact`]) so
/// optional subcrates and service-specific settings appear in the same `check` output.
///
/// A secret-shaped name hides its value, except for `<unset>`, and for the public rows
/// of the crates' summaries: names ending `_TOKEN_ISSUER`, `_TOKEN_AUDIENCE`,
/// `_PASETO_KEYS_URL`, `_PASETO_KEYS_REFRESH_SECS`, `_PASETO_ALLOW_EMPTY_KEYS`,
/// `_AUDIT_MAC_KEY_ID`, and `_AUDIT_MAC_RETIRED_KEY_COUNT`. Those are still passed
/// through [`redact`] by value, so a password or secret pair in one is hidden. Give a
/// setting of the service's own that is secret a name with none of those endings.
///
/// # Errors
///
/// Fails when the configuration is refused.
pub fn check_report_with_extra(
    environment: &Environment,
    defaults: &Defaults,
    extra: &[(String, String)],
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<String> {
    let config = Config::from_lookup(environment, defaults, &lookup)?;
    let mut lines = vec![format!(
        "APP_ENV={}",
        redact("APP_ENV", &environment.to_string())
    )];
    let settings = config.settings().into_iter();
    lines.extend(settings.map(|(name, value)| format!("{name}={value}")));
    lines.extend(
        extra
            .iter()
            .map(|(name, value)| format!("{name}={}", shown_extra(name, value))),
    );
    let warnings = config.logger.warnings.iter();
    lines.extend(warnings.map(|warning| format!("warning: {warning}")));
    let adapter = env!("AXA_SELECTED_DB");
    let driver = adapter
        .rsplit_once('_')
        .map_or(adapter, |(_, driver)| driver);
    for name in unsupported_pool_settings(driver) {
        if lookup(name).is_some_and(|value| !value.trim().is_empty()) {
            lines.push(format!("warning: {adapter} does not apply {name}"));
        }
    }
    Ok(lines.join("\n") + "\n")
}

/// The line [`exit_code`] writes for a failure: the error's own words, with no Rust
/// around them. A control character in the message, a line break among them, becomes a
/// space, so that one failure is one line in whatever collects stderr, and text inside
/// an error cannot pass for a line of its own.
fn failure_line(error: &impl std::fmt::Display) -> String {
    format!("error: {}", crate::error::one_line(error))
}

/// The exit status for a `main` to return: success for `Ok`, and for an error, failure,
/// after writing `error: ` and the error's message to stderr as one line.
///
/// A `main` that returns a `Result` has its error printed by Rust in debug form, as
/// `Error: Message("CORS_ALLOWED_ORIGINS must list origins in production, not *")`. The
/// person who reads a refused start is an operator, so this prints the message alone.
/// The status is still the service's `main`'s to give: this function exits nothing.
///
/// ```no_run
/// use std::process::ExitCode;
///
/// async fn run() -> axa::Result<()> {
///     // Read the configuration, build the router, serve.
///     Ok(())
/// }
///
/// #[tokio::main]
/// async fn main() -> ExitCode {
///     axa::cli::exit_code(run().await)
/// }
/// ```
#[must_use = "the status is for `main` to return"]
pub fn exit_code<E: std::fmt::Display>(result: std::result::Result<(), E>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{}", failure_line(&error));
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::REDACTED;

    #[test]
    fn check_names_only_explicit_unsupported_pool_settings() {
        let defaults = Defaults::default();
        let report = |key: &str| {
            check_report(&Environment::Test, &defaults, |name| {
                (key == name).then(|| "1".to_string())
            })
            .unwrap()
        };
        for (name, drivers) in [
            ("DB_LOGGING", &["sqlx", "toasty", "diesel"][..]),
            ("DB_MIN_CONNECTIONS", &["toasty", "diesel"][..]),
            ("DB_IDLE_TIMEOUT", &["diesel"][..]),
        ] {
            for driver in ["sqlx", "toasty", "diesel", "seaorm"] {
                assert_eq!(
                    unsupported_pool_settings(driver).contains(&name),
                    drivers.contains(&driver)
                );
            }
            let selected = env!("AXA_SELECTED_DB");
            let expected = drivers.iter().any(|driver| selected.ends_with(driver));
            assert_eq!(
                report(name).contains(&format!("does not apply {name}")),
                expected
            );
        }
        assert!(!report("").contains("does not apply"));
    }

    #[test]
    fn a_failure_is_written_as_its_message_alone() {
        let refused =
            Config::from_lookup(
                &Environment::Production,
                &Defaults::default(),
                |name| match name {
                    "CORS_ALLOWED_ORIGINS" => Some("*".to_owned()),
                    "DB_URL" => Some("postgres://localhost/service".to_owned()),
                    _ => None,
                },
            )
            .unwrap_err();
        let line = failure_line(&refused);
        assert!(line.starts_with("error: "), "{line}");
        assert!(line.contains("CORS_ALLOWED_ORIGINS"), "{line}");
        // Nothing of Rust's debug form: no variant name, no quotes around the message.
        assert!(!line.contains("Message("), "{line}");
        assert!(!line.contains('"'), "{line}");
        assert!(!line.contains('\n'), "{line}");
    }

    #[test]
    fn a_failure_with_line_breaks_is_still_one_line() {
        let line = failure_line(&"first\nerror: forged\r\nthird\ttab");
        assert_eq!(line, "error: first error: forged  third tab");
    }

    #[test]
    fn exit_code_is_success_for_ok_and_failure_for_an_error() {
        let ok: Result<()> = Ok(());
        assert_eq!(exit_code(ok), ExitCode::SUCCESS);
        assert_eq!(exit_code(Err::<(), _>("refused")), ExitCode::FAILURE);
    }

    #[test]
    fn reading_the_process_arguments_agrees_between_parse_paths() {
        // The test harness's own arguments decide the outcome; both paths must agree.
        let read = read(Cli::command()).is_ok();
        assert_eq!(Cli::try_parse().is_ok(), read);
    }

    #[tokio::test]
    async fn health_from_refuses_a_closed_port_and_a_refused_configuration() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let error = health_from(
            &Environment::Test,
            &Defaults::default(),
            true,
            Some(port),
            |name| (name == "BINDING").then(|| "127.0.0.1".to_string()),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains(&port.to_string()), "{error}");
        let bad = health_from(
            &Environment::Production,
            &Defaults::default(),
            false,
            None,
            |name| match name {
                "PORT" => Some("not a port".to_string()),
                "DB_URL" => Some("postgres://localhost/app".to_string()),
                _ => None,
            },
        )
        .await
        .unwrap_err();
        assert!(bad.to_string().contains("PORT"), "{bad}");
    }

    #[tokio::test]
    async fn probe_refuses_paths_with_control_characters_or_spaces() {
        for bad in [
            "/_health/live\r\nX-Injected: 1",
            "/_health/live HTTP/1.1",
            "no-slash",
        ] {
            let error = probe("127.0.0.1", 1241, bad, Duration::from_secs(1))
                .await
                .unwrap_err();
            assert!(error.to_string().contains("invalid"), "{bad}: {error}");
        }
    }

    #[test]
    fn task_arguments_keep_colons_in_values() {
        let vars = parse_vars(&["url:http://x:1".to_string()]).unwrap();
        assert_eq!(vars.cli_arg("url").unwrap(), "http://x:1");
    }

    #[test]
    fn task_argument_without_a_colon_is_refused() {
        assert!(parse_vars(&["oops".to_string()]).is_err());
    }

    fn parse(args: &[&str]) -> Cli {
        Cli::try_parse_from(args).unwrap()
    }

    #[test]
    fn start_takes_its_options() {
        let cli = parse(&[
            "svc",
            "start",
            "--all",
            "--port",
            "9000",
            "--binding",
            "0.0.0.0",
        ]);
        assert!(matches!(
            cli.command,
            Command::Start {
                worker: false,
                all: true,
                binding: Some(ref b),
                port: Some(9000),
            } if b == "0.0.0.0"
        ));
    }

    #[test]
    fn the_older_spelling_of_all_still_works() {
        let cli = Cli::try_parse_from(["svc", "start", "--server-and-worker"]).unwrap();
        assert!(matches!(cli.command, Command::Start { all: true, .. }));
    }

    #[test]
    fn worker_and_all_conflict() {
        assert!(Cli::try_parse_from(["svc", "start", "--worker", "--all"]).is_err());
    }

    #[test]
    fn database_commands_parse() {
        let cli = parse(&["svc", "db", "down", "3"]);
        assert!(matches!(
            cli.command,
            Command::Db {
                command: DbCommand::Down { steps: 3 }
            }
        ));
        let cli = parse(&["svc", "db", "down"]);
        assert!(matches!(
            cli.command,
            Command::Db {
                command: DbCommand::Down { steps: 1 }
            }
        ));
    }

    #[test]
    fn task_takes_a_name_and_parameters() {
        let cli = parse(&["svc", "task", "seed", "a:1", "b:2"]);
        assert!(matches!(
            cli.command,
            Command::Task {
                name: Some(ref n),
                ref params,
            } if n == "seed" && params == &["a:1", "b:2"]
        ));
    }

    #[test]
    fn the_environment_flag_works_after_the_subcommand() {
        let cli = parse(&["svc", "start", "--environment", "production"]);
        assert_eq!(cli.environment.as_deref(), Some("production"));
    }

    #[test]
    fn health_takes_ready_and_a_port() {
        assert!(matches!(
            parse(&["svc", "health"]).command,
            Command::Health {
                ready: false,
                port: None
            }
        ));
        assert!(matches!(
            parse(&["svc", "health", "--ready", "--port", "9000"]).command,
            Command::Health {
                ready: true,
                port: Some(9000)
            }
        ));
    }

    /// A server on a local port that answers each connection with `answer`.
    async fn answering(answer: &'static str) -> (u16, tokio::task::JoinHandle<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut asked = vec![0_u8; 1024];
            let read = stream.read(&mut asked).await.unwrap();
            stream.write_all(answer.as_bytes()).await.unwrap();
            String::from_utf8_lossy(&asked[..read]).to_string()
        });
        (port, server)
    }

    #[tokio::test]
    async fn health_requires_a_complete_status_line_and_ignores_the_body() {
        for (bytes, passes) in [
            (&b"HTTP/1.1 200 OK\r\n\r\n"[..], true),
            (b"HTTP/1.1 503 Down\r\n\r\n", false),
            (b"HTTP/1.1 200", false),
            (b"HTTP/1.1 2000 wrong\r\n\r\n", false),
            (b"HTTP/1.1 200 OK\rbroken\r\n", false),
            (b"HTTP/1.1 200 \0\r\n", false),
            (b"HTTP/1.1 200 \x7f\r\n", false),
            (b"HTTP/1.1 200 \t\xff\r\n", true),
            (b"HTTP/1.0 200 OK\r\nContent-Length: 1\r\n\r\n\xff", true),
        ] {
            for split in [0, 11] {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let port = listener.local_addr().unwrap().port();
                let server = tokio::spawn(async move {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    let _ = stream.read(&mut [0; 1024]).await.unwrap();
                    let (first, last) = bytes.split_at(split);
                    stream.write_all(first).await.unwrap();
                    tokio::task::yield_now().await;
                    stream.write_all(last).await.unwrap();
                });
                let result = probe("127.0.0.1", port, crate::health::LIVE, HEALTH_TIMEOUT).await;
                server.await.unwrap();
                assert_eq!(result.is_ok(), passes, "{bytes:?} at {split}: {result:?}");
            }
        }
    }

    #[tokio::test]
    async fn health_passes_on_a_2xx_and_asks_the_path() {
        let (port, server) = answering("HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n").await;
        probe("0.0.0.0", port, crate::health::READY, HEALTH_TIMEOUT)
            .await
            .unwrap();
        let asked = server.await.unwrap();
        assert!(
            asked.starts_with("GET /_health/ready HTTP/1.1\r\n"),
            "{asked}"
        );
    }

    #[tokio::test]
    async fn health_fails_on_any_other_answer_or_none() {
        let (port, _server) = answering("HTTP/1.1 503 Service Unavailable\r\n\r\n").await;
        let error = probe("127.0.0.1", port, crate::health::READY, HEALTH_TIMEOUT)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("answered 503"), "{error}");
        let (port, _server) = answering("garbage").await;
        assert!(
            probe("127.0.0.1", port, crate::health::LIVE, HEALTH_TIMEOUT)
                .await
                .is_err()
        );
        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = closed.local_addr().unwrap().port();
        drop(closed);
        assert!(
            probe("127.0.0.1", port, crate::health::LIVE, HEALTH_TIMEOUT)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn health_gives_up_on_a_server_that_does_not_answer() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let error = probe(
            "127.0.0.1",
            port,
            crate::health::LIVE,
            Duration::from_millis(200),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("in time"), "{error}");
        drop(listener);
    }

    #[test]
    fn check_takes_no_arguments() {
        assert!(matches!(parse(&["svc", "check"]).command, Command::Check));
        assert!(Cli::try_parse_from(["svc", "check", "extra"]).is_err());
    }

    fn report(pairs: &[(&'static str, &'static str)], environment: &Environment) -> Result<String> {
        let pairs = pairs.to_vec();
        let defaults = Defaults {
            database: "svc",
            ..Defaults::default()
        };
        check_report(environment, &defaults, move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_string())
        })
    }

    #[test]
    fn check_prints_the_effective_settings() {
        let text = report(
            &[("DB_URL", "postgres://localhost/db"), ("PORT", "8000")],
            &Environment::Production,
        )
        .unwrap();
        for line in [
            "APP_ENV=production",
            "PORT=8000",
            "BINDING=0.0.0.0",
            "HTTP_HSTS=true",
            "REQUEST_TIMEOUT_SECONDS=60",
            "WORKER_MODE=BackgroundQueue",
            "dangerously_truncate=false",
        ] {
            assert!(text.lines().any(|l| l == line), "{line} is not in {text}");
        }
    }

    #[test]
    fn check_reports_a_services_own_http_defaults() {
        let defaults = Defaults {
            database: "",
            request_timeout_seconds: Some(10),
            ..Defaults::default()
        };
        let text = check_report(&Environment::Production, &defaults, |_| None).unwrap();
        assert!(
            text.lines().any(|l| l == "REQUEST_TIMEOUT_SECONDS=10"),
            "{text}"
        );
    }

    #[test]
    fn check_never_prints_a_password() {
        let text = report(
            &[
                (
                    "DB_URL",
                    "postgres://me:hunter2@localhost/db?sslpassword=abc",
                ),
                ("HOST", "https://me:hunter3@example.org"),
            ],
            &Environment::Production,
        )
        .unwrap();
        assert!(!text.contains("hunter2"), "{text}");
        assert!(!text.contains("hunter3"), "{text}");
        assert!(!text.contains("abc"), "{text}");
        assert!(
            text.contains(&format!("postgres://me:{REDACTED}@localhost/db")),
            "{text}"
        );
    }

    #[test]
    fn check_refuses_what_a_start_would_refuse() {
        let error = report(&[], &Environment::Production).unwrap_err();
        assert!(error.to_string().contains("DB_URL"));
        let pairs = [("DB_URL", "postgres://localhost/db"), ("HTTP_HSTS", "tru")];
        let error = report(&pairs, &Environment::Production).unwrap_err();
        assert!(error.to_string().contains("HTTP_HSTS"));
    }

    #[test]
    fn check_shows_warnings_outside_production() {
        let text = report(&[("HTTP_HSTS", "tru")], &Environment::Development).unwrap();
        assert!(text.contains("warning: HTTP_HSTS"), "{text}");
    }

    #[test]
    fn command_line_is_well_formed() {
        Cli::command().debug_assert();
    }

    #[test]
    fn help_and_version_speak_for_the_service() {
        let mut command = command("case-folder", "7.8.9", "Holds case folders.");
        assert_eq!(command.render_version(), "case-folder 7.8.9\n");
        let help = command.render_long_help().to_string();
        assert!(help.contains("Holds case folders."), "{help}");
        assert!(!help.contains("Axum"), "{help}");
    }

    #[test]
    fn only_down_reset_and_truncate_destroy_data() {
        assert!(DbCommand::Down { steps: 1 }.destroys_data());
        assert!(DbCommand::Reset.destroys_data());
        assert!(DbCommand::Truncate.destroys_data());
        assert!(!DbCommand::Migrate.destroys_data());
        assert!(!DbCommand::Status.destroys_data());
    }

    #[test]
    fn a_destructive_command_is_refused_outside_development_and_test() {
        for process in [
            Environment::Production,
            Environment::Other("staging".to_string()),
        ] {
            for command in ["reset", "truncate", "down"] {
                let cli = parse(&["svc", "db", command]);
                assert!(refusal(&cli, &process, Some("true")).is_some(), "{command}");
            }
        }
    }

    #[test]
    fn a_destructive_command_needs_confirming() {
        let cli = parse(&["svc", "db", "truncate"]);
        assert!(refusal(&cli, &Environment::Development, None).is_some());
        assert!(refusal(&cli, &Environment::Test, Some("yes")).is_some());
        assert!(refusal(&cli, &Environment::Development, Some("true")).is_none());
        assert!(refusal(&cli, &Environment::Test, Some("true")).is_none());
    }

    #[test]
    fn the_environment_flag_cannot_lift_the_refusal() {
        let cli = parse(&["svc", "db", "reset", "--environment", "test"]);
        let refused = refusal(&cli, &Environment::Production, Some("true"));
        assert!(refused.is_some());
        // It can only add to it.
        let cli = parse(&["svc", "db", "reset", "--environment", "production"]);
        let refused = refusal(&cli, &Environment::Development, Some("true"));
        assert!(refused.is_some());
    }

    #[test]
    fn the_environment_flag_cannot_make_a_deployment_development_or_test() {
        let read = |args: &[&str], named: Option<&str>| {
            read_from(command("svc", "1.0.0", "A service."), args, named, None)
        };
        for (named, shown) in [
            ("production", "production"),
            ("PROD", "production"),
            ("staging", "staging"),
        ] {
            for (typed, chosen) in [("test", "test"), ("dev", "development")] {
                for args in [
                    &["svc", "start"][..],
                    &["svc", "db", "migrate"],
                    &["svc", "task", "seed"],
                    &["svc", "check"],
                ] {
                    let args = [args, &["--environment", typed]].concat();
                    let Err(Stop::Refused(message)) = read(&args, Some(named)) else {
                        panic!("{args:?} was let through with APP_ENV={named}");
                    };
                    for said in [
                        format!("`{}` did not run", args[1]),
                        format!("APP_ENV        {shown}\n"),
                        format!("--environment  {chosen}\n"),
                        "Nothing was started, and nothing was changed.".to_string(),
                        format!("leave out `--environment {chosen}`"),
                        format!("set APP_ENV={chosen}"),
                        "DB_URL".to_string(),
                        if shown == "production" {
                            "APP_ENV says this process is a production deployment.".to_string()
                        } else {
                            "gets production's rules, as any name but".to_string()
                        },
                        if args[1] == "check" {
                            "Then run `check` again.".to_string()
                        } else {
                            format!("Then run `check` in place of `{}`", args[1])
                        },
                    ] {
                        assert!(message.contains(&said), "{said} is not in {message}");
                    }
                }
            }
        }
        // Another deployment's name, a process that is no deployment, one that says
        // nothing, no flag, and a health check.
        for (args, named) in [
            (&["svc", "start", "-e", "staging"][..], Some("production")),
            (&["svc", "start", "-e", "test"], Some("development")),
            (&["svc", "start", "-e", "test"], Some("  ")),
            (&["svc", "start", "-e", "test"], None),
            (&["svc", "start"], Some("production")),
            (&["svc", "health", "-e", "test"], Some("production")),
        ] {
            assert!(read(args, named).is_ok(), "{args:?} {named:?}");
        }
        // What APP_ENV holds cannot write to the terminal.
        let Err(Stop::Refused(message)) = read(&["svc", "start", "-e", "test"], Some("a\x1b[2Jb"))
        else {
            panic!("let through");
        };
        assert!(!message.contains('\x1b'), "{message}");
    }

    #[test]
    fn other_commands_are_never_refused() {
        for args in [
            &["svc", "db", "migrate"][..],
            &["svc", "db", "status"],
            &["svc", "check"],
            &["svc", "start"],
        ] {
            let cli = parse(args);
            assert_eq!(refusal(&cli, &Environment::Production, None), None);
        }
    }

    #[test]
    fn nothing_says_this_crate_is_the_service() {
        let help = Cli::command().render_long_help().to_string();
        assert!(!help.contains("Axum"), "{help}");
        assert!(Cli::try_parse_from(["svc", "--version"]).is_err());
    }

    #[test]
    fn the_written_out_parser_reads_what_the_derived_one_did() {
        let cli = parse(&["svc", "--environment", "test", "db", "reset"]);
        assert_eq!(cli.environment.as_deref(), Some("test"));
        assert!(matches!(
            cli.command,
            Command::Db {
                command: DbCommand::Reset
            }
        ));
        assert!(Cli::try_parse_from(["svc"]).is_err());
        assert!(Cli::command().get_about().is_none());
    }

    #[test]
    fn reading_the_command_line_refuses_as_the_guard_says_and_lets_the_rest_through() {
        let read = |args: &[&str], process: Environment, confirmed: Option<&str>| {
            read_from(
                command("svc", "1.0.0", "A service."),
                args,
                Some(&process.to_string()),
                confirmed,
            )
        };
        let refused = read(
            &["svc", "db", "reset"],
            Environment::Production,
            Some("true"),
        );
        assert!(matches!(
            refused,
            Err(Stop::Refused(ref message)) if message.contains(DESTROY_DATA_VAR)
        ));
        assert!(matches!(
            read(&["svc", "db", "truncate"], Environment::Test, None),
            Err(Stop::Refused(_))
        ));
        assert!(matches!(
            read(
                &["svc", "--environment", "production", "db", "down"],
                Environment::Development,
                Some("true")
            ),
            Err(Stop::Refused(_))
        ));
        let cli = read(&["svc", "db", "reset"], Environment::Test, Some("true")).unwrap();
        assert!(matches!(
            cli.command,
            Command::Db {
                command: DbCommand::Reset
            }
        ));
        let cli = read(&["svc", "start"], Environment::Production, None).unwrap();
        assert!(matches!(cli.command, Command::Start { .. }));

        assert!(matches!(
            read(&["svc", "nope"], Environment::Test, None),
            Err(Stop::Clap(ref error)) if error.kind() == ErrorKind::InvalidSubcommand
        ));
        assert!(matches!(
            read(&["svc", "--version"], Environment::Test, None),
            Err(Stop::Clap(ref version))
                if version.kind() == ErrorKind::DisplayVersion
                    && version.to_string() == "svc 1.0.0\n"
        ));
    }

    #[tokio::test]
    async fn the_health_command_asks_the_port_it_is_given() {
        let defaults = Defaults {
            database: "",
            ..Defaults::default()
        };
        let (port, server) = answering("HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n").await;
        health(&Environment::Test, &defaults, true, Some(port))
            .await
            .unwrap();
        let asked = server.await.unwrap();
        assert!(asked.starts_with("GET /_health/ready "), "{asked}");
        let (port, server) = answering("HTTP/1.1 204 No Content\r\n\r\n").await;
        health(&Environment::Test, &defaults, false, Some(port))
            .await
            .unwrap();
        let asked = server.await.unwrap();
        assert!(asked.starts_with("GET /_health/live "), "{asked}");
    }

    #[tokio::test]
    async fn health_with_asks_the_configured_internal_port_or_the_one_given() {
        let defaults = Defaults {
            database: "",
            ..Defaults::default()
        };
        let (internal, server) = answering("HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n").await;
        let internal_port = internal.to_string();
        let config = Config::from_lookup(&Environment::Test, &defaults, |name| {
            (name == "INTERNAL_PORT").then(|| internal_port.clone())
        })
        .unwrap();
        health_with(&config, false, None).await.unwrap();
        assert!(server.await.unwrap().starts_with("GET /_health/live "));
        let (given, server) = answering("HTTP/1.1 204 No Content\r\n\r\n").await;
        health_with(&config, true, Some(given)).await.unwrap();
        assert!(server.await.unwrap().starts_with("GET /_health/ready "));
    }

    #[test]
    fn the_environment_flag_beats_app_env() {
        let cli = Cli::try_parse_from(["service", "check", "--environment", "production"]).unwrap();
        assert_eq!(cli.environment(), Environment::Production);
        let cli = Cli::try_parse_from(["service", "check"]).unwrap();
        assert_eq!(cli.environment(), Environment::from_env());
    }

    #[test]
    fn a_commands_configuration_is_read_as_a_task_or_a_start_would_read_it() {
        let defaults = Defaults {
            database: "",
            ..Defaults::default()
        };
        let listener = |name: &str| (name == "CORS_ALLOWED_ORIGINS").then(|| "*".to_string());
        let production = Environment::Production;
        let task = Cli::try_parse_from(["service", "task", "verify"]).unwrap();
        assert!(
            task.config_from_lookup(&production, &defaults, listener)
                .is_ok()
        );
        let start = Cli::try_parse_from(["service", "start", "--port", "4000"]).unwrap();
        assert!(
            start
                .config_from_lookup(&production, &defaults, listener)
                .is_err()
        );
        // The command's flags are applied.
        let config = start
            .config_from_lookup(&Environment::Development, &defaults, |_| None)
            .unwrap();
        assert_eq!(config.server.port, 4000);
    }

    #[tokio::test]
    async fn answer_takes_check_and_health_and_leaves_the_rest() {
        async fn answered(args: &[&str]) -> Option<bool> {
            let defaults = Defaults {
                database: "",
                ..Defaults::default()
            };
            let cli = Cli::try_parse_from(args).unwrap();
            let refused = |name: &str| (name == "PORT").then(|| "nope".to_string());
            answer_from(&cli, &Environment::Production, &defaults, refused)
                .await
                .map(|result| result.is_ok())
        }
        assert_eq!(answered(&["service", "check"]).await, Some(false));
        assert_eq!(answered(&["service", "health"]).await, Some(false));
        for args in [
            &["service", "start"][..],
            &["service", "task"],
            &["service", "db", "status"],
        ] {
            assert_eq!(answered(args).await, None, "{args:?}");
        }
        // `answer` reads the process environment and leaves the same commands.
        let defaults = Defaults {
            database: "",
            ..Defaults::default()
        };
        let check = Cli::try_parse_from(["service", "check"]).unwrap();
        assert!(
            answer(&check, &Environment::Test, &defaults)
                .await
                .is_some()
        );
        let start = Cli::try_parse_from(["service", "start"]).unwrap();
        assert!(
            answer(&start, &Environment::Test, &defaults)
                .await
                .is_none()
        );
    }

    #[test]
    fn check_with_reads_its_settings_through_the_lookup() {
        let defaults = Defaults {
            database: "",
            ..Defaults::default()
        };
        let asked = std::cell::RefCell::new(Vec::new());
        check_with(&Environment::Test, &defaults, |name| {
            asked.borrow_mut().push(name.to_string());
            None
        })
        .unwrap();
        let asked = asked.into_inner();
        for name in ["PORT", "BINDING", "DB_URL"] {
            assert!(
                asked.iter().any(|asked| asked == name),
                "{name} in {asked:?}"
            );
        }
    }

    #[tokio::test]
    async fn command_for_update_config_check_and_ipv6_unspecified_probe_work() {
        let update = Cli::command_for_update();
        assert_eq!(update.get_name(), env!("CARGO_PKG_NAME"));

        let defaults = Defaults {
            database: "",
            ..Defaults::default()
        };
        let cli = parse(&["svc", "start"]);
        assert!(cli.config(&Environment::Test, &defaults).is_ok());
        assert!(check(&Environment::Test, &defaults).is_ok());

        // `::` maps to IPv6 loopback (`::1`) and fails quickly on an unused port.
        assert!(
            probe("::", 1, crate::health::LIVE, Duration::from_millis(50))
                .await
                .is_err()
        );
        let refused = stop_to_clap(Stop::Refused("not allowed".to_string()));
        assert_eq!(refused.kind(), ErrorKind::InvalidValue);
    }

    #[test]
    fn check_shows_no_part_of_a_password_in_a_query() {
        let url = "postgres://db/app?user=me&password=XQ1,XQ2&sslmode=require";
        let report = check_report(&Environment::Development, &Defaults::default(), |name| {
            (name == "DB_URL").then(|| url.to_string())
        })
        .unwrap();
        assert!(!report.contains("XQ"), "{report}");
    }

    #[cfg(all(feature = "paseto-key-fetch", feature = "audit-log"))]
    #[test]
    fn check_shows_what_a_crates_summary_left_public() {
        let url = "https://keys.example.org/v1/keys";
        let source =
            crate::paseto::key_fetch::KeySetSource::from_lookup("ESM", "auth", "esm", |name| {
                (name == "ESM_PASETO_KEYS_URL").then(|| url.to_string())
            })
            .unwrap();
        let ring = crate::audit_log::MacKeyRing::new(
            "esm",
            "k7",
            "0123456789abcdef0123456789abcdef_live_k7",
        )
        .unwrap();
        let mut extra = source.redacted_settings("ESM");
        extra.extend(ring.redacted_settings("ESM"));
        let report =
            check_report_with_extra(&Environment::Test, &Defaults::default(), &extra, |_| None)
                .unwrap();
        for (name, value) in &extra {
            let row = format!("{name}={value}\n");
            assert!(report.contains(&row), "{row} in {report}");
        }
        assert!(report.contains("ESM_TOKEN_ISSUER=auth\n"), "{report}");
    }

    #[test]
    fn check_masks_a_public_summary_row_by_its_value() {
        let extra = [(
            "ESM_PASETO_KEYS_URL".to_string(),
            "https://me:XQ1@keys.example.org/k?token=XQ2".to_string(),
        )];
        let report =
            check_report_with_extra(&Environment::Test, &Defaults::default(), &extra, |_| None)
                .unwrap();
        assert!(!report.contains("XQ"), "{report}");
        assert!(report.contains("@keys.example.org/k?token="), "{report}");
    }

    #[test]
    fn check_report_with_extra_appends_and_redacts_extension_settings() {
        let defaults = Defaults {
            database: "",
            ..Defaults::default()
        };
        let extra = vec![
            (
                "APP_OIDC_ISSUER".to_string(),
                "https://id.example.org".to_string(),
            ),
            (
                "APP_CUSTOM_SECRET".to_string(),
                "super-sensitive-value".to_string(),
            ),
        ];
        let report =
            check_report_with_extra(&Environment::Test, &defaults, &extra, |_| None).unwrap();
        assert!(report.contains("APP_OIDC_ISSUER=https://id.example.org\n"));
        assert!(report.contains(&format!("APP_CUSTOM_SECRET={}\n", crate::config::REDACTED)));
        assert!(!report.contains("super-sensitive-value"), "{report}");
        check_with_extra(&Environment::Test, &defaults, &extra, |_| None).unwrap();
    }
}
