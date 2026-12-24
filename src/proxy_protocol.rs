//! The PROXY protocol, versions 1 and 2, which a layer-4 load balancer sends at the start
//! of each connection to say whom the connection is from.
//!
//! [`crate::server`] reads it only from the ranges in `PROXY_PROTOCOL_FROM`, since anyone
//! else could write one. A connection from those ranges must start with a header, and one
//! that does not is closed. A connection from anywhere else is served as it is.

use std::{io, net::SocketAddr};

use ppp::{v1, v2};
use tokio::io::{AsyncRead, AsyncReadExt};

/// The longest version 1 header, as the protocol sets it.
const V1_MAX: usize = 107;

/// The fixed part of a version 2 header: the prefix, version and command, family, and
/// length.
const V2_FIXED: usize = 16;

/// The four bytes after the 12-byte v2 prefix: version/command, family/protocol, and
/// big-endian length.
const V2_TAIL: usize = 4;

/// The most bytes of addresses and extensions read after a version 2 header's fixed part.
/// Load balancers send a few dozen, so a longer one is refused rather than read.
pub(crate) const V2_MAX_REST: usize = 4096;

/// Read a PROXY header from the start of `stream`, and answer the client's address. A
/// header that names no client, as for a load balancer's own health check, answers
/// `peer`, the address that connected.
///
/// It reads exactly the header, so the bytes after it are left for HTTP.
///
/// # Errors
///
/// The connection ended, or did not start with a header this can read.
pub(crate) async fn read_header<S: AsyncRead + Unpin>(
    stream: &mut S,
    peer: SocketAddr,
) -> io::Result<SocketAddr> {
    // Both versions' headers are at least this long, and it is all of version 2's prefix.
    let mut start = [0_u8; 12];
    stream.read_exact(&mut start).await?;
    if start == v2::PROTOCOL_PREFIX {
        let mut tail = [0_u8; V2_TAIL];
        stream.read_exact(&mut tail).await?;
        let [_, _, high, low] = tail;
        let rest = usize::from(u16::from_be_bytes([high, low]));
        if rest > V2_MAX_REST {
            return Err(invalid(format!(
                "a PROXY v2 header of more than {V2_MAX_REST} bytes"
            )));
        }
        let mut rest_bytes = vec![0_u8; rest];
        stream.read_exact(&mut rest_bytes).await?;
        let mut header = Vec::with_capacity(V2_FIXED.checked_add(rest).unwrap_or(0)); // ARI-9
        header.extend_from_slice(&start);
        header.extend_from_slice(&tail);
        header.extend_from_slice(&rest_bytes);
        let header = v2::Header::try_from(header.as_slice())
            .map_err(|error| invalid(format!("a bad PROXY v2 header: {error}")))?;
        return Ok(match (header.command, header.addresses) {
            (v2::Command::Proxy, v2::Addresses::IPv4(addresses)) => {
                SocketAddr::from((addresses.source_address, addresses.source_port))
            }
            (v2::Command::Proxy, v2::Addresses::IPv6(addresses)) => {
                SocketAddr::from((addresses.source_address, addresses.source_port))
            }
            // `LOCAL` is the balancer speaking for itself, and an unspecified or Unix
            // address names no client.
            _ => peer,
        });
    }
    if !start.starts_with(b"PROXY ") {
        return Err(invalid("no PROXY header".to_string()));
    }
    // A byte at a time, so as not to read past the line into the request.
    let mut header = Vec::from(start);
    while !header.ends_with(b"\r\n") {
        if header.len() >= V1_MAX {
            return Err(invalid(format!(
                "a PROXY v1 header of more than {V1_MAX} bytes"
            )));
        }
        header.push(stream.read_u8().await?);
    }
    let header = v1::Header::try_from(header.as_slice())
        .map_err(|error| invalid(format!("a bad PROXY v1 header: {error}")))?;
    Ok(match header.addresses {
        v1::Addresses::Tcp4(addresses) => {
            SocketAddr::from((addresses.source_address, addresses.source_port))
        }
        v1::Addresses::Tcp6(addresses) => {
            SocketAddr::from((addresses.source_address, addresses.source_port))
        }
        v1::Addresses::Unknown => peer,
    })
}

