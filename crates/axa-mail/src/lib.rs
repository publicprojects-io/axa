//! Mail for Axum services, over [`lettre`]: an SMTP, file, or memory transport chosen by
//! a URL, with production refusing SMTP that does not use TLS.
//!
//! ```no_run
//! use axa_mail::{Mailer, Message};
//!
//! # async fn example(url: &str) -> Result<(), axa_mail::Error> {
//! let mailer = Mailer::from_url(url, true)?;
//! let message = Message::builder()
//!     .from("Accounts <accounts@example.com>".parse()?)
//!     .to("someone@example.org".parse()?)
//!     .subject("Your sign-in link")
//!     .body(String::from("Follow the link to sign in."))?;
//! mailer.send(&message).await?;
//! # Ok(())
//! # }
//! ```
//!
//! # Transports
//!
//! | URL | Transport |
//! |---|---|
//! | `smtps://user:password@smtp.example.com:465` | SMTP over TLS from the start |
//! | `smtp://user:password@smtp.example.com:587?tls=required` | SMTP that must upgrade with `STARTTLS` |
//! | `smtp://localhost:1025` | SMTP in the clear, for a local catcher such as Mailpit |
//! | `file:///var/tmp/mail` | One `.eml` file per message, in that directory |
//! | `memory:` | Kept in memory, for tests: see [`Mailer::memory`] |
//!
//! In production, [`Mailer::from_url`] refuses SMTP in the clear, `tls=opportunistic`,
//! which sends in the clear when the server offers no `STARTTLS`, and the file and
//! memory transports, from which mail would reach no one. TLS uses rustls, with the
//! web's root certificates.
//!
//! # What it does not do
//!
//! It does not queue mail. [`Mailer::send`] talks to the server while it is awaited,
//! so a request handler that sends mail waits for it, and a failure is the caller's to
//! retry. Send from a job, queued in the transaction that made the reason to send, so
//! that mail goes out once the record is there and is retried with the job.
//!
//! # Personal data
//!
//! A message holds addresses and text about a person. Nothing here logs a message or
//! an address. An [`Error`] says what failed and never quotes the message, nor what the
//! server answered, which often holds the recipient's address, only its code. The
//! `Debug` text of a [`Mailer`] leaves out the URL, which may hold a password.

use std::{
    fmt,
    path::Path,
    sync::{Arc, Mutex, PoisonError},
};

pub use lettre;
use lettre::{
    AsyncFileTransport, AsyncSmtpTransport, AsyncTransport, Tokio1Executor, message::header,
};
pub use lettre::{
    Message,
    message::{Mailbox, header::ContentType},
};

/// Why mail could not be set up or sent.
///
/// Neither its message nor its `Debug` text holds what a mail server said, which often
/// quotes the recipient's address: a refusal shows its code. To read the server's words,
/// match [`Error::Smtp`], and keep them out of the log.
#[non_exhaustive]
pub enum Error {
    /// The URL names no transport this crate has, or does not parse.
    Url,
    /// Production refuses this transport: SMTP without TLS, or the file or memory
    /// transport.
    Refused(&'static str),
    /// An address or a message could not be built.
    Message(String),
    /// The server refused the message, or could not be reached.
    Smtp(lettre::transport::smtp::Error),
    /// SMTP readiness failed at NOOP. The transport did not supply a reply code.
    Noop,
    /// The file transport could not write the message.
    File(lettre::transport::file::Error),
    /// The runtime shut down before the server answered, so the message may have gone.
    Stopped,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Url => f.write_str(
                "the mail URL must be smtp://, smtps://, file://, or memory:, and parse",
            ),
            Self::Refused(why) => write!(f, "production refuses this mail transport: {why}"),
            Self::Message(text) => write!(f, "the message could not be built: {text}"),
            Self::Smtp(error) => write!(f, "the mail server: {}", smtp_text(error)),
            Self::Noop => f.write_str("the mail server failed the NOOP check"),
            Self::File(error) => write!(f, "the mail file: {error}"),
            Self::Stopped => f.write_str("the service stopped before the mail server answered"),
        }
    }
}

/// Whether `error` holds text a mail server sent.
fn quotes_the_server(error: &lettre::transport::smtp::Error) -> bool {
    error.status().is_some() || error.is_response()
}

/// Rustls reports an invalid certificate or handshake as invalid data.
/// Lettre can wrap that I/O error in more than one connection error,
/// without setting its TLS error kind.
fn invalid_data(error: &lettre::transport::smtp::Error) -> bool {
    use std::error::Error as _;
    source_has_invalid_data(error.source())
}

