//! Named command-line tasks.
//!
//! # The database type
//!
//! [`Task::run`], [`Tasks::run`], and [`Tasks::run_or_list`] take an [`AppContext`] with
//! the default database type, [`crate::context::Db`], not an `AppContext<D>` with an
//! explicitly named pool. A service whose context names another type runs its tasks
//! from its own command with that context.

use std::{collections::BTreeMap, sync::Arc};

use async_trait::async_trait;

use crate::{AppContext, Environment, Error, Result};

/// A task's name and description.
#[derive(Debug, Clone)]
pub struct TaskInfo {
    /// The name used to run it.
    pub name: String,
    /// One-line description.
    pub detail: String,
}

/// `key:value` arguments passed to a task.
#[derive(Debug, Clone, Default)]
pub struct Vars {
    /// The arguments.
    pub cli: BTreeMap<String, String>,
}

impl Vars {
    /// Build from parsed pairs.
    #[must_use]
    pub fn from_cli_args(args: Vec<(String, String)>) -> Self {
        Self {
            cli: args.into_iter().collect(),
        }
    }

    /// Get a required argument.
    ///
    /// # Errors
    ///
    /// Fails when the argument is missing.
    pub fn cli_arg(&self, key: &str) -> Result<&String> {
        self.cli
            .get(key)
            .ok_or_else(|| Error::Message(format!("missing task argument: {key}")))
    }
}

/// A runnable task.
#[async_trait]
pub trait Task: Send + Sync {
    /// The task's name and description.
    fn task(&self) -> TaskInfo;
    /// Whether it may run only in development or test, as a task that loads
    /// fixtures should, so that made-up records cannot reach real ones.
    fn development_only(&self) -> bool {
        false
    }
    /// Run it.
    async fn run(&self, ctx: &AppContext, vars: &Vars) -> Result<()>;
}

/// Whether a development-only task may run. As with `db reset`, both the process and
/// any `--environment` must allow it, so the flag cannot talk production out of this.
fn may_run_development_task(process: &Environment, chosen: &Environment) -> bool {
    !process.is_production_like() && !chosen.is_production_like()
}

/// The tasks a service offers.
#[derive(Clone, Default)]
pub struct Tasks {
    registered: BTreeMap<String, Arc<dyn Task>>,
}

impl Tasks {
    /// Add a task.
    pub fn register(&mut self, task: impl Task + 'static) {
        self.registered.insert(task.task().name, Arc::new(task));
    }

    /// Names and descriptions, sorted by name.
    #[must_use]
    pub fn list(&self) -> Vec<TaskInfo> {
        self.registered.values().map(|task| task.task()).collect()
    }

    /// Run a task by name.
    ///
    /// # Errors
    ///
    /// Fails when the name is unknown, when the task is
    /// [development only](Task::development_only) and this is not development or
    /// test, or when the task fails.
    pub async fn run(&self, name: &str, ctx: &AppContext, vars: &Vars) -> Result<()> {
        let task = self
            .registered
            .get(name)
            .ok_or_else(|| Error::Message(format!("unknown task: {name}")))?;
        if task.development_only()
            && !may_run_development_task(&Environment::from_env(), &ctx.environment)
        {
            return Err(Error::Message(format!(
                "refused: task {name} runs only in development or test"
            )));
        }
        task.run(ctx, vars).await
    }

    /// The `task` command: run `name` with `params`, its `key:value` arguments, or with
    /// no name print each task's name and description, one to a line, separated by a
    /// tab.
    ///
    /// # Errors
    ///
    /// As [`Tasks::run`], or when a parameter has no `:`.
    pub async fn run_or_list(
        &self,
        name: Option<&str>,
        ctx: &AppContext,
        params: &[String],
    ) -> Result<()> {
        let Some(name) = name else {
            print!("{}", self.listing());
            return Ok(());
        };
        self.run(name, ctx, &crate::cli::parse_vars(params)?).await
    }

    /// What `task` with no name prints.
    fn listing(&self) -> String {
        let mut text = String::new();
        for task in self.list() {
            text.push_str(&task.name);
            text.push('\t');
            text.push_str(&task.detail);
            text.push('\n');
        }
        text
    }
}

