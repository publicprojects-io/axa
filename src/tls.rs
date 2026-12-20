//! The TLS crypto provider every connection a service makes shares.
//!
//! The provider is aws-lc-rs. rustls needs one process-wide provider, and some
//! libraries, such as reqwest's `rustls-no-provider`, panic on their first connection
//! with none installed. Axa installs aws-lc-rs before it opens a connection: in
//! `db::connect` and [`crate::AppContext::new`]. `axa-test` installs it before a test
//! boots. A service's own code that runs earlier, such as a test that builds a client
//! without booting, calls [`install_provider`] itself.
//!
//! The `postgres-toasty` feature builds `ring` too, which its driver names. rustls
//! then picks neither by itself, so call [`install_provider`] as the first
//! line of `main`, before anything else connects. The `keycloak` and `paseto` features
//! also build `ring`, to check and make token signatures, not for TLS.
//!
//! # Post-quantum key exchange
//!
//! A TLS 1.3 connection offers the hybrid group `X25519MLKEM768` alongside the
//! classical groups, so an old peer connects as before. From `rustls` 0.23.48,
//! aws-lc-rs offers `X25519MLKEM768` first by default; the
//! `post-quantum-cryptography` feature also enables `rustls/prefer-post-quantum` so
//! builds locked to an earlier `rustls` 0.23 release prefer it too.
//!
//! It does **not** reach SQL Server unless the connection string says `encrypt=strict`,
//! as the driver otherwise offers TLS 1.2 alone. Nor does it change any signature,
//! token, or inbound TLS. See `help/post-quantum-cryptography` in the repository.

/// Install Axa's rustls crypto provider for the process, aws-lc-rs, unless one is
/// already installed. Safe to call any number of times, from any thread.
pub fn install_provider() {
    // An error means another provider is installed already, which is what we want.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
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
        let provider =
            Arc::clone(rustls::crypto::CryptoProvider::get_default().expect("provider installed"));
        let made =
            rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).expect("certificate");
        let mut roots = RootCertStore::empty();
        roots.add(made.cert.der().clone()).expect("root");
        let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(made.signing_key.serialize_der()));
        let server = ServerConfig::builder_with_provider(Arc::clone(&provider))
            .with_safe_default_protocol_versions()
            .expect("protocol versions")
            .with_no_client_auth()
            .with_single_cert(vec![made.cert.der().clone()], key)
            .expect("server config");
        let client = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("protocol versions")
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
    fn the_provider_is_aws_lc_rs_and_installing_it_twice_is_harmless() {
        install_provider();
        install_provider();
        assert!(super::is_installed());
        let installed = rustls::crypto::CryptoProvider::get_default().expect("installed");
        let ours = rustls::crypto::aws_lc_rs::default_provider();
        assert_eq!(
            format!("{:?}", installed.kx_groups),
            format!("{:?}", ours.kx_groups)
        );
        let first = ours
            .kx_groups
            .first()
            .expect("aws-lc-rs has default key-exchange groups");
        let negotiated = negotiated_group();
        assert_eq!(negotiated, format!("{:?}", first.name()));
        assert!(
            matches!(negotiated.as_str(), "X25519MLKEM768" | "X25519"),
            "unexpected default group: {negotiated}"
        );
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
