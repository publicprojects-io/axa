#![allow(clippy::unwrap_used, reason = "RCA-SCOPE-4: tests may unwrap")]
//! Each transport, sending a real message. The SMTP test talks to a small server on a
//! local port, in the clear, as development allows.

use axa_mail::{Mailer, Message};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

fn message(subject: &str) -> Message {
    Message::builder()
        .from("Accounts <accounts@example.com>".parse().unwrap())
        .to("someone@example.org".parse().unwrap())
        .subject(subject)
        .body(String::from("Follow the link to sign in."))
        .unwrap()
}

#[tokio::test]
async fn the_memory_transport_keeps_each_message_for_a_test() {
    let (mailer, outbox) = Mailer::memory();
    mailer.send(&message("First")).await.unwrap();
    mailer.clone().send(&message("Second")).await.unwrap();
    let sent = outbox.sent();
    assert_eq!(sent.len(), 2, "clones share the outbox");
    assert_eq!(sent[0].subject.as_deref(), Some("First"));
    assert_eq!(sent[0].from.as_deref(), Some("accounts@example.com"));
    assert_eq!(sent[0].to, vec!["someone@example.org".to_string()]);
    assert!(sent[1].text().contains("Follow the link to sign in."));
    assert_eq!(outbox.take().len(), 2);
    assert!(outbox.sent().is_empty(), "take leaves it empty");
    mailer.ping().await.unwrap();
}

#[tokio::test]
async fn a_memory_mailer_from_a_url_hands_its_outbox_to_a_test() {
    let mailer = Mailer::from_url("memory:", false).unwrap();
    let outbox = mailer.outbox().expect("a memory mailer has an outbox");
    mailer.send(&message("From the service")).await.unwrap();
    assert_eq!(
        outbox.sent()[0].subject.as_deref(),
        Some("From the service")
    );
    let dir = tempfile::tempdir().unwrap();
    assert!(Mailer::file(dir.path()).outbox().is_none());
}

#[tokio::test]
async fn the_file_transport_writes_one_file_per_message() {
    let dir = tempfile::tempdir().unwrap();
    let url = format!("file://{}", dir.path().display());
    let mailer = Mailer::from_url(&url, false).unwrap();
    mailer.send(&message("Kept on disk")).await.unwrap();
    let files: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].extension().unwrap(), "eml");
    let text = std::fs::read_to_string(&files[0]).unwrap();
    assert!(text.contains("Subject: Kept on disk"), "{text}");
}

/// A server that takes one message, and hands back what it was sent.
async fn smtp_server() -> (u16, tokio::task::JoinHandle<String>) {
    smtp_with_noop(b"250 ok\r\n").await
}

async fn smtp_with_noop(noop: &'static [u8]) -> (u16, tokio::task::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut lines = BufReader::new(read).lines();
        write.write_all(b"220 test ESMTP\r\n").await.unwrap();
        let mut data = String::new();
        let mut in_data = false;
        while let Some(line) = lines.next_line().await.unwrap() {
            if in_data {
                if line == "." {
                    in_data = false;
                    write.write_all(b"250 queued\r\n").await.unwrap();
                } else {
                    data.push_str(&line);
                    data.push('\n');
                }
                continue;
            }
            let verb = line.get(..4).unwrap_or("").to_ascii_uppercase();
            let reply: &[u8] = match verb.as_str() {
                "EHLO" => b"250-test\r\n250 8BITMIME\r\n",
                "NOOP" => noop,
                "DATA" => {
                    in_data = true;
                    b"354 go on\r\n"
                }
                "QUIT" => {
                    write.write_all(b"221 bye\r\n").await.unwrap();
                    break;
                }
                _ => b"250 ok\r\n",
            };
            write.write_all(reply).await.unwrap();
            data.push_str(&line);
            data.push('\n');
        }
        data
    });
    (port, server)
}

#[tokio::test]
async fn the_smtp_transport_sends_to_the_server() {
    let (port, server) = smtp_server().await;
    let mailer = Mailer::from_url(&format!("smtp://127.0.0.1:{port}"), false).unwrap();
    mailer.send(&message("Over SMTP")).await.unwrap();
    drop(mailer);
    let seen = tokio::time::timeout(std::time::Duration::from_secs(5), server)
        .await
        .expect("the server finished")
        .unwrap();
    assert!(seen.contains("MAIL FROM:<accounts@example.com>"), "{seen}");
    assert!(seen.contains("RCPT TO:<someone@example.org>"), "{seen}");
    assert!(seen.contains("Subject: Over SMTP"), "{seen}");
}

