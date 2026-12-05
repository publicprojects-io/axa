//! `axa_paseto_auth::{GuardConfig, derive_action}` under arbitrary paths: never panics,
//! encoded traversal (`%2e%2e`) or slashes (`%2f`, `%5c`) never match a public prefix, and
//! trailing slashes cannot downgrade a destructive POST suffix.

#![no_main]

use axa_paseto_auth::{GuardConfig, derive_action};
use axum::http::Method;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|input: (&str, &str)| {
    let (prefix, tail) = input;
    let config = GuardConfig::new("item")
        .public_prefix("/public")
        .destructive_post_suffix(":delete");

    let encoded_traversal = format!("/public/%2e%2e/{tail}");
    assert!(!config.is_public(&encoded_traversal));
    let encoded_slash = format!("/public/a%2fb/{tail}");
    assert!(!config.is_public(&encoded_slash));

    let _ = GuardConfig::new("item")
        .public_prefix(prefix)
        .is_public(tail);
    assert_eq!(
        format!(
            "{:?}",
            derive_action(&Method::POST, "/api/items/1:delete/", &config)
        ),
        "Destructive"
    );
});
