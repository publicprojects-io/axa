#![allow(
    clippy::expect_used,
    clippy::arithmetic_side_effects,
    reason = "RCA-SCOPE-4: tests may unwrap and use plain operators"
)]
//! `tls::install_counting_provider`, called first as a service's `main` would.
//!
//! This has its own test binary, so its own process: the provider is the process's, and
//! any other test may have installed one already.

use std::sync::Arc;

use rustls::{
    ClientConfig, ClientConnection, RootCertStore, ServerConfig, ServerConnection,
    crypto::CryptoProvider,
    pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer, ServerName},
};

#[test]
fn a_service_that_counts_first_sees_the_group_of_each_connection() {
    assert!(axa::tls::install_counting_provider());
    assert_eq!(
        axa::tls::key_exchanges(),
        Vec::<(String, u64)>::new(),
        "nothing has connected"
    );
    // What the rest of `axa` calls before it connects leaves the counts on.
    axa::tls::install_provider();
    assert!(!axa::tls::install_counting_provider(), "installed already");

    // A client and a server on the process's provider, as most are.
    let made =
        rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).expect("certificate");
    let mut roots = RootCertStore::empty();
    roots.add(made.cert.der().clone()).expect("root");
    let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(made.signing_key.serialize_der()));
    let provider = CryptoProvider::get_default().expect("installed");
    let server = ServerConfig::builder_with_provider(Arc::clone(provider))
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .with_no_client_auth()
        .with_single_cert(vec![made.cert.der().clone()], key)
        .expect("server config");
    let client = ClientConfig::builder_with_provider(Arc::clone(provider))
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
    let group = client.negotiated_key_exchange_group().expect("a group");
    // One for each end, as both are in this process.
    assert_eq!(
        axa::tls::key_exchanges(),
        [(format!("{:?}", group.name()), 2)]
    );
}