fn source_has_invalid_data(mut source: Option<&(dyn std::error::Error + 'static)>) -> bool {
    while let Some(cause) = source {
        if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            if io.kind() == std::io::ErrorKind::InvalidData {
                return true;
            }
            if let Some(inner) = io.get_ref() {
                source = Some(inner);
                continue;
            }
        }
        source = cause.source();
    }
    false
}

/// Whether the conversation broke off or lost its place, which says nothing about the
/// message: the server hung up before its reply was whole, or sent one that belongs to
/// another command. `lettre` has no kind for either, so its own fixed words are matched.
fn broke_off(error: &lettre::transport::smtp::Error) -> bool {
    use std::error::Error as _;
    error.is_response()
        && error.source().is_some_and(|words| {
            let words = words.to_string();
            words == "incomplete response" || words.starts_with("unexpected reply code")
        })
}

/// What went wrong, in no words of the server's.
fn smtp_text(error: &lettre::transport::smtp::Error) -> String {
    match error.status() {
        Some(code) => format!("it refused with {code}"),
        None if error.is_response() => "its answer was not SMTP".to_string(),
        None => error.to_string(),
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Url => f.write_str("Url"),
            Self::Refused(why) => f.debug_tuple("Refused").field(why).finish(),
            Self::Message(text) => f.debug_tuple("Message").field(text).finish(),
            Self::Smtp(error) => f.debug_tuple("Smtp").field(&smtp_text(error)).finish(),
            Self::Noop => f.write_str("Noop"),
            Self::File(error) => f.debug_tuple("File").field(error).finish(),
            Self::Stopped => f.write_str("Stopped"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            // What logs an error often logs its source too.
            Self::Smtp(error) if quotes_the_server(error) => None,
            Self::Smtp(error) => Some(error),
            Self::File(error) => Some(error),
            Self::Url | Self::Refused(_) | Self::Message(_) | Self::Noop | Self::Stopped => None,
        }
    }
}

impl Error {
    /// Whether the same message may go if sent again later, as a job retries it: the
    /// server answered "try later" (a `4xx`), timed out, could not be reached, hung up
    /// in the middle, or sent a reply that belongs to another step, or the service stopped
    /// before it answered. A refusal for good (a `5xx`), an invalid TLS handshake or certificate,
    /// a message that cannot be built and the file transport's failures are permanent.
    /// A failed readiness probe with no NOOP code is retryable.
    #[must_use]
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Smtp(error) => {
                error.is_transient()
                    || error.is_timeout()
                    || broke_off(error)
                    || !(error.is_permanent()
                        || error.is_client()
                        || error.is_response()
                        || error.is_tls()
                        || invalid_data(error)
                        || error.is_transport_shutdown())
            }
            Self::Stopped | Self::Noop => true,
            Self::Url | Self::Refused(_) | Self::Message(_) | Self::File(_) => false,
        }
    }
}

/// Whether `address` is one plain address, safe to hand on as a recipient or sender:
/// a local part and a domain around one `@`, at most 254 bytes, with no space, control
/// character, or `,` `;` `<` `>` `"` `(` `)`. So text that would add a header or a second
/// recipient, as a name a person typed can, is refused before any message is built.
#[must_use]
pub fn address_is_safe(address: &str) -> bool {
    let Some((local, domain)) = address.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && local.len() <= 64
        && !domain.is_empty()
        && !domain.contains('@')
        && address.len() <= 254
        && !address.chars().any(|c| {
            c.is_whitespace()
                || c.is_control()
                || matches!(
                    c,
                    ',' | ';'
                        | '<'
                        | '>'
                        | '"'
                        | '\\'
                        | '('
                        | ')'
                        | '\u{061C}'
                        | '\u{200E}'
                        | '\u{200F}'
                        | '\u{202A}'..='\u{202E}'
                        | '\u{2066}'..='\u{2069}'
                )
        })
        && address.parse::<lettre::Address>().is_ok()
}

impl From<lettre::address::AddressError> for Error {
    fn from(error: lettre::address::AddressError) -> Self {
        Self::Message(error.to_string())
    }
}

impl From<lettre::error::Error> for Error {
    fn from(error: lettre::error::Error) -> Self {
        Self::Message(error.to_string())
    }
}

