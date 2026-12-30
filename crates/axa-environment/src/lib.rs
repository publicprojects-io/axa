//! Which environment a service runs in.
//!
//! `axa` re-exports this crate as `axa::environment`. It has no dependencies,
//! so a migration crate can use it without depending on `axa`, and a safety
//! guard cannot drift from the service's own order of lookup.
//!
//! ```
//! use axa_environment::Environment;
//!
//! // `name` gives what is set, and `from_env` what that means.
//! let guarded = Environment::from_env().is_production_like();
//! # let _ = (guarded, Environment::name());
//! ```
//!
//! With nothing set, a debug build is development and a release build is
//! production, so a release binary started with no variables gets the strict
//! rules. The build profile is read from `cfg!(debug_assertions)`, so a release
//! profile that turns debug assertions on is treated as a debug build.

use std::fmt;

/// The variables that name the environment, in the order they are read.
pub const VARIABLES: [&str; 1] = ["APP_ENV"];

/// The environment, taken from `APP_ENV`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Environment {
    /// Local development; the default for a debug build.
    Development,
    /// Automated tests.
    Test,
    /// A real deployment; the default for a release build.
    Production,
    /// Any other named environment. Treated as production for defaults.
    Other(String),
}

impl Environment {
    /// Parse a name. Accepts the short forms `dev`, `prod`. A blank name is
    /// the same as no name: see [`Environment::resolve`].
    #[must_use]
    pub fn parse(name: &str) -> Self {
        Self::resolve(Some(name), cfg!(debug_assertions))
    }

    /// The environment for `name`, as a pure function of its arguments.
    /// `debug` says whether this is a debug build. With no name, or a blank
    /// one, a debug build is development and any other build is production.
    ///
    /// # Examples
    ///
    /// ```
    /// use axa_environment::Environment;
    ///
    /// assert_eq!(Environment::resolve(None, true), Environment::Development);
    /// assert_eq!(Environment::resolve(None, false), Environment::Production);
    /// assert_eq!(Environment::resolve(Some("test"), false), Environment::Test);
    /// ```
    #[must_use]
    pub fn resolve(name: Option<&str>, debug: bool) -> Self {
        let name = name.unwrap_or("").trim().to_ascii_lowercase();
        match (name.as_str(), debug) {
            ("development" | "dev", _) | ("", true) => Self::Development,
            ("test", _) => Self::Test,
            ("production" | "prod", _) | ("", false) => Self::Production,
            (other, _) => Self::Other(other.to_string()),
        }
    }

    /// The name set in the process environment, read as
    /// [`Environment::name_from`] reads it. A name that is not UTF-8 is read with
    /// `U+FFFD` in place of what cannot be, so it is an unknown name, which is
    /// production-like, and not an unset one.
    #[must_use]
    pub fn name() -> Option<String> {
        Self::name_from(|variable| std::env::var_os(variable).map(|name| as_text(&name)))
    }

    /// The first non-blank name among [`VARIABLES`], read through `lookup`.
    ///
    /// # Examples
    ///
    /// ```
    /// use axa_environment::Environment;
    ///
    /// let name = Environment::name_from(|variable| {
    ///     (variable == "APP_ENV").then(|| "staging".to_string())
    /// });
    /// assert_eq!(name.as_deref(), Some("staging"));
    /// ```
    #[must_use]
    pub fn name_from(lookup: impl Fn(&str) -> Option<String>) -> Option<String> {
        VARIABLES
            .iter()
            .find_map(|variable| lookup(variable).filter(|name| !name.trim().is_empty()))
    }

    /// Read the environment from `APP_ENV`.
    #[must_use]
    pub fn from_env() -> Self {
        Self::resolve(Self::name().as_deref(), cfg!(debug_assertions))
    }

    /// True for anything that is not development or test, so an unknown
    /// name gets the stricter behaviour.
    #[must_use]
    pub fn is_production_like(&self) -> bool {
        !matches!(self, Self::Development | Self::Test)
    }