#[tokio::test]
async fn a_421_on_noop_is_retryable() {
    let (port, server) = smtp_with_noop(b"421 private diagnostic\r\n").await;
    let mailer = Mailer::from_url(&format!("smtp://127.0.0.1:{port}"), false).unwrap();
    let error = mailer.ping().await.unwrap_err();
    assert!(matches!(error, axa_mail::Error::Noop), "{error:?}");
    assert!(error.is_transient());
    assert!(!format!("{error} {error:?}").contains("private"));
    assert!(std::error::Error::source(&error).is_none());
    drop(mailer);
    let seen = tokio::time::timeout(std::time::Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
    assert!(seen.contains("NOOP"), "{seen}");
}

#[tokio::test]
async fn ping_says_whether_the_transport_can_be_reached() {
    use std::error::Error as _;
    let (port, server) = smtp_server().await;
    let mailer = Mailer::from_url(&format!("smtp://127.0.0.1:{port}"), false).unwrap();
    mailer.ping().await.unwrap();
    drop(mailer);
    let seen = tokio::time::timeout(std::time::Duration::from_secs(5), server)
        .await
        .expect("the server finished")
        .unwrap();
    assert!(seen.to_ascii_uppercase().contains("NOOP"), "{seen}");

    // Nothing listens on the discard port.
    let down = Mailer::from_url("smtp://127.0.0.1:9", false).unwrap();
    let error = down.ping().await.unwrap_err();
    assert!(
        error.to_string().starts_with("the mail server: "),
        "{error}"
    );
    assert!(error.source().is_some());

    let (memory, _) = Mailer::memory();
    memory.ping().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    Mailer::from_url(&format!("file://{}", dir.path().display()), false)
        .unwrap()
        .ping()
        .await
        .unwrap();
}

#[tokio::test]
async fn a_file_that_cannot_be_written_says_so_and_keeps_its_cause() {
    use std::error::Error as _;
    let mailer = Mailer::file("/axa-no-such-folder/mail");
    assert_eq!(format!("{mailer:?}"), "Mailer { transport: \"file\", .. }");
    let error = mailer.send(&message("Lost")).await.unwrap_err();
    assert!(matches!(error, axa_mail::Error::File(_)), "{error:?}");
    let cause = error.source().expect("the file error").to_string();
    assert_eq!(error.to_string(), format!("the mail file: {cause}"));
}

#[test]
fn an_address_or_message_that_cannot_be_built_is_a_message_error_with_no_source() {
    use std::error::Error as _;
    let address = "not an address"
        .parse::<axa_mail::lettre::Address>()
        .unwrap_err();
    let error = axa_mail::Error::from(address);
    assert!(
        error
            .to_string()
            .starts_with("the message could not be built: "),
        "{error}"
    );
    assert!(error.source().is_none());
    // A message with no recipient cannot be built.
    let built = Message::builder()
        .from("accounts@example.com".parse().unwrap())
        .body(String::new())
        .unwrap_err();
    assert!(matches!(
        axa_mail::Error::from(built),
        axa_mail::Error::Message(_)
    ));
    let url = Mailer::from_url("http://example.com", false).unwrap_err();
    assert_eq!(
        url.to_string(),
        "the mail URL must be smtp://, smtps://, file://, or memory:, and parse"
    );
    assert!(url.source().is_none());
    let (memory, _) = Mailer::memory();
    assert_eq!(
        format!("{memory:?}"),
        "Mailer { transport: \"memory\", .. }"
    );
}

/// A server that answers `RCPT` with `refusal`, and everything before it with `250`.
async fn refusing_server(refusal: &'static str) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut lines = BufReader::new(read).lines();
        write.write_all(b"220 test ESMTP\r\n").await.unwrap();
        while let Ok(Some(line)) = lines.next_line().await {
            let verb = line.get(..4).unwrap_or("").to_ascii_uppercase();
            let reply = match verb.as_str() {
                "EHLO" => "250-test\r\n250 8BITMIME\r\n",
                "RCPT" => refusal,
                "QUIT" => "221 bye\r\n",
                _ => "250 ok\r\n",
            };
            if write.write_all(reply.as_bytes()).await.is_err() || verb == "QUIT" {
                break;
            }
        }
    });
    port
}