/// One message the memory transport kept.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Sent {
    /// The envelope's sender, if it had one.
    pub from: Option<String>,
    /// The envelope's recipients.
    pub to: Vec<String>,
    /// The `Subject` header, as given.
    pub subject: Option<String>,
    /// The whole message, as it would go on the wire.
    pub formatted: Vec<u8>,
}

impl Sent {
    /// The whole message as text, for a test to look in.
    #[must_use]
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.formatted).into_owned()
    }
}

/// What the memory transport has kept, shared with the [`Mailer`] that sends to it.
#[derive(Debug, Clone, Default)]
pub struct Outbox {
    sent: Arc<Mutex<Vec<Sent>>>,
}

impl Outbox {
    /// Every message sent so far, oldest first.
    #[must_use]
    pub fn sent(&self) -> Vec<Sent> {
        self.sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Every message sent so far, oldest first, leaving the outbox empty.
    #[must_use]
    pub fn take(&self) -> Vec<Sent> {
        std::mem::take(&mut *self.sent.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn keep(&self, message: &Message) {
        let envelope = message.envelope();
        let sent = Sent {
            from: envelope.from().map(ToString::to_string),
            to: envelope.to().iter().map(ToString::to_string).collect(),
            subject: message
                .headers()
                .get::<header::Subject>()
                .map(|subject| subject.as_ref().to_string()),
            formatted: message.formatted(),
        };
        self.sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(sent);
    }
}

/// Run `talk`, a conversation with the mail server, to its end, whoever stops waiting. One
/// dropped part way would go back to the pool, and the next message on that connection
/// would read its answers.
async fn to_the_end<T: Send + 'static>(
    talk: impl Future<Output = Result<T, lettre::transport::smtp::Error>> + Send + 'static,
) -> Result<T, Error> {
    match tokio::spawn(talk).await {
        Ok(done) => done.map_err(Error::Smtp),
        Err(stopped) => match stopped.try_into_panic() {
            Ok(panic) => std::panic::resume_unwind(panic),
            Err(_) => Err(Error::Stopped),
        },
    }
}

#[derive(Clone)]
enum Transport {
    Smtp(AsyncSmtpTransport<Tokio1Executor>),
    File(AsyncFileTransport<Tokio1Executor>),
    Memory(Outbox),
}

/// Sends mail through one transport. Cheap to clone: an SMTP mailer keeps a pool of
/// connections, which its clones share.
#[derive(Clone)]
pub struct Mailer {
    transport: Transport,
}

impl fmt::Debug for Mailer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Mailer")
            .field("transport", &self.transport_kind())
            .finish_non_exhaustive()
    }
}

impl Mailer {
    /// Transport kind (`"smtp"`, `"file"`, or `"memory"`), with no URL or credentials.
    #[must_use]
    pub fn transport_kind(&self) -> &'static str {
        match self.transport {
            Transport::Smtp(_) => "smtp",
            Transport::File(_) => "file",
            Transport::Memory(_) => "memory",
        }
    }

    /// Safe-to-print `(KEY, VALUE)` summary of this mailer for `service check`.
    ///
    /// Reports only the transport kind and never reveals the SMTP URL or credentials.
    #[must_use]
    pub fn redacted_settings(&self, prefix: &str) -> Vec<(String, String)> {
        vec![(
            format!("{prefix}_MAIL_TRANSPORT"),
            self.transport_kind().to_string(),
        )]
    }
}

/// What a mail URL asks for, before anything is built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// `smtps://`, or `smtp://` with `tls=required`.
    SmtpTls,
    /// `smtp://` in the clear, or with `tls=opportunistic`.
    SmtpClear,
    File,
    Memory,
}

/// Decode one `application/x-www-form-urlencoded` query component, matching WHATWG
/// `url::Url::query_pairs` so `%74ls` is read as `tls` just as `lettre` reads it.
fn decode_query_part(part: &str) -> Result<String, Error> {
    let bytes = part.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0_usize;
    while let Some(&byte) = bytes.get(i) {
        if byte == b'+' {
            out.push(b' ');
            i = i.checked_add(1).ok_or(Error::Url)?;
        } else if byte == b'%' {
            let Some(hi) = bytes.get(i.checked_add(1).ok_or(Error::Url)?).copied() else {
                return Err(Error::Url);
            };
            let Some(lo) = bytes.get(i.checked_add(2).ok_or(Error::Url)?).copied() else {
                return Err(Error::Url);
            };
            let hex = |b: u8| -> Option<u8> {
                match b {
                    b'0'..=b'9' => b.checked_sub(b'0'),
                    b'a'..=b'f' => b.checked_sub(b'a').and_then(|v| v.checked_add(10)),
                    b'A'..=b'F' => b.checked_sub(b'A').and_then(|v| v.checked_add(10)),
                    _ => None,
                }
            };
            let (Some(hi), Some(lo)) = (hex(hi), hex(lo)) else {
                return Err(Error::Url);
            };
            let decoded = hi
                .checked_mul(16)
                .and_then(|high| high.checked_add(lo))
                .ok_or(Error::Url)?;
            out.push(decoded);
            i = i.checked_add(3).ok_or(Error::Url)?;
        } else {
            out.push(byte);
            i = i.checked_add(1).ok_or(Error::Url)?;
        }
    }
    String::from_utf8(out).map_err(|_| Error::Url)
}