fn invalid(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PEER: &str = "10.0.0.9:40000";

    async fn read(bytes: &[u8]) -> (io::Result<SocketAddr>, Vec<u8>) {
        let mut stream = bytes;
        let read = read_header(&mut stream, PEER.parse().unwrap()).await;
        (read, stream.to_vec())
    }

    fn v2(command: u8, family: u8, rest: &[u8]) -> Vec<u8> {
        let mut header = Vec::from(v2::PROTOCOL_PREFIX);
        header.push(0x20 | command);
        header.push(family);
        header.extend(u16::try_from(rest.len()).unwrap().to_be_bytes());
        header.extend(rest);
        header
    }

    #[tokio::test]
    async fn a_v1_header_names_the_client_and_leaves_the_request() {
        let (client, left) =
            read(b"PROXY TCP4 192.0.2.7 10.0.0.1 51000 1241\r\nGET / HTTP/1.1\r\n").await;
        assert_eq!(client.unwrap(), "192.0.2.7:51000".parse().unwrap());
        assert_eq!(left, b"GET / HTTP/1.1\r\n");
        let (client, _) = read(b"PROXY TCP6 2001:db8::7 2001:db8::1 51000 1241\r\n").await;
        assert_eq!(client.unwrap(), "[2001:db8::7]:51000".parse().unwrap());
    }

    #[tokio::test]
    async fn a_v2_header_names_the_client_and_leaves_the_request() {
        let mut bytes = v2(
            1,
            0x11,
            &[
                192, 0, 2, 7, 10, 0, 0, 1, 0xc7, 0x38, 0x04, 0xd9, 0x04, 0, 1, 42,
            ],
        );
        bytes.extend(b"GET / HTTP/1.1\r\n");
        let (client, left) = read(&bytes).await;
        assert_eq!(client.unwrap(), "192.0.2.7:51000".parse().unwrap());
        assert_eq!(left, b"GET / HTTP/1.1\r\n");
    }

    #[tokio::test]
    async fn a_v2_header_names_an_ipv6_client_too() {
        let source: std::net::Ipv6Addr = "2001:db8::7".parse().unwrap();
        let destination: std::net::Ipv6Addr = "2001:db8::1".parse().unwrap();
        let mut rest = Vec::new();
        rest.extend(source.octets());
        rest.extend(destination.octets());
        rest.extend(51000_u16.to_be_bytes());
        rest.extend(1241_u16.to_be_bytes());
        let mut bytes = v2(1, 0x21, &rest);
        bytes.extend(b"GET / HTTP/1.1\r\n");
        let (client, left) = read(&bytes).await;
        assert_eq!(client.unwrap(), "[2001:db8::7]:51000".parse().unwrap());
        assert_eq!(left, b"GET / HTTP/1.1\r\n");
    }

    #[tokio::test]
    async fn a_v2_header_of_exactly_the_limit_is_read() {
        // An IPv4 client, then a NOOP TLV (type 0x04) that pads the rest to the limit.
        let mut rest = vec![192, 0, 2, 7, 10, 0, 0, 1];
        rest.extend(51000_u16.to_be_bytes());
        rest.extend(443_u16.to_be_bytes());
        let pad = V2_MAX_REST - rest.len() - 3;
        rest.push(0x04);
        rest.extend(u16::try_from(pad).unwrap().to_be_bytes());
        rest.extend(vec![0; pad]);
        assert_eq!(rest.len(), V2_MAX_REST);
        let (client, _) = read(&v2(1, 0x11, &rest)).await;
        assert_eq!(client.unwrap(), "192.0.2.7:51000".parse().unwrap());
    }

    #[tokio::test]
    async fn a_header_that_names_no_client_keeps_the_peer() {
        let peer: SocketAddr = PEER.parse().unwrap();
        assert_eq!(read(b"PROXY UNKNOWN\r\n").await.0.unwrap(), peer);
        // The balancer's own health check.
        assert_eq!(read(&v2(0, 0, &[])).await.0.unwrap(), peer);
    }

    #[tokio::test]
    async fn a_missing_long_or_bad_header_is_refused() {
        assert!(read(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").await.0.is_err());
        assert!(read(b"PROXY TCP4 192.0.2.7").await.0.is_err());
        let long = format!("PROXY UNKNOWN {}\r\n", "x".repeat(V1_MAX));
        assert!(read(long.as_bytes()).await.0.is_err());
        assert!(
            read(b"PROXY TCP4 not-an-address 10.0.0.1 1 2\r\n")
                .await
                .0
                .is_err()
        );
        let mut long = Vec::from(v2::PROTOCOL_PREFIX);
        long.extend([0x21, 0x11]);
        long.extend(u16::try_from(V2_MAX_REST + 1).unwrap().to_be_bytes());
        long.extend(vec![0; V2_MAX_REST + 1]);
        assert!(read(&long).await.0.is_err());
        // An IPv4 header with too few bytes for its two addresses and ports.
        let short = read(&v2(1, 0x11, &[192, 0, 2, 7])).await.0.unwrap_err();
        assert_eq!(short.kind(), io::ErrorKind::InvalidData);
        assert!(
            short.to_string().starts_with("a bad PROXY v2 header"),
            "{short}"
        );
    }
}

#[cfg(test)]
mod properties {
    use std::net::{IpAddr, SocketAddr};

    use proptest::prelude::*;

    use super::{V1_MAX, V2_FIXED, V2_MAX_REST, read_header, v2};

    fn peer() -> SocketAddr {
        "10.0.0.9:40000".parse().unwrap()
    }

    /// What reading `bytes` answers, and how many bytes it left. Bytes in memory are
    /// always ready, so one poll is enough.
    fn read(bytes: &[u8]) -> (Option<SocketAddr>, usize) {
        let mut stream = bytes;
        let answer = {
            let mut reading = std::pin::pin!(read_header(&mut stream, peer()));
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            match reading.as_mut().poll(&mut cx) {
                std::task::Poll::Ready(answer) => answer.ok(),
                std::task::Poll::Pending => panic!("bytes in memory are ready"),
            }
        };
        (answer, stream.len())
    }

    proptest! {
        #[test]
        fn no_bytes_make_it_panic_or_read_past_its_limit(
            start in prop_oneof![
                Just(Vec::new()),
                Just(b"PROXY ".to_vec()),
                Just(b"PROXY TCP4 ".to_vec()),
                Just(b"PROXY TCP6 ".to_vec()),
                Just(v2::PROTOCOL_PREFIX.to_vec()),
                Just([v2::PROTOCOL_PREFIX, b"\x21\x11"].concat()),
                Just([v2::PROTOCOL_PREFIX, b"\x21\x21"].concat()),
            ],
            rest in proptest::collection::vec(any::<u8>(), 0..300),
        ) {
            let bytes = [start, rest].concat();
            let (_, left) = read(&bytes);
            let taken = bytes.len().checked_sub(left);
            prop_assert!(taken.is_some_and(|taken| taken <= V1_MAX.max(V2_FIXED + V2_MAX_REST)));
        }

        #[test]
        fn a_header_either_version_writes_names_its_client_and_no_more_is_read(
            source: IpAddr,
            port: u16,
            request in proptest::collection::vec(any::<u8>(), 0..40),
        ) {
            let client = SocketAddr::new(source, port);
            let (kind, family, here, mut addresses) = match source {
                IpAddr::V4(ip) => ("TCP4", 0x11, "10.0.0.1", [ip.octets(), [10, 0, 0, 1]].concat()),
                IpAddr::V6(ip) => ("TCP6", 0x21, "::1", [ip.octets(), [1; 16]].concat()),
            };
            addresses.extend(port.to_be_bytes());
            addresses.extend(443_u16.to_be_bytes());
            let first = format!("PROXY {kind} {source} {here} {port} 443\r\n").into_bytes();
            let mut second = v2::PROTOCOL_PREFIX.to_vec();
            second.extend([0x21, family]);
            second.extend(u16::try_from(addresses.len()).unwrap().to_be_bytes());
            second.extend(addresses);
            for header in [first, second] {
                let (named, left) = read(&[header.as_slice(), &request].concat());
                prop_assert_eq!(named, Some(client));
                prop_assert_eq!(left, request.len());
            }
        }
    }
}
