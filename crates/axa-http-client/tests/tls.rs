//! TLS on the crate's provider, in a process of its own, so no other test installs one
//! first.

use rustls::crypto::CryptoProvider;
#[cfg(feature = "post-quantum-cryptography")]
use rustls::crypto::aws_lc_rs as expected;
#[cfg(not(feature = "post-quantum-cryptography"))]
use rustls::crypto::ring as expected;

#[test]
fn a_client_builds_on_ring_with_no_provider_installed_and_again_after() {
    assert!(CryptoProvider::get_default().is_none());
    axa_http_client::Client::builder()
        .build()
        .expect("first client");
    let installed = CryptoProvider::get_default().expect("a provider is installed");
    // The key exchange groups tell ring from aws-lc-rs, which share their cipher suites.
    let groups = |provider: &CryptoProvider| {
        provider
            .kx_groups
            .iter()
            .map(|group| group.name())
            .collect::<Vec<_>>()
    };
    assert_eq!(groups(installed), groups(&expected::default_provider()));
    axa_http_client::Client::builder()
        .build()
        .expect("second client");
}