/// Read the kind of transport a URL names. The SMTP forms are left to `lettre` to
/// parse in full.
fn kind(url: &str) -> Result<Kind, Error> {
    if url.bytes().any(|b| b <= 0x20 || b >= 0x7f) {
        return Err(Error::Url);
    }
    // Strip any `#fragment` first so `#?tls=required` cannot smuggle a TLS mode past
    // this check while `lettre` treats it as a fragment and connects in the clear.
    let before_fragment = url.split_once('#').map_or(url, |(head, _)| head);
    let (scheme, rest) = before_fragment.split_once(':').ok_or(Error::Url)?;
    let query = rest.split_once('?').map_or("", |(_, query)| query);
    let mut tls: Option<String> = None;
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (raw_key, raw_value) = pair.split_once('=').unwrap_or((pair, ""));
        let key = decode_query_part(raw_key)?;
        if key == "tls" {
            // Refuse duplicate `tls` parameters so nothing can disagree with `lettre` on
            // which one wins.
            if tls.is_some() {
                return Err(Error::Url);
            }
            tls = Some(decode_query_part(raw_value)?);
        }
    }
    let tls = tls.as_deref().unwrap_or("");
    match (scheme.to_ascii_lowercase().as_str(), tls) {
        ("smtps", "") | ("smtp", "required") => Ok(Kind::SmtpTls),
        ("smtp", "" | "opportunistic") => Ok(Kind::SmtpClear),
        ("file", "") if rest.starts_with("//") && !rest.contains('?') => Ok(Kind::File),
        ("memory", "") if rest.is_empty() && !url.contains('#') => Ok(Kind::Memory),
        _ => Err(Error::Url),
    }
}

impl Mailer {
    /// The mailer a URL names: see [Transports](crate#transports). With
    /// `production` set, SMTP without TLS and the file and memory transports are
    /// refused. A mailer from `memory:` keeps its mail where no test can read it: use
    /// [`Mailer::memory`] in a test. An SMTP mailer keeps a pool of connections, which
    /// needs a Tokio runtime, so make and drop it inside one.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Url`] for a URL this crate cannot read, with
    /// [`Error::Refused`] for a transport production refuses, and with
    /// [`Error::Smtp`] for an SMTP URL `lettre` cannot read. None quotes the URL.
    pub fn from_url(url: &str, production: bool) -> Result<Self, Error> {
        let kind = kind(url)?;
        if production {
            match kind {
                Kind::SmtpTls => {}
                Kind::SmtpClear => {
                    return Err(Error::Refused(
                        "SMTP must use TLS: smtps://, or smtp:// with tls=required",
                    ));
                }
                Kind::File => return Err(Error::Refused("the file transport reaches no one")),
                Kind::Memory => {
                    return Err(Error::Refused("the memory transport reaches no one"));
                }
            }
        }
        match kind {
            Kind::SmtpTls | Kind::SmtpClear => Ok(Self {
                transport: Transport::Smtp(
                    AsyncSmtpTransport::<Tokio1Executor>::from_url(url)
                        .map_err(Error::Smtp)?
                        .build(),
                ),
            }),
            Kind::File => {
                let path = url.get("file://".len()..).ok_or(Error::Url)?;
                Ok(Self::file(path))
            }
            Kind::Memory => Ok(Self::memory().0),
        }
    }

    /// A mailer that writes each message to `dir`, one `.eml` file each, named by a
    /// random id. The directory must exist.
    pub fn file(dir: impl AsRef<Path>) -> Self {
        Self {
            transport: Transport::File(AsyncFileTransport::new(dir)),
        }
    }

