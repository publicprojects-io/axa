//! Exercise the actual service command line.

const BINARY: &str = env!(concat!("CARGO_BIN_EXE_", env!("CARGO_PKG_NAME")));

#[test]
fn worker_modes_are_refused_before_binding() {
    // An occupied port makes a regression fail promptly with a bind error.
    let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = socket.local_addr().unwrap().port().to_string();
    for mode in ["--worker", "--all", "--server-and-worker"] {
        let output = std::process::Command::new(BINARY)
            .env_clear()
            .args(["start", mode, "--binding", "127.0.0.1", "--port", &port])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{mode}");
        assert_eq!(
            String::from_utf8_lossy(&output.stderr).trim(),
            "error: this service has no job worker configured",
            "{mode}"
        );
    }
}

#[test]
fn check_and_start_validate_service_secrets() {
    let path = std::env::temp_dir().join(format!("service-check-{}", std::process::id()));
    for command in ["check", "start"] {
        let mut process = std::process::Command::new(BINARY);
        process
            .env_clear()
            .arg(command)
            .env("APP_ENV", "production")
            .env("SERVICE_API_KEY_FILE", &path);
        let missing = process.output().unwrap();
        assert_eq!(missing.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&missing.stderr).contains("SERVICE_API_KEY_FILE"));
        std::fs::write(&path, "secret-value").unwrap();
        if command == "check" {
            let valid = process.output().unwrap();
            assert!(valid.status.success());
            assert!(!String::from_utf8_lossy(&valid.stdout).contains("secret-value"));
            assert!(!String::from_utf8_lossy(&valid.stderr).contains("secret-value"));
        }
        let conflict = process
            .env("SERVICE_API_KEY", "second-value")
            .output()
            .unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(conflict.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&conflict.stderr).contains("SERVICE_API_KEY"));
    }
}