#[tokio::test]
async fn a_refusal_shows_its_code_and_never_the_servers_words() {
    use std::error::Error as _;
    for (answer, code) in [
        ("550 5.1.1 <someone@example.org>: no such user\r\n", "550"),
        ("451 4.7.1 someone@example.org greylisted\r\n", "451"),
    ] {
        let port = refusing_server(answer).await;
        let error = Mailer::from_url(&format!("smtp://127.0.0.1:{port}"), false)
            .unwrap()
            .send(&message("Refused"))
            .await
            .unwrap_err();
        for text in [error.to_string(), format!("{error:?}")] {
            assert!(text.contains(code), "{text}");
            assert!(!text.contains("example.org"), "{text}");
        }
        assert!(error.source().is_none());
        // Matching the error still gives the server's words.
        let axa_mail::Error::Smtp(smtp) = error else {
            panic!("{error:?}");
        };
        assert!(smtp.to_string().contains("someone@example.org"), "{smtp}");
    }
}

// MAIL-10 for a server that answers the refused recipient with words that are not SMTP.
#[tokio::test]
async fn an_answer_that_is_not_smtp_is_said_to_be_so_and_not_quoted() {
    use std::error::Error as _;
    let port = refusing_server("someone@example.org is unknown here\r\n").await;
    let send = async |port: u16| {
        Mailer::from_url(&format!("smtp://127.0.0.1:{port}"), false)
            .unwrap()
            .send(&message("Garbled"))
            .await
            .unwrap_err()
    };
    let garbled = send(port).await;
    assert_eq!(
        garbled.to_string(),
        "the mail server: its answer was not SMTP"
    );
    assert!(
        !format!("{garbled:?}").contains("example.org"),
        "{garbled:?}"
    );
    assert!(garbled.source().is_none());

    // One that never answered is not said to have answered badly.
    let free = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    let unreachable = send(port).await;
    assert!(
        !unreachable.to_string().contains("not SMTP"),
        "{unreachable}"
    );
    assert!(unreachable.source().is_some());
}

#[tokio::test]
async fn a_failure_says_whether_sending_again_later_may_work() {
    let send = async |url: String| {
        Mailer::from_url(&url, false)
            .unwrap()
            .send(&message("Retry?"))
            .await
            .unwrap_err()
    };
    let later = send(format!(
        "smtp://127.0.0.1:{}",
        refusing_server("451 4.3.0 busy\r\n").await
    ))
    .await;
    assert!(later.is_transient(), "a 4xx: {later}");
    let never = send(format!(
        "smtp://127.0.0.1:{}",
        refusing_server("550 5.1.1 no such user\r\n").await
    ))
    .await;
    assert!(!never.is_transient(), "a 5xx: {never}");
    // A server that does not speak SMTP fails the same way next time.
    let garbled = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = garbled.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut stream, _) = garbled.accept().await.unwrap();
        stream.write_all(b"this is not smtp\r\n").await.unwrap();
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    });
    let nonsense = send(format!("smtp://127.0.0.1:{port}")).await;
    assert!(
        !nonsense.is_transient(),
        "a reply that is not SMTP: {nonsense}"
    );
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let down = send(format!("smtp://127.0.0.1:{port}")).await;
    assert!(down.is_transient(), "a relay that is down: {down}");
    let file = Mailer::file("/axa-no-such-folder/mail")
        .send(&message("Lost"))
        .await
        .unwrap_err();
    assert!(!file.is_transient(), "{file}");
    assert!(
        !Mailer::from_url("http://example.com", false)
            .unwrap_err()
            .is_transient()
    );
}

#[test]
fn only_one_plain_address_is_safe() {
    for safe in [
        "someone@example.org",
        "a.b+tag@sub.example.org",
        "üser@example.org",
    ] {
        assert!(axa_mail::address_is_safe(safe), "{safe}");
    }
    let long = format!("{}@example.org", "a".repeat(250));
    for unsafe_ in [
        "",
        "someone",
        "@example.org",
        "someone@",
        "a@b@example.org",
        "someone@example.org\r\nBcc: x@evil.example",
        "a@example.org, b@example.org",
        "a@example.org;b@example.org",
        "Name <a@example.org>",
        "a b@example.org",
        "\"a\"@example.org",
        "a@example.org\0",
        long.as_str(),
    ] {
        assert!(!axa_mail::address_is_safe(unsafe_), "{unsafe_:?}");
    }
}

/// A relay that speaks cleartext even after the client starts TLS.
async fn invalid_tls_server(starttls: bool) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut read = BufReader::new(read);
        if starttls {
            let mut command = String::new();
            write.write_all(b"220 test ESMTP\r\n").await.unwrap();
            read.read_line(&mut command).await.unwrap();
            assert!(command.starts_with("EHLO"));
            write
                .write_all(b"250-test\r\n250 STARTTLS\r\n")
                .await
                .unwrap();
            command.clear();
            read.read_line(&mut command).await.unwrap();
            assert_eq!(command, "STARTTLS\r\n");
            write.write_all(b"220 ready\r\n").await.unwrap();
        }
        // Wait for the client hello so the SMTP reader cannot buffer the reply.
        read.read_u8().await.unwrap();
        write.write_all(b"500 expected SMTP\r\n").await.unwrap();
        let _ = tokio::io::copy(&mut read, &mut tokio::io::sink()).await;
    });
    port
}

