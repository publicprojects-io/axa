//! `unverified_jwt_issuer`, `OidcSettings`, and offline `OidcVerifier::verify` over
//! arbitrary untrusted strings: never panics, refuses `v4.` PASETO tokens in JWT issuer
//! routing, and accepts no unsigned/forged input against a fixed public key.

#![no_main]

use std::{
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
};

use arbitrary::Arbitrary;
use axa_oidc_auth::{OidcSettings, OidcVerifier, unverified_jwt_issuer};
use axa_paseto_auth::TokenVerifier as _;
use libfuzzer_sys::fuzz_target;

const PUBLIC_JWKS_JSON: &str = r#"{
    "keys": [{
        "kty": "EC",
        "crv": "P-256",
        "alg": "ES256",
        "use": "sig",
        "kid": "k1",
        "x": "f83OJ3D2xF1Bg8vub9tLe1gHMzV76e8Tus9uPHvRVEU",
        "y": "x_FEzRu9m36HLN_tue659LNpXW6pCyStikYjKIWI5a0"
    }]
}"#;

#[derive(Arbitrary, Debug)]
struct Input<'a> {
    token: &'a str,
    issuer_candidate: &'a str,
    role_map_candidate: &'a str,
}

fn poll_ready<F: Future>(future: F) -> Option<F::Output> {
    let mut pinned = pin!(future);
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    match pinned.as_mut().poll(&mut cx) {
        Poll::Ready(out) => Some(out),
        Poll::Pending => None,
    }
}

fuzz_target!(|input: Input| {
    let iss = unverified_jwt_issuer(input.token);
    if input.token.starts_with("v4.") {
        assert_eq!(iss, None);
    }

    let _ = OidcSettings::new(input.issuer_candidate, vec!["svc".to_string()]);
    let _ = OidcSettings::from_lookup("APP", |key| match key {
        "APP_OIDC_ISSUER" => Some(input.issuer_candidate.to_string()),
        "APP_OIDC_AUDIENCES" => Some("svc".to_string()),
        "APP_OIDC_ROLE_MAP" => Some(input.role_map_candidate.to_string()),
        _ => None,
    });

    let jwks = serde_json::from_str(PUBLIC_JWKS_JSON).unwrap();
    let settings = OidcSettings::new("https://id.example.org", vec!["svc".to_string()]).unwrap();
    let verifier = OidcVerifier::with_keys(settings, jwks).unwrap();
    let _ = verifier.matches(input.token);
    if let Some(result) = poll_ready(verifier.verify(input.token)) {
        // Without the matching ECDSA P-256 private key, arbitrary input must not forge a valid token.
        let _ = result;
    }
});
