//! A service built with Axa.
//!
//! `main` stays ordinary Axum: it parses the shared CLI (`start`, `db`, `task`,
//! `check`, `health`), reads settings and `*_FILE` secrets from the environment,
//! starts the logger, builds the router, and serves it until `SIGTERM` or Ctrl-C.

use axa::{
    Environment, Result,
    cli::{self, Command, DbCommand},
    config::{Defaults, Settings},
    logger,
    prelude::AppContext,
    server,
    task::Tasks,
};

mod routes;

/// The name the logger and the local database use. Change it to the service's own.
const SERVICE_NAME: &str = "service_template";

/// The default settings for this service. An empty database name means no database.
fn defaults() -> Defaults {
    Defaults {
        database: "",
        ..Defaults::default()
    }
}

/// Read the service's own secret-capable settings through [`Settings`], supporting
/// `SERVICE_API_KEY` or a mounted file via `SERVICE_API_KEY_FILE`.
fn read_service_settings<F: Fn(&str) -> Option<String>>(
    environment: &Environment,
    lookup: F,
) -> Result<(Option<String>, Vec<String>)> {
    let settings = Settings::from_lookup(environment, lookup);
    let api_key = settings.secret("SERVICE_API_KEY");
    let warnings = settings.finish()?;
    Ok((api_key, warnings))
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    // A refused start is written as its message alone, for whoever operates the service.
    cli::exit_code(run().await)
}

/// Parse the command line, answer `check` and `health`, or serve until told to stop.
async fn run() -> Result<()> {
    let parsed = cli::parse(
        env!("CARGO_PKG_NAME"),
        env!("CARGO_PKG_VERSION"),
        env!("CARGO_PKG_DESCRIPTION"),
    );
    let environment = parsed.environment();
    let defaults = defaults();

    if matches!(parsed.command, Command::Check) {
        let (_, warnings) = read_service_settings(&environment, |name| std::env::var(name).ok())?;
        for warning in warnings {
            eprintln!("warning: {warning}");
        }
    }
    if let Some(answered) = cli::answer(&parsed, &environment, &defaults).await {
        return answered;
    }

    // Production refuses settings that are unsafe or cannot be read, here, before
    // anything starts.
    let config = parsed.config(&environment, &defaults)?;
    let (_api_key, warnings) =
        read_service_settings(&environment, |name| std::env::var(name).ok())?;
    logger::init(SERVICE_NAME, &config.logger);
    for warning in warnings {
        eprintln!("warning: {warning}");
    }

    let ctx = AppContext::new(environment, (), config);
    match parsed.command {
        Command::Start { worker: true, .. } | Command::Start { all: true, .. } => Err(
            axa::Error::Message("this service has no job worker configured".to_string()),
        ),
        Command::Start { .. } => {
            let server_config = ctx.config.server.clone();
            let router = routes::routes().into_app(ctx)?;
            server::serve(router, &server_config).await
        }
        Command::Task { name, params } => {
            Tasks::default()
                .run_or_list(name.as_deref(), &ctx, &params)
                .await
        }
        Command::Db {
            command:
                DbCommand::Migrate
                | DbCommand::Down { .. }
                | DbCommand::Reset
                | DbCommand::Status
                | DbCommand::Truncate,
        } => Err(axa::Error::Message(
            "this service has no database configured".to_string(),
        )),
        Command::Check | Command::Health { .. } => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;

    /// The service's router under the `test` environment.
    pub(crate) fn app() -> axum::Router {
        let config =
            axa::config::Config::from_lookup(&Environment::Test, &defaults(), |_| None).unwrap();
        routes::routes()
            .into_app(AppContext::new(Environment::Test, (), config))
            .unwrap()
    }

    #[tokio::test]
    async fn the_health_routes_answer() {
        for path in ["/_health/live", "/_health/ready", "/_health/startup"] {
            let request = Request::builder().uri(path).body(Body::empty()).unwrap();
            let response = app().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{path}");
        }
    }

    #[tokio::test]
    async fn the_service_answers_its_own_route() {
        let request = Request::builder()
            .uri("/api/v1/status")
            .body(Body::empty())
            .unwrap();
        let response = app().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.headers().contains_key("x-request-id"));
    }

    #[tokio::test]
    async fn cli_answer_handles_check_without_connecting() {
        let parsed = cli::Cli {
            command: Command::Check,
            environment: None,
        };
        let answered = cli::answer_from(&parsed, &Environment::Production, &defaults(), |_| None)
            .await
            .expect("check is answered by cli::answer_from");
        assert!(answered.is_ok());

        let refused = cli::answer_from(&parsed, &Environment::Production, &defaults(), |name| {
            (name == "CORS_ALLOWED_ORIGINS").then(|| "*".to_string())
        })
        .await
        .expect("check is answered by cli::answer_from");
        assert!(refused.is_err());
    }

    #[test]
    fn secret_mount_reads_file_and_refuses_conflict_in_production() {
        let path = std::env::temp_dir().join(format!(
            "service-template-secret-{}.txt",
            std::process::id()
        ));
        std::fs::write(&path, "test-mounted-secret\n").unwrap();
        let path_str = path.to_string_lossy().into_owned();

        let (loaded, warnings) = read_service_settings(&Environment::Production, |name| {
            (name == "SERVICE_API_KEY_FILE").then(|| path_str.clone())
        })
        .unwrap();
        assert_eq!(loaded.as_deref(), Some("test-mounted-secret"));
        assert_eq!(warnings, [] as [String; 0]);

        let conflict = read_service_settings(&Environment::Production, |name| match name {
            "SERVICE_API_KEY" => Some("direct".to_string()),
            "SERVICE_API_KEY_FILE" => Some(path_str.clone()),
            _ => None,
        });
        assert!(conflict.is_err());

        let unreadable = read_service_settings(&Environment::Production, |name| {
            (name == "SERVICE_API_KEY_FILE")
                .then(|| "/nonexistent/axa-service-template-secret".to_string())
        });
        assert!(unreadable.is_err());

        let _ = std::fs::remove_file(&path);
    }
}
