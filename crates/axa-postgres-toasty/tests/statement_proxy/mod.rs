//! A loopback proxy that stands in for a connection pooler in statement mode: it clears
//! the transaction-local canary after every statement inside a transaction.

/// Read one Postgres v3 tagged message `(tag, payload)` from `stream`.
fn read_pg_message(stream: &mut std::net::TcpStream) -> std::io::Result<(u8, Vec<u8>)> {
    use std::io::Read as _;
    let mut header = [0_u8; 5];
    stream.read_exact(&mut header)?;
    let len = u32::from_be_bytes([header[1], header[2], header[3], header[4]]);
    let body_len = usize::try_from(len.saturating_sub(4)).unwrap_or(0);
    let mut payload = vec![0_u8; body_len];
    stream.read_exact(&mut payload)?;
    Ok((header[0], payload))
}

/// Write one Postgres v3 tagged message `(tag, payload)` to `stream`.
fn write_pg_message(
    stream: &mut std::net::TcpStream,
    tag: u8,
    payload: &[u8],
) -> std::io::Result<()> {
    use std::io::Write as _;
    let len = u32::try_from(payload.len().checked_add(4).unwrap()).unwrap();
    let mut header = [0_u8; 5];
    header[0] = tag;
    header[1..5].copy_from_slice(&len.to_be_bytes());
    stream.write_all(&header)?;
    stream.write_all(payload)?;
    stream.flush()
}

/// Proxy one Postgres client connection to `upstream`, clearing `axa.tx_canary` between
/// statements inside any transaction to reproduce a statement-mode connection pooler.
fn proxy_statement_mode(mut client: std::net::TcpStream, upstream: &str) -> std::io::Result<()> {
    use std::io::{Read as _, Write as _};
    let mut backend = std::net::TcpStream::connect(upstream)?;
    // Startup handshake (declining SSLRequest so plaintext frames stay inspectable).
    loop {
        let mut len_buf = [0_u8; 4];
        client.read_exact(&mut len_buf)?;
        let len = u32::from_be_bytes(len_buf);
        let body_len = usize::try_from(len.saturating_sub(4)).unwrap_or(0);
        let mut body = vec![0_u8; body_len];
        client.read_exact(&mut body)?;
        if len == 8 && body == [0x04, 0xd2, 0x16, 0x2f] {
            client.write_all(b"N")?;
            client.flush()?;
            continue;
        }
        backend.write_all(&len_buf)?;
        backend.write_all(&body)?;
        backend.flush()?;
        break;
    }
    // Authentication phase until ReadyForQuery (`Z`).
    loop {
        let (tag, payload) = read_pg_message(&mut backend)?;
        write_pg_message(&mut client, tag, &payload)?;
        if tag == b'R'
            && let Some(auth_bytes) = payload.get(..4).and_then(|s| <[u8; 4]>::try_from(s).ok())
        {
            let auth = u32::from_be_bytes(auth_bytes);
            if auth != 0 && auth != 12 {
                let (ctag, cpayload) = read_pg_message(&mut client)?;
                write_pg_message(&mut backend, ctag, &cpayload)?;
            }
        }
        if tag == b'Z' {
            break;
        }
    }
    // Query loop: after every statement inside a transaction (`Z` with `T`), clear the
    // transaction-local canary on the backend just as statement-mode pooling drops it.
    let reset_sql = b"SELECT set_config('axa.tx_canary', '', true)\0";
    while let Ok((tag, payload)) = read_pg_message(&mut client) {
        write_pg_message(&mut backend, tag, &payload)?;
        if tag == b'X' {
            break;
        }
        if tag == b'Q' || tag == b'S' {
            let tx_status = loop {
                let (btag, bpayload) = read_pg_message(&mut backend)?;
                write_pg_message(&mut client, btag, &bpayload)?;
                if btag == b'Z' {
                    break bpayload.first().copied().unwrap_or(b'I');
                }
            };
            if tx_status == b'T' {
                write_pg_message(&mut backend, b'Q', reset_sql)?;
                loop {
                    let (btag, _) = read_pg_message(&mut backend)?;
                    if btag == b'Z' {
                        break;
                    }
                }
            }
        }
    }
    Ok(())
}

/// Extract `(upstream_host_port, proxied_url)` for a Postgres connection URL.
fn rewrite_pg_host(url: &str, proxy_port: u16) -> (String, String) {
    let (scheme, rest) = url.split_once("://").expect("postgres scheme");
    let (authority, suffix) = if let Some((a, s)) = rest.split_once('/') {
        (a, format!("/{s}"))
    } else if let Some((a, s)) = rest.split_once('?') {
        (a, format!("?{s}"))
    } else {
        (rest, String::new())
    };
    let (userinfo, hostport) = authority
        .rsplit_once('@')
        .map_or(("", authority), |(u, h)| (u, h));
    let upstream = if hostport.contains(':') {
        hostport.to_string()
    } else {
        format!("{hostport}:5432")
    };
    let prefix = if userinfo.is_empty() {
        format!("{scheme}://")
    } else {
        format!("{scheme}://{userinfo}@")
    };
    let sep = if suffix.contains('?') { '&' } else { '?' };
    (
        upstream,
        format!("{prefix}127.0.0.1:{proxy_port}{suffix}{sep}sslmode=disable"),
    )
}

/// Start the proxy in front of the database at `url`, and answer the URL that reaches it.
pub(crate) fn statement_mode_url(url: &str) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy_port = listener.local_addr().unwrap().port();
    let (upstream, proxied_url) = rewrite_pg_host(url, proxy_port);
    std::thread::spawn(move || {
        while let Ok((stream, _)) = listener.accept() {
            let upstream = upstream.clone();
            std::thread::spawn(move || {
                let _ = proxy_statement_mode(stream, &upstream);
            });
        }
    });
    proxied_url
}