    /// Whether a command that destroys data, such as `db down`, `db reset`, or
    /// `db truncate`, may run: only in development or test, and only when
    /// `confirmed` is `"true"`, so that running one takes a choice as well as a
    /// typed command.
    ///
    /// `axa::cli::parse` applies this before a service runs anything. Call it
    /// yourself for a destructive path that does not come through there.
    #[must_use]
    pub fn may_destroy_data(&self, confirmed: Option<&str>) -> bool {
        !self.is_production_like() && confirmed == Some("true")
    }
}

impl fmt::Display for Environment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Development => "development",
            Self::Test => "test",
            Self::Production => "production",
            Self::Other(name) => name,
        })
    }
}

fn as_text(value: &std::ffi::OsStr) -> String {
    value.to_string_lossy().into_owned()
}

/// Why reading a secret from `NAME` or `NAME_FILE` failed.
///
/// The error names only the variable and never quotes a value or path, which may hold
/// the secret itself when set under the wrong name.
#[derive(Debug)]
pub enum SecretError {
    /// Both `NAME` and `NAME_FILE` were set to non-blank values.
    BothSet {
        /// The direct environment variable name.
        var: String,
        /// The file-path environment variable name (`{var}_FILE`).
        file_var: String,
    },
    /// The file named by `NAME_FILE` could not be read.
    Unreadable {
        /// The file-path environment variable name (`{var}_FILE`).
        file_var: String,
        /// The underlying I/O error.
        source: std::io::Error,
    },
    /// Either `NAME` or `NAME_FILE` was set in the process environment to non-UTF-8 bytes.
    NotUtf8 {
        /// The variable holding non-UTF-8 bytes.
        var: String,
    },
}

impl fmt::Display for SecretError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BothSet { var, file_var } => {
                write!(f, "{var} and {file_var} are both set: set one")
            }
            Self::Unreadable { file_var, source } => {
                write!(f, "the file {file_var} names cannot be read: {source}")
            }
            Self::NotUtf8 { var } => write!(f, "{var} is not valid UTF-8"),
        }
    }
}

impl std::error::Error for SecretError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Unreadable { source, .. } => Some(source),
            Self::BothSet { .. } | Self::NotUtf8 { .. } => None,
        }
    }
}