    /// A mailer that keeps each message in memory, and the [`Outbox`] to read them
    /// from, for tests. Production refuses it from a URL.
    #[must_use]
    pub fn memory() -> (Self, Outbox) {
        let outbox = Outbox::default();
        (
            Self {
                transport: Transport::Memory(outbox.clone()),
            },
            outbox,
        )
    }

    /// The [`Outbox`] of a memory mailer, from [`Mailer::memory`] or `memory:`, so a
    /// test can read what a service sent through the mailer it built itself. `None`
    /// for any other transport.
    #[must_use]
    pub fn outbox(&self) -> Option<Outbox> {
        match &self.transport {
            Transport::Memory(outbox) => Some(outbox.clone()),
            _ => None,
        }
    }

    /// Whether the transport can be reached: for SMTP, a connection and `NOOP`. The
    /// file and memory transports always can. For a readiness check.
    ///
    /// # Errors
    ///
    /// Fails when the SMTP server cannot be reached or the NOOP check fails.
    pub async fn ping(&self) -> Result<(), Error> {
        match &self.transport {
            Transport::Smtp(smtp) => {
                let smtp = smtp.clone();
                if to_the_end(async move { smtp.test_connection().await }).await? {
                    Ok(())
                } else {
                    Err(Error::Noop)
                }
            }
            Transport::File(_) | Transport::Memory(_) => Ok(()),
        }
    }

