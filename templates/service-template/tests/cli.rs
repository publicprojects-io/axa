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