#[cfg(all(
    test,
    not(any(
        axa_db = "postgres_seaorm",
        axa_db = "mysql_seaorm",
        axa_db = "sqlite_seaorm",
        axa_db = "postgres_toasty",
        axa_db = "mysql_toasty"
    ))
))]
#[expect(clippy::unwrap_used, reason = "RCA-SCOPE-4: tests may unwrap")]
mod tests {
    use super::*;
    use crate::{
        Environment,
        config::{Config, Defaults},
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    static RUNS: AtomicUsize = AtomicUsize::new(0);

    struct Count;

    #[async_trait]
    impl Task for Count {
        fn task(&self) -> TaskInfo {
            TaskInfo {
                name: "count".to_string(),
                detail: "Counts".to_string(),
            }
        }

        async fn run(&self, _ctx: &AppContext, vars: &Vars) -> Result<()> {
            let by: usize = vars.cli_arg("by")?.parse().map_err(Error::wrap)?;
            RUNS.fetch_add(by, Ordering::SeqCst);
            Ok(())
        }
    }

    fn context() -> AppContext {
        let defaults = Defaults {
            database: "",
            ..Defaults::default()
        };
        let config = Config::from_lookup(&Environment::Test, &defaults, |_| None).unwrap();
        AppContext::with_test_db(Environment::Test, config)
    }

    #[tokio::test]
    async fn a_registered_task_runs_with_its_arguments() {
        let mut tasks = Tasks::default();
        tasks.register(Count);
        let vars = Vars::from_cli_args(vec![("by".to_string(), "2".to_string())]);
        tasks.run("count", &context(), &vars).await.unwrap();
        assert_eq!(RUNS.load(Ordering::SeqCst), 2);
    }

    struct Ordinary;

    #[async_trait]
    impl Task for Ordinary {
        fn task(&self) -> TaskInfo {
            TaskInfo {
                name: "ordinary".to_string(),
                detail: "Runs anywhere".to_string(),
            }
        }

        async fn run(&self, _ctx: &AppContext, _vars: &Vars) -> Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_task_for_any_environment_runs_in_production() {
        let defaults = Defaults {
            database: "",
            ..Defaults::default()
        };
        let config = Config::from_lookup(&Environment::Test, &defaults, |_| None).unwrap();
        let production = AppContext::with_test_db(Environment::Production, config);
        let mut tasks = Tasks::default();
        tasks.register(Ordinary);
        tasks
            .run("ordinary", &production, &Vars::default())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn an_unknown_task_is_an_error() {
        let error = Tasks::default()
            .run("nope", &context(), &Vars::default())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("unknown task"));
    }

    #[tokio::test]
    async fn a_missing_argument_is_an_error() {
        let mut tasks = Tasks::default();
        tasks.register(Count);
        let error = tasks
            .run("count", &context(), &Vars::default())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("missing task argument: by"));
    }

    #[tokio::test]
    async fn the_task_command_lists_with_no_name_and_runs_with_one() {
        let mut tasks = Tasks::default();
        tasks.register(Count);
        assert_eq!(tasks.listing(), "count\tCounts\n");
        tasks.run_or_list(None, &context(), &[]).await.unwrap();
        // A name reaches `run`, through the same argument parsing as `parse_vars`.
        let error = tasks
            .run_or_list(Some("nope"), &context(), &[])
            .await
            .unwrap_err();
        assert!(error.to_string().contains("unknown task: nope"), "{error}");
        let error = tasks
            .run_or_list(Some("count"), &context(), &["by".to_string()])
            .await
            .unwrap_err();
        assert!(error.to_string().contains("expected key:value"), "{error}");
    }

    #[test]
    fn tasks_list_their_names() {
        let mut tasks = Tasks::default();
        tasks.register(Count);
        assert_eq!(tasks.list()[0].name, "count");
    }

    struct Fixtures;

    #[async_trait]
    impl Task for Fixtures {
        fn task(&self) -> TaskInfo {
            TaskInfo {
                name: "fixtures".to_string(),
                detail: "Loads made-up records".to_string(),
            }
        }

        fn development_only(&self) -> bool {
            true
        }

        async fn run(&self, _ctx: &AppContext, _vars: &Vars) -> Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_task_runs_anywhere_unless_it_says_otherwise() {
        assert!(!Count.development_only());
        assert!(Fixtures.development_only());
        let defaults = Defaults {
            database: "",
            ..Defaults::default()
        };
        let config = Config::from_lookup(&Environment::Test, &defaults, |_| None).unwrap();
        let ctx = AppContext::with_test_db(Environment::Test, config);
        Fixtures.run(&ctx, &Vars::default()).await.unwrap();
    }

    #[test]
    fn a_development_task_needs_both_environments_to_allow_it() {
        use Environment::{Development, Production, Test};
        assert!(may_run_development_task(&Development, &Test));
        assert!(!may_run_development_task(&Production, &Test));
        assert!(!may_run_development_task(&Development, &Production));
        let staging = Environment::parse("staging");
        assert!(!may_run_development_task(&Development, &staging));
    }

    #[tokio::test]
    async fn a_development_task_is_refused_in_production() {
        let mut tasks = Tasks::default();
        tasks.register(Fixtures);
        let mut ctx = context();
        ctx.environment = Environment::Production;
        let error = tasks.run("fixtures", &ctx, &Vars::default()).await;
        assert!(error.unwrap_err().to_string().contains("refused"));
    }
}