    /// Send `message`, waiting for the server to take it.
    ///
    /// Over SMTP, a send once started runs to its end in a task of its own, even if the
    /// caller stops waiting, as at a request's timeout. So the message may still go, and
    /// the connection is not left part way for the next message to fail on.
    ///
    /// # Errors
    ///
    /// Fails when the server refuses the message or cannot be reached, or the file
    /// cannot be written. Nothing retries: send from a job to have it retried.
    pub async fn send(&self, message: &Message) -> Result<(), Error> {
        match &self.transport {
            Transport::Smtp(smtp) => {
                let smtp = smtp.clone();
                let (envelope, text) = (message.envelope().clone(), message.formatted());
                to_the_end(async move { smtp.send_raw(&envelope, &text).await }).await?;
            }
            Transport::File(file) => {
                file.send_raw(message.envelope(), &message.formatted())
                    .await
                    .map_err(Error::File)?;
            }
            Transport::Memory(outbox) => outbox.keep(message),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_url_names_its_kind_of_transport() {
        for (url, want) in [
            ("smtps://u:p@smtp.example.com:465", Kind::SmtpTls),
            ("SMTPS://smtp.example.com", Kind::SmtpTls),
            ("smtp://smtp.example.com:587?tls=required", Kind::SmtpTls),
            ("smtp://localhost:1025", Kind::SmtpClear),
            ("smtp://smtp.example.com?tls=opportunistic", Kind::SmtpClear),
            ("file:///var/tmp/mail", Kind::File),
            ("memory:", Kind::Memory),
        ] {
            assert_eq!(kind(url).unwrap(), want, "{url}");
        }
        for url in [
            "",
            "smtp",
            "http://example.com",
            "smtps://smtp.example.com?tls=required",
            "smtp://smtp.example.com?tls=wrapper",
            "file:relative",
            "file:///tmp/mail?foo=bar",
            "memory:?tls=required",
            "memory:anything",
            "memory:#frag",
            "smtp://smtp.example.com\n",
        ] {
            assert!(matches!(kind(url), Err(Error::Url)), "{url}");
        }
    }

    #[test]
    fn error_display_debug_and_query_decoding() {
        assert!(Error::Url.to_string().contains("smtp://"));
        assert_eq!(format!("{:?}", Error::Url), "Url");
        assert!(
            format!("{:?}", Error::Refused("clear")).contains("clear"),
            "refused debug names reason"
        );
        assert!(
            format!("{:?}", Error::Message("bad".into())).contains("bad"),
            "message debug names text"
        );
        assert_eq!(format!("{:?}", Error::Noop), "Noop");
        assert!(Error::Stopped.to_string().contains("stopped"));
        assert_eq!(format!("{:?}", Error::Stopped), "Stopped");

        assert_eq!(decode_query_part("a+b").unwrap(), "a b");
        assert_eq!(decode_query_part("%41%4F").unwrap(), "AO");
        for bad in ["%", "%7", "%ZZ", "%7G", "%FF"] {
            assert!(matches!(decode_query_part(bad), Err(Error::Url)), "{bad}");
        }
    }

    #[tokio::test]
    async fn to_the_end_propagates_panics() {
        let joined = tokio::spawn(async {
            let _ = to_the_end::<()>(async { panic!("smtp task panicked") }).await;
        })
        .await;
        assert!(joined.unwrap_err().is_panic());
    }

    #[test]
    fn nested_io_errors_still_find_invalid_data() {
        let wrapped = std::io::Error::other(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "invalid peer certificate",
        ));
        assert!(source_has_invalid_data(Some(&wrapped)));

        let transient = std::io::Error::other(std::io::Error::new(
            std::io::ErrorKind::ConnectionReset,
            "connection reset",
        ));
        assert!(!source_has_invalid_data(Some(&transient)));
        assert!(!source_has_invalid_data(None));
    }

    #[test]
    fn address_safety_enforces_local_length_and_syntax() {
        assert!(address_is_safe("user@example.com"));
        assert!(!address_is_safe(&format!("{}@example.com", "a".repeat(65))));
        assert!(!address_is_safe("a\\b@example.com"));
        assert!(!address_is_safe("user\u{202E}@example.com"));
        assert!(!address_is_safe("not-valid@@example.com"));
    }

    #[tokio::test]
    async fn production_refuses_mail_without_tls_or_that_reaches_no_one() {
        for url in [
            "smtp://u:secret@smtp.example.com",
            "smtp://smtp.example.com?tls=opportunistic",
            "smtp://smtp.example.com:25#?tls=required",
            "file:///var/tmp/mail",
            "memory:",
        ] {
            let error = Mailer::from_url(url, true).unwrap_err();
            assert!(matches!(error, Error::Refused(_)), "{url}");
            assert!(
                !error.to_string().contains("secret"),
                "the URL is not quoted"
            );
        }
        // Encoded or repeated `tls` parameters cannot downgrade TLS in production.
        for url in [
            "smtp://smtp.example.com:587?%74ls=opportunistic&tls=required",
            "smtp://smtp.example.com:587?tls=opportunistic&tls=required",
            "smtps://smtp.example.com?%74ls=none",
        ] {
            assert!(Mailer::from_url(url, true).is_err(), "{url}");
        }
        for url in [
            "smtps://u:secret@smtp.example.com",
            "smtp://smtp.example.com:587?tls=required",
        ] {
            let mailer = Mailer::from_url(url, true).unwrap();
            assert!(!format!("{mailer:?}").contains("secret"), "{mailer:?}");
        }
        // Development takes every transport.
        for url in ["smtp://localhost:1025", "file:///tmp", "memory:"] {
            assert!(Mailer::from_url(url, false).is_ok(), "{url}");
        }

        // Plain whitespace (not control) and non-whitespace control chars — including
        // non-ASCII UTF-8 characters that `lettre::Address` itself accepts — are each refused.
        assert!(!address_is_safe("a b@example.com"));
        assert!(!address_is_safe("a\u{00A0}b@example.com"));
        assert!(!address_is_safe("a\x07@example.com"));
        assert!(!address_is_safe("a\u{0080}b@example.com"));
        // Lowercase hex percent escapes decode in URL query parts.
        assert_eq!(decode_query_part("%3a%2f").unwrap(), ":/");
        let smtp = Mailer::from_url("smtps://user:hunter2@smtp.example.com:465", true).unwrap();
        let summary = smtp.redacted_settings("APP");
        assert_eq!(summary, vec![("APP_MAIL_TRANSPORT".into(), "smtp".into())]);
        assert!(!summary[0].1.contains("hunter2"));
    }
}

#[cfg(test)]
mod properties {
    use proptest::prelude::*;

    use super::{Mailer, address_is_safe};

    proptest! {
        #[test]
        fn address_is_safe_enforces_structural_bounds(raw in "\\PC{0,100}") {
            if address_is_safe(&raw) {
                prop_assert_eq!(raw.bytes().filter(|&b| b == b'@').count(), 1);
                let (local, _) = raw.split_once('@').unwrap();
                prop_assert!(local.len() <= 64);
                prop_assert!(!raw.chars().any(|c| c.is_control() || c.is_whitespace() || c == '\\'));
            }
        }

        #[test]
        fn production_refuses_insecure_mail_transports(tail in "[a-zA-Z0-9/_-]{0,20}") {
            prop_assert!(Mailer::from_url("memory:", true).is_err());
            let file_url = format!("file:///tmp/{tail}");
            prop_assert!(Mailer::from_url(&file_url, true).is_err());
            let smtp_url = format!("smtp://mail.example.com:25/{tail}");
            prop_assert!(Mailer::from_url(&smtp_url, true).is_err());
        }
    }
}
