//! The TLS crypto provider every connection a service makes shares.
//!
//! rustls needs one process-wide crypto provider. A crate built with no provider of its
//! own, such as reqwest's `rustls-no-provider`, panics with "No rustls crypto provider
//! is configured" on its first connection unless one is installed. Axa installs its
//! provider before it opens a connection: in `db::connect` and
//! [`crate::AppContext::new`]. `axa-test` installs it before a test boots. A service's
//! own code that runs earlier, such as a test that builds a client without booting,
//! calls [`install_provider`] itself.
//!
//! The provider is ring, or aws-lc-rs with the `post-quantum-cryptography` feature.
//!
//! # Post-quantum key exchange
//!
//! With the feature, a TLS 1.3 connection that takes the process's provider offers the
//! hybrid group `X25519MLKEM768` first, and still accepts the classical groups, so an
//! old peer connects as before. With both ring and aws-lc-rs built, rustls picks
//! neither by itself, so call [`install_provider`] as the first line of `main`, before
//! anything else connects.
//!
//! It does **not** reach SQL Server unless the connection string says `encrypt=strict`,
//! as the driver otherwise offers TLS 1.2 alone.
//!
//! It does **not** reach connections made through sqlx, which picks ring when it is
//! built: the sqlx, SeaORM, and MySQL Toasty database features, the job queues, the
//! outbox, idempotency keys, sessions, and the Postgres rate limit stay classical.
//! Nor does it change any signature, token, or inbound TLS. See
//! `help/post-quantum-cryptography` in the repository.

/// Install Axa's rustls crypto provider for the process, ring, or aws-lc-rs with the
/// `post-quantum-cryptography` feature, unless one is already installed. Safe to call
/// any number of times, from any thread.
pub fn install_provider() {
    #[cfg(feature = "post-quantum-cryptography")]
    let provider = rustls::crypto::aws_lc_rs::default_provider();
    #[cfg(not(feature = "post-quantum-cryptography"))]
    let provider = rustls::crypto::ring::default_provider();
    // An error means another provider is installed already, which is what we want.
    let _ = provider.install_default();
}

/// Whether a rustls crypto provider is installed for the process, Axa's or another.
#[must_use]
pub fn is_installed() -> bool {
    rustls::crypto::CryptoProvider::get_default().is_some()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
    use rustls::{ClientConfig, ClientConnection, RootCertStore, ServerConfig, ServerConnection};

    use super::install_provider;

    /// Handshake in memory on the installed provider, as a client that names no
    /// provider does, and name the key exchange group the two agreed.
    fn negotiated_group() -> String {
        install_provider();
        let made =
            rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).expect("certificate");
        let mut roots = RootCertStore::empty();
        roots.add(made.cert.der().clone()).expect("root");
        let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(made.signing_key.serialize_der()));
        let server = ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![made.cert.der().clone()], key)
            .expect("server config");
        let client = ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let name = ServerName::try_from("localhost").expect("name");
        let mut client = ClientConnection::new(Arc::new(client), name).expect("client");
        let mut server = ServerConnection::new(Arc::new(server)).expect("server");
        // A handshake is a few flights; the bound keeps a broken one from spinning.
        for _ in 0..10_u8 {
            if !client.is_handshaking() && !server.is_handshaking() {
                break;
            }
            let mut wire = Vec::new();
            while client.wants_write() {
                client.write_tls(&mut wire).expect("client writes");
            }
            let mut rest = wire.as_slice();
            while !rest.is_empty() {
                server.read_tls(&mut rest).expect("server reads");
                server.process_new_packets().expect("server accepts");
            }
            let mut wire = Vec::new();
            while server.wants_write() {
                server.write_tls(&mut wire).expect("server writes");
            }
            let mut rest = wire.as_slice();
            while !rest.is_empty() {
                client.read_tls(&mut rest).expect("client reads");
                client.process_new_packets().expect("client accepts");
            }
        }
        assert!(!client.is_handshaking(), "the handshake finished");
        let group = client.negotiated_key_exchange_group().expect("a group");
        format!("{:?}", group.name())
    }

    #[cfg(not(feature = "post-quantum-cryptography"))]
    #[test]
    fn the_provider_is_ring_and_installing_it_twice_is_harmless() {
        install_provider();
        install_provider();
        assert!(super::is_installed());
        assert_eq!(negotiated_group(), "X25519");
    }

    #[cfg(feature = "post-quantum-cryptography")]
    #[test]
    fn with_post_quantum_cryptography_a_handshake_takes_the_hybrid_group() {
        install_provider();
        install_provider();
        assert!(super::is_installed());
        assert_eq!(negotiated_group(), "X25519MLKEM768");
    }
}