/// Read `name`, or the file `{name}_FILE` names, through `lookup`.
///
/// Blank values count as unset. A single trailing `\r\n` or `\n` is dropped from the
/// file's contents, and a file containing only whitespace counts as unset.
///
/// # Errors
///
/// [`SecretError::BothSet`] when both variables hold non-blank values, or
/// [`SecretError::Unreadable`] when the file cannot be read.
pub fn secret_from_lookup(
    name: &str,
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<Option<String>, SecretError> {
    let file_name = format!("{name}_FILE");
    let direct = lookup(name).filter(|value| !value.trim().is_empty());
    let file = lookup(&file_name).filter(|value| !value.trim().is_empty());
    match (direct, file) {
        (Some(_), Some(_)) => Err(SecretError::BothSet {
            var: name.to_string(),
            file_var: file_name,
        }),
        (Some(value), None) => Ok(Some(value)),
        (None, Some(path)) => match std::fs::read_to_string(path.trim()) {
            Ok(text) => {
                let text = text.strip_suffix('\n').unwrap_or(&text);
                let text = text.strip_suffix('\r').unwrap_or(text);
                Ok((!text.trim().is_empty()).then(|| text.to_string()))
            }
            Err(source) => Err(SecretError::Unreadable {
                file_var: file_name,
                source,
            }),
        },
        (None, None) => Ok(None),
    }
}

/// Read `name`, or the file `{name}_FILE` names, from the process environment, with the
/// same rules as [`secret_from_lookup`]. A non-UTF-8 value fails closed as
/// [`SecretError::NotUtf8`] rather than reading as unset.
///
/// # Errors
///
/// [`SecretError::NotUtf8`], [`SecretError::BothSet`], or [`SecretError::Unreadable`].
pub fn secret_from_env(name: &str) -> Result<Option<String>, SecretError> {
    let file_name = format!("{name}_FILE");
    let read_os = |var: &str| -> Result<Option<String>, SecretError> {
        match std::env::var_os(var) {
            None => Ok(None),
            Some(raw) => raw
                .into_string()
                .map(Some)
                .map_err(|_| SecretError::NotUtf8 {
                    var: var.to_string(),
                }),
        }
    };
    let direct = read_os(name)?;
    let file = read_os(&file_name)?;
    secret_from_lookup(name, |var| {
        if var == name {
            direct.clone()
        } else {
            file.clone()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_name_that_is_not_utf8_is_unknown_and_not_unset() {
        use std::os::unix::ffi::OsStringExt as _;
        let name = as_text(&std::ffi::OsString::from_vec(b"stag\xffng".to_vec()));
        assert_eq!(name, "stag\u{fffd}ng");
        // A debug build with no name would be development.
        let environment = Environment::resolve(Some(&name), true);
        assert!(environment.is_production_like(), "{environment:?}");
    }

    fn lookup(pairs: &[(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        let pairs = pairs.to_vec();
        move |variable| {
            pairs
                .iter()
                .find(|(name, _)| *name == variable)
                .map(|(_, value)| (*value).to_string())
        }
    }

    #[test]
    fn parses_names_and_short_forms() {
        assert_eq!(Environment::parse("prod"), Environment::Production);
        assert_eq!(Environment::parse("DEV"), Environment::Development);
        assert_eq!(Environment::parse("test"), Environment::Test);
    }

    #[test]
    fn names_round_trip() {
        for name in ["development", "test", "production", "staging"] {
            assert_eq!(Environment::parse(name).to_string(), name);
        }
    }

    #[test]
    fn unknown_environment_is_production_like() {
        assert!(Environment::parse("staging").is_production_like());
        assert!(!Environment::Test.is_production_like());
    }

    #[test]
    fn only_app_env_names_the_environment() {
        let set = lookup(&[("APP_ENV", "production"), ("RUST_ENV", "development")]);
        assert_eq!(Environment::name_from(set).as_deref(), Some("production"));
        let other = lookup(&[("RUST_ENV", "test")]);
        assert_eq!(Environment::name_from(other), None);
        assert_eq!(Environment::name_from(lookup(&[])), None);
    }

    #[test]
    fn a_blank_name_counts_as_unset() {
        assert_eq!(Environment::name_from(lookup(&[("APP_ENV", "  ")])), None);
        assert_eq!(Environment::name_from(lookup(&[("APP_ENV", "")])), None);
    }

    #[test]
    fn a_debug_build_with_no_name_is_development() {
        assert_eq!(Environment::resolve(None, true), Environment::Development);
        assert_eq!(
            Environment::resolve(Some("  "), true),
            Environment::Development
        );
    }

    #[test]
    fn a_release_build_with_no_name_is_production() {
        assert_eq!(Environment::resolve(None, false), Environment::Production);
        assert_eq!(
            Environment::resolve(Some("  "), false),
            Environment::Production
        );
        assert!(Environment::resolve(None, false).is_production_like());
    }

    #[test]
    fn a_name_means_the_same_in_every_build() {
        for debug in [true, false] {
            assert_eq!(
                Environment::resolve(Some("dev"), debug),
                Environment::Development
            );
            assert_eq!(Environment::resolve(Some("test"), debug), Environment::Test);
            assert_eq!(
                Environment::resolve(Some("staging"), debug),
                Environment::Other("staging".to_string())
            );
        }
    }

    #[test]
    fn this_crate_has_no_dependencies() {
        let manifest = include_str!("../Cargo.toml");
        assert!(!manifest.contains("dependencies]"), "{manifest}");
    }

    #[test]
    fn data_is_destroyed_only_in_development_or_test_and_only_when_confirmed() {
        for environment in [Environment::Development, Environment::Test] {
            assert!(environment.may_destroy_data(Some("true")));
            assert!(!environment.may_destroy_data(None));
            assert!(!environment.may_destroy_data(Some("yes")));
        }
        for environment in [
            Environment::Production,
            Environment::Other("staging".to_string()),
            Environment::Other("Test ".to_string()),
        ] {
            assert!(!environment.may_destroy_data(Some("true")));
        }
    }

    /// CI runs this in a release build as well, where it is the one test that proves
    /// the build is read: a release binary given no name is production.
    #[test]
    fn with_no_name_this_build_decides() {
        let expected = if cfg!(debug_assertions) {
            Environment::Development
        } else {
            Environment::Production
        };
        assert_eq!(Environment::parse(""), expected);
        assert_eq!(Environment::parse("  "), expected);
        assert_eq!(Environment::resolve(None, cfg!(debug_assertions)), expected);
    }

    #[test]
    fn parsing_a_blank_name_follows_the_build() {
        assert_eq!(
            Environment::parse(" "),
            Environment::resolve(None, cfg!(debug_assertions))
        );
    }

    /// This test, run again in a process of its own with `APP_ENV` as given, as nothing
    /// may change the variables of a process with other threads.
    #[test]
    fn the_environment_is_read_from_the_process() {
        const EXPECTED: &str = "AXA_ENVIRONMENT_TEST_EXPECTS";
        const UNSET: &str = "(unset)";
        if let Ok(expected) = std::env::var(EXPECTED) {
            let expected = (expected != UNSET).then_some(expected);
            assert_eq!(Environment::name(), expected);
            assert_eq!(
                Environment::from_env(),
                Environment::resolve(expected.as_deref(), cfg!(debug_assertions))
            );
            return;
        }
        for name in [Some("production"), Some("staging"), Some("test"), None] {
            let mut child = std::process::Command::new(std::env::current_exe().expect("a path"));
            child
                .args(["--exact", "tests::the_environment_is_read_from_the_process"])
                .env(EXPECTED, name.unwrap_or(UNSET))
                .env_remove("APP_ENV");
            if let Some(name) = name {
                child.env("APP_ENV", name);
            }
            let output = child.output().expect("the test binary starts again");
            let said = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && said.contains("1 passed"),
                "{name:?}: {said}"
            );
        }
    }

    #[test]
    fn secret_from_lookup_reads_direct_or_file_and_never_quotes_values() {
        let dir = std::env::temp_dir().join(format!("axa-env-secret-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let lf = dir.join("secret_lf");
        let crlf = dir.join("secret_crlf");
        let blank = dir.join("secret_blank");
        std::fs::write(&lf, "s3cr3t\n").expect("write lf");
        std::fs::write(&crlf, "line1\nline2\r\n").expect("write crlf");
        std::fs::write(&blank, "   \n").expect("write blank");
        let lf_path = lf.to_str().expect("utf8").to_string();
        let crlf_path = crlf.to_str().expect("utf8").to_string();
        let blank_path = blank.to_str().expect("utf8").to_string();

        assert_eq!(secret_from_lookup("KEY", lookup(&[])).expect("unset"), None);
        assert_eq!(
            secret_from_lookup("KEY", lookup(&[("KEY", "  ")])).expect("blank"),
            None
        );
        assert_eq!(
            secret_from_lookup("KEY", lookup(&[("KEY", "direct")])).expect("direct"),
            Some("direct".to_string())
        );
        assert_eq!(
            secret_from_lookup("KEY", |var| (var == "KEY_FILE").then(|| lf_path.clone()))
                .expect("lf"),
            Some("s3cr3t".to_string())
        );
        assert_eq!(
            secret_from_lookup("KEY", |var| (var == "KEY_FILE").then(|| crlf_path.clone()))
                .expect("crlf"),
            Some("line1\nline2".to_string())
        );
        assert_eq!(
            secret_from_lookup("KEY", |var| (var == "KEY_FILE").then(|| blank_path.clone()))
                .expect("blank file"),
            None
        );

        let both = secret_from_lookup("KEY", |var| match var {
            "KEY" => Some("super-secret-value".to_string()),
            "KEY_FILE" => Some(lf_path.clone()),
            _ => None,
        })
        .expect_err("both set");
        assert!(matches!(both, SecretError::BothSet { .. }));
        assert_eq!(both.to_string(), "KEY and KEY_FILE are both set: set one");
        assert!(!both.to_string().contains("super-secret-value"));
        assert!(std::error::Error::source(&both).is_none());

        let missing = secret_from_lookup("KEY", |var| {
            (var == "KEY_FILE").then(|| "/nonexistent/super-secret-put-here".to_string())
        })
        .expect_err("missing");
        assert!(matches!(missing, SecretError::Unreadable { .. }));
        assert!(missing.to_string().contains("KEY_FILE"));
        assert!(!missing.to_string().contains("super-secret-put-here"));
        assert!(std::error::Error::source(&missing).is_some());

        let not_utf8 = SecretError::NotUtf8 {
            var: "KEY".to_string(),
        };
        assert_eq!(not_utf8.to_string(), "KEY is not valid UTF-8");
        assert!(std::error::Error::source(&not_utf8).is_none());

        assert_eq!(
            secret_from_env("AXA_UNSET_SECRET_FROM_ENV_TEST").expect("unset"),
            None
        );
        // PATH is always set in the host environment and PATH_FILE is not.
        assert!(
            secret_from_env("PATH")
                .expect("PATH")
                .is_some_and(|v| !v.is_empty())
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn secret_from_env_reads_direct_file_and_refuses_non_utf8_in_child_process() {
        const MODE: &str = "AXA_SECRET_ENV_CHILD_MODE";
        const VAR: &str = "AXA_SECRET_ENV_CHILD_KEY";
        if let Ok(mode) = std::env::var(MODE) {
            match mode.as_str() {
                "direct" => {
                    assert_eq!(
                        secret_from_env(VAR).expect("direct"),
                        Some("from-direct".to_string())
                    );
                }
                "file" => {
                    assert_eq!(
                        secret_from_env(VAR).expect("file"),
                        Some("from-file".to_string())
                    );
                }
                "non_utf8" => {
                    let err = secret_from_env(VAR).expect_err("non-utf8 must fail closed");
                    assert!(matches!(err, SecretError::NotUtf8 { ref var } if var == VAR));
                }
                other => panic!("unexpected mode: {other}"),
            }
            return;
        }

        let dir = std::env::temp_dir().join(format!("axa-env-child-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let secret_file = dir.join("secret");
        std::fs::write(&secret_file, "from-file\n").expect("write secret file");

        let exe = std::env::current_exe().expect("current exe");
        for (mode, set_direct, set_file) in [
            ("direct", Some("from-direct"), None),
            ("file", None, Some(secret_file.as_os_str())),
        ] {
            let mut cmd = std::process::Command::new(&exe);
            cmd.args([
                "--exact",
                "tests::secret_from_env_reads_direct_file_and_refuses_non_utf8_in_child_process",
            ])
            .env(MODE, mode)
            .env_remove(VAR)
            .env_remove(format!("{VAR}_FILE"));
            if let Some(val) = set_direct {
                cmd.env(VAR, val);
            }
            if let Some(path) = set_file {
                cmd.env(format!("{VAR}_FILE"), path);
            }
            let out = cmd.output().expect("spawn child");
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success() && stdout.contains("1 passed"),
                "{mode}: {stdout}"
            );
        }

        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt as _;
            let bad = std::ffi::OsString::from_vec(vec![0xff, 0xfe]);
            let out = std::process::Command::new(&exe)
                .args([
                    "--exact",
                    "tests::secret_from_env_reads_direct_file_and_refuses_non_utf8_in_child_process",
                ])
                .env(MODE, "non_utf8")
                .env(VAR, bad)
                .env_remove(format!("{VAR}_FILE"))
                .output()
                .expect("spawn non-utf8 child");
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success() && stdout.contains("1 passed"),
                "non_utf8: {stdout}"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