#[tokio::test]
async fn invalid_tls_is_not_a_temporary_connection_failure() {
    for url in [
        format!("smtps://127.0.0.1:{}", invalid_tls_server(false).await),
        format!(
            "smtp://127.0.0.1:{}?tls=required",
            invalid_tls_server(true).await
        ),
    ] {
        let mailer = Mailer::from_url(&url, true).unwrap();
        let error = mailer.ping().await.unwrap_err();
        assert!(!error.is_transient(), "{url} {error:?}");
    }
}

/// A server that answers each command as `answer` says, and hangs up at `None`.
async fn scripted_server(answer: fn(&str) -> Option<&'static str>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut lines = BufReader::new(read).lines();
        write.write_all(b"220 test ESMTP\r\n").await.unwrap();
        while let Ok(Some(line)) = lines.next_line().await {
            let verb = line.get(..4).unwrap_or("").to_ascii_uppercase();
            let Some(reply) = answer(&verb) else { return };
            if write.write_all(reply.as_bytes()).await.is_err() {
                return;
            }
        }
    });
    port
}

/// A server slow to answer `MAIL`, on which the first send is given up part way. The next
/// message must not be handed the rest of that conversation.
#[tokio::test]
async fn a_send_no_one_waits_for_does_not_spoil_the_next() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (asked, mut heard) = tokio::sync::mpsc::unbounded_channel();
    let (took, mut taken) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let (asked, took) = (asked.clone(), took.clone());
            tokio::spawn(async move {
                let (read, mut write) = stream.into_split();
                let mut lines = BufReader::new(read).lines();
                write.write_all(b"220 test ESMTP\r\n").await.unwrap();
                let mut in_data = false;
                while let Ok(Some(line)) = lines.next_line().await {
                    let reply = if in_data {
                        if let Some(subject) = line.strip_prefix("Subject: ") {
                            took.send(subject.to_string()).unwrap();
                        }
                        if line != "." {
                            continue;
                        }
                        in_data = false;
                        "250 kept\r\n"
                    } else {
                        match line.get(..4).unwrap_or("") {
                            "EHLO" => "250-test\r\n250 8BITMIME\r\n",
                            "MAIL" => {
                                let _ = asked.send(());
                                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                                "250 ok\r\n"
                            }
                            "DATA" => {
                                in_data = true;
                                "354 go ahead\r\n"
                            }
                            _ => "250 ok\r\n",
                        }
                    };
                    if write.write_all(reply.as_bytes()).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    let mailer = Mailer::from_url(&format!("smtp://127.0.0.1:{port}"), false).unwrap();
    let given_up = message("Given up");
    tokio::select! {
        sent = mailer.send(&given_up) => panic!("not given up: {sent:?}"),
        _ = heard.recv() => {}
    }
    let wait = std::time::Duration::from_secs(10);
    let next = tokio::time::timeout(wait, mailer.send(&message("Next"))).await;
    next.expect("the next message is answered").unwrap();
    let mut subjects = Vec::new();
    for _ in 0_i32..2_i32 {
        let subject = tokio::time::timeout(wait, taken.recv()).await;
        subjects.push(subject.expect("both messages arrive").unwrap());
    }
    subjects.sort();
    assert_eq!(subjects, ["Given up", "Next"], "each goes once, whole");
}

#[tokio::test]
async fn a_conversation_that_breaks_off_may_be_tried_again() {
    let hangs_up = |verb: &str| match verb {
        "EHLO" => Some("250-test\r\n250 8BITMIME\r\n"),
        "DATA" => None,
        _ => Some("250 ok\r\n"),
    };
    // What a connection answers when the send before on it was cancelled at `DATA`.
    let out_of_step = |verb: &str| match verb {
        "EHLO" => Some("250-test\r\n250 8BITMIME\r\n"),
        "MAIL" => Some("354 go ahead\r\n"),
        _ => Some("250 ok\r\n"),
    };
    for (what, port) in [
        ("a server that hangs up", scripted_server(hangs_up).await),
        ("a reply out of step", scripted_server(out_of_step).await),
    ] {
        let error = Mailer::from_url(&format!("smtp://127.0.0.1:{port}"), false)
            .unwrap()
            .send(&message("Broken off"))
            .await
            .unwrap_err();
        assert!(error.is_transient(), "{what}: {error:?}");
    }
}
