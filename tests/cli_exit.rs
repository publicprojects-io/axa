#![allow(
    clippy::unwrap_used,
    reason = "RCA-SCOPE-4: tests may unwrap, expect and index"
)]
//! `axa::cli::parse` and `Cli::parse()` as a process meets them: they exit on a bad
//! argument, on `--help` and `--version`, and, with `1`, on a command that destroys
//! data where that is refused. `cli::exit_code` is here too, as what it writes and the
//! status it gives are a process's. A function that exits cannot be called in a test's own
//! process, so this test starts itself again with the arguments it wants read.
//!
//! It has no test harness (`harness = false`), so the child's arguments are exactly
//! the ones given here, and none of the harness's.

use std::process::{Command, ExitCode, Output};

use axa::{
    Environment,
    cli::{self, Cli},
    config::{Config, Defaults},
};
use clap::Parser;

/// Set in the child, naming which reader it calls.
const ROLE: &str = "AXA_CLI_EXIT_TEST_ROLE";

fn main() -> ExitCode {
    match std::env::var(ROLE).as_deref() {
        // A `main` that hands a refused configuration to `cli::exit_code`.
        Ok("exit_code") => {
            let environment = Environment::from_env();
            let refused =
                Config::from_lookup(&environment, &Defaults::default(), |name| match name {
                    "CORS_ALLOWED_ORIGINS" => Some("*".to_owned()),
                    "DB_URL" => Some("postgres://localhost/service".to_owned()),
                    _ => None,
                });
            return cli::exit_code(refused.map(|_| ()));
        }
        // Both commands take settings from the process.
        Ok("health") => {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            return cli::exit_code(runtime.block_on(cli::health(
                &Environment::Production,
                &Defaults::default(),
                false,
                Some(1),
            )));
        }
        Ok("check") => {
            return cli::exit_code(cli::check(&Environment::from_env(), &Defaults::default()));
        }
        Ok("parse") => {
            let cli = cli::parse("svc", "9.9.9", "A test service.");
            println!("read {:?}", cli.command);
        }
        Ok("trait") => {
            let cli = Cli::parse();
            println!("read {:?}", cli.command);
        }
        _ => parent(),
    }
    ExitCode::SUCCESS
}

/// Run this binary as the child with `role`, `args`, and the process environment `app_env`.
fn child(role: &str, args: &[&str], app_env: &str) -> Output {
    run(role, args, app_env, None)
}

/// [`child`], with `cli::DESTROY_DATA_VAR` set to `confirmed` when given.
fn run(role: &str, args: &[&str], app_env: &str, confirmed: Option<&str>) -> Output {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(args)
        .env(ROLE, role)
        .env("APP_ENV", app_env)
        .env_remove(cli::DESTROY_DATA_VAR);
    if let Some(confirmed) = confirmed {
        command.env(cli::DESTROY_DATA_VAR, confirmed);
    }
    command.output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn parent() {
    // A service's own name and version answer `--version`, and the process exits 0.
    let output = child("parse", &["--version"], "development");
    assert_eq!(output.status.code(), Some(0_i32));
    assert!(text(&output.stdout).contains("svc 9.9.9"));

    let output = child("parse", &["--help"], "development");
    assert_eq!(output.status.code(), Some(0_i32));
    assert!(text(&output.stdout).contains("A test service."));

    // A bad argument exits as clap does, with 2.
    let output = child("parse", &["--no-such-flag"], "development");
    assert_eq!(output.status.code(), Some(2_i32));
    let output = child("trait", &["--no-such-flag"], "development");
    assert_eq!(output.status.code(), Some(2_i32));

    // A command that destroys data is refused, with 1 and before anything runs, in
    // production even when confirmed, and anywhere unconfirmed.
    for role in ["parse", "trait"] {
        for (app_env, confirmed) in [
            ("production", Some("true")),
            ("production", None),
            ("development", None),
        ] {
            let output = run(role, &["db", "reset"], app_env, confirmed);
            assert_eq!(
                output.status.code(),
                Some(1_i32),
                "{role} {app_env} {confirmed:?}"
            );
            assert!(text(&output.stderr).contains("refused"), "{role}");
            assert!(!text(&output.stdout).contains("read"), "{role}");
        }
    }

    // It reads where it is allowed, and a harmless command reads in production.
    for role in ["parse", "trait"] {
        for (args, app_env, confirmed) in [
            (["db", "reset"], "development", Some("true")),
            (["db", "status"], "production", None),
        ] {
            let output = run(role, &args, app_env, confirmed);
            assert_eq!(
                output.status.code(),
                Some(0_i32),
                "{role} {args:?} {app_env}"
            );
            assert!(text(&output.stdout).contains("read"), "{role}");
        }
    }
    // A flag that would turn off production's rules is refused with 1, before anything
    // runs, telling whoever started it why and what to do.
    for role in ["parse", "trait"] {
        let output = child(role, &["start", "--environment", "test"], "production");
        assert_eq!(output.status.code(), Some(1_i32), "{role}");
        let stderr = text(&output.stderr);
        assert!(
            stderr.starts_with("refused: `start` did not run"),
            "{stderr}"
        );
        assert!(stderr.contains("To fix this, do one of these:"), "{stderr}");
        assert!(!text(&output.stdout).contains("read"), "{role}");
    }
    // `check` reads the process's own settings: one that production refuses exits 1, and
    // the same one in development is reported, and exits 0.
    for (app_env, code) in [("production", 1_i32), ("development", 0_i32)] {
        let output = Command::new(std::env::current_exe().unwrap())
            .env_clear()
            .env(ROLE, "check")
            .env("APP_ENV", app_env)
            .env("CORS_ALLOWED_ORIGINS", "*")
            .env("DB_URL", "postgres://localhost/service")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{app_env}");
        let refused = text(&output.stderr).contains("CORS_ALLOWED_ORIGINS");
        assert_eq!(refused, app_env == "production", "{app_env}");
        assert_eq!(text(&output.stdout).is_empty(), refused, "{app_env}");
    }

    #[cfg(unix)]
    health_rejects_non_utf8_settings();

    // A refused start, handed to `cli::exit_code`, exits 1 with the message alone on
    // stderr: one line, and none of Rust's debug form. An accepted one exits 0, silent.
    let output = child("exit_code", &[], "production");
    assert_eq!(output.status.code(), Some(1_i32));
    let stderr = text(&output.stderr);
    assert_eq!(
        stderr,
        "error: CORS_ALLOWED_ORIGINS must list origins in production, not *\n"
    );
    let output = child("exit_code", &[], "development");
    assert_eq!(output.status.code(), Some(0_i32));
    assert_eq!(text(&output.stderr), "");

    println!("cli_exit: ok");
}

#[cfg(unix)]
fn health_rejects_non_utf8_settings() {
    use std::os::unix::ffi::OsStringExt as _;
    let output = Command::new(std::env::current_exe().unwrap())
        .env_clear()
        .env(ROLE, "health")
        .env("DB_URL", "postgres://localhost/service")
        .env("PORT", std::ffi::OsString::from_vec(vec![0xff]))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1_i32));
    let stderr = text(&output.stderr);
    assert!(stderr.contains("PORT"), "{stderr}");
}
