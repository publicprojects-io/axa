//! Logs captured for one test, so it can check what a request wrote, and that it
//! wrote no secret.
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() {
//! let logs = axa_test::logs::capture();
//! tracing::warn!(user = "ada", "sign-in refused");
//! assert!(logs.contains("sign-in refused"));
//! assert_eq!(logs.lines()[0]["fields"]["user"], "ada");
//! logs.assert_absent("hunter2");
//! # }
//! ```
//!
//! Capture holds on the thread that called [`capture`], until the [`Logs`] is dropped,
//! and covers `DEBUG` and above. A `#[tokio::test]` runs on one thread unless told
//! otherwise, so a request sent through [`crate::TestServer`] is captured. A task a
//! multi-threaded runtime moves to another thread is not.

use std::{
    io::Write,
    sync::{Arc, Mutex, PoisonError},
};

use tracing::subscriber::DefaultGuard;
use tracing_subscriber::fmt::MakeWriter;

/// What has been logged since [`capture`], one JSON object per line.
pub struct Logs {
    buffer: Arc<Mutex<Vec<u8>>>,
    _guard: DefaultGuard,
}

impl std::fmt::Debug for Logs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Logs")
            .field("lines", &self.lines().len())
            .finish()
    }
}

#[derive(Clone)]
struct Buffer(Arc<Mutex<Vec<u8>>>);

impl Write for Buffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Buffer {
    type Writer = Self;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// Start capturing this thread's logs, as JSON, until the answer is dropped.
#[must_use]
pub fn capture() -> Logs {
    let buffer = Arc::new(Mutex::new(Vec::new()));
    let subscriber = tracing_subscriber::fmt()
        .json()
        .with_max_level(tracing::Level::DEBUG)
        .with_current_span(true)
        .with_span_list(true)
        .with_writer(Buffer(buffer.clone()))
        .finish();
    Logs {
        buffer,
        _guard: tracing::subscriber::set_default(subscriber),
    }
}

impl Logs {
    /// Everything logged so far, as written.
    #[must_use]
    pub fn text(&self) -> String {
        let buffer = self.buffer.lock().unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&buffer).into_owned()
    }

    /// Each line logged so far, parsed: `level`, `fields` with `message`, `target`,
    /// and, in a span, `span` with the innermost and `spans` with them all, outermost first.
    ///
    /// # Panics
    ///
    /// If a line is not JSON, which the capture never writes.
    #[must_use]
    pub fn lines(&self) -> Vec<serde_json::Value> {
        self.text()
            .lines()
            .map(|line| serde_json::from_str(line).expect("each captured line is JSON"))
            .collect()
    }

    /// Whether any line holds `text`, in the message, a field, or a span around it, and
    /// whether it was logged with `%` or `?`.
    #[must_use]
    pub fn contains(&self, text: &str) -> bool {
        self.text().lines().any(|line| holds(line, text))
    }

    /// Fail the test if any line holds `secret`, naming the line but not repeating
    /// the secret.
    ///
    /// # Panics
    ///
    /// If a line holds it.
    pub fn assert_absent(&self, secret: &str) {
        let text = self.text();
        if let Some(line) = text.lines().position(|line| holds(line, secret)) {
            panic!(
                "captured log line {} holds what must not be logged",
                line + 1
            );
        }
    }

    /// Forget what has been logged so far.
    pub fn clear(&self) {
        self.buffer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }
}

/// Whether `line`, one JSON object, holds `text`: as written, in a string once its JSON
/// escapes are undone, or there as `Debug` writes it, which escapes quotes, backslashes,
/// and control characters itself.
fn holds(line: &str, text: &str) -> bool {
    fn any_string(value: &serde_json::Value, found: &impl Fn(&str) -> bool) -> bool {
        match value {
            serde_json::Value::String(string) => found(string),
            serde_json::Value::Array(items) => items.iter().any(|item| any_string(item, found)),
            serde_json::Value::Object(fields) => fields
                .iter()
                .any(|(name, item)| found(name) || any_string(item, found)),
            _ => false,
        }
    }
    let quoted = format!("{text:?}");
    let debugged = quoted
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(text);
    line.contains(text)
        || serde_json::from_str(line).is_ok_and(|line| {
            any_string(&line, &|string| {
                string.contains(text) || string.contains(debugged)
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_is_found_however_it_was_logged() {
        let secret = "pa\"ss\\wo\nrd";
        let logged: [fn(&str); 5] = [
            |secret| tracing::info!(value = secret, "plain"),
            |secret| tracing::info!(value = %secret, "display"),
            |secret| tracing::info!(value = ?secret, "debug"),
            |secret| tracing::info!("said {secret}"),
            |secret| {
                let outer = tracing::info_span!("outer", value = secret);
                let _outer = outer.enter();
                let inner = tracing::info_span!("inner");
                let _inner = inner.enter();
                tracing::info!("in two spans");
            },
        ];
        for (place, log) in logged.iter().enumerate() {
            let logs = capture();
            log(secret);
            assert!(logs.contains(secret), "{place}");
            let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                logs.assert_absent(secret);
            }));
            assert!(caught.is_err(), "{place}");
            logs.assert_absent("another");
        }
    }

    #[test]
    fn captured_logs_count_in_their_debug_and_flush_as_a_no_op() {
        let logs = capture();
        tracing::info!("one");
        assert_eq!(format!("{logs:?}"), "Logs { lines: 1 }");
        let mut buffer = Buffer(Arc::new(Mutex::new(Vec::new())));
        buffer.flush().unwrap();
    }
}
