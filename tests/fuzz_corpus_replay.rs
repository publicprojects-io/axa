//! Deterministic fuzz-corpus regression replay on stable Rust (`T-234`).
//!
//! Replays every committed seed input under `fuzz/corpus/` against the corresponding
//! production parsers in normal `cargo test`, ensuring discovered edge cases stay
//! permanently covered without requiring nightly libFuzzer.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "RCA-SCOPE-4: integration test helpers may unwrap"
)]

use std::{
    fs,
    path::{Path, PathBuf},
};

fn corpus_files(target: &str) -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let seeds_dir = root.join("fuzz/seeds").join(target);
    let mut files: Vec<PathBuf> = fs::read_dir(&seeds_dir)
        .expect("committed fuzz seeds dir must exist")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .collect();
    assert!(
        !files.is_empty(),
        "committed fuzz seeds dir {} must hold at least one seed",
        seeds_dir.display()
    );
    // Also replay any local libFuzzer corpus generated via `make fuzz` when present.
    let local_corpus = root.join("fuzz/corpus").join(target);
    if let Ok(entries) = fs::read_dir(&local_corpus) {
        files.extend(
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| path.is_file()),
        );
    }
    files.sort();
    files
}

#[test]
fn committed_fuzz_corpora_replay_cleanly_without_panicking() {
    let current = axa::conditional::ETag::strong("seed-body").unwrap();
    for path in corpus_files("if_match") {
        let bytes = fs::read(&path).unwrap();
        if let Ok(value) = axum::http::HeaderValue::from_bytes(&bytes) {
            let mut headers = axum::http::HeaderMap::new();
            headers.insert(axum::http::header::IF_MATCH, value);
            let _ = axa::conditional::if_match(&headers, &current);
        }
    }

    for path in corpus_files("file_name") {
        let raw = String::from_utf8_lossy(&fs::read(&path).unwrap()).into_owned();
        let _ = axa::format::download(Vec::<u8>::new(), "application/octet-stream", &raw);
    }

    #[cfg(feature = "mail")]
    for path in corpus_files("mail_address") {
        let raw = String::from_utf8_lossy(&fs::read(&path).unwrap()).into_owned();
        let _ = axa::mail::address_is_safe(&raw);
    }

    #[cfg(feature = "storage")]
    for path in corpus_files("storage_key") {
        let raw = String::from_utf8_lossy(&fs::read(&path).unwrap()).into_owned();
        let _ = axa::storage::Key::new(raw);
    }

    #[cfg(feature = "paseto")]
    for path in corpus_files("paseto_guard_path") {
        let raw = String::from_utf8_lossy(&fs::read(&path).unwrap()).into_owned();
        let cfg = axa::paseto::GuardConfig::new("item")
            .public_prefix("/docs")
            .destructive_post_suffix("/merge");
        let _ = cfg.is_public(&raw);
        let _ = axa::paseto::derive_action(&axum::http::Method::POST, &raw, &cfg);
    }

    #[cfg(feature = "oidc")]
    for path in corpus_files("oidc_token") {
        let raw = String::from_utf8_lossy(&fs::read(&path).unwrap()).into_owned();
        let iss = axa::oidc::unverified_jwt_issuer(&raw);
        if raw.starts_with("v4.") {
            assert_eq!(iss, None);
        }
        let _ = axa::oidc::OidcSettings::new(&raw, vec!["svc".to_string()]);
    }

    #[cfg(feature = "audit-log")]
    for path in corpus_files("audit_canonical") {
        let raw = String::from_utf8_lossy(&fs::read(&path).unwrap()).into_owned();
        let detail = if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
            let first = axa::audit_log::canonical_json(&v);
            let reparsed: serde_json::Value = serde_json::from_str(&first).unwrap();
            assert_eq!(axa::audit_log::canonical_json(&reparsed), first);
            first
        } else {
            "{}".to_string()
        };
        let preimage = axa::audit_log::canonical_preimage(&axa::audit_log::EntryFields {
            scope: "s",
            seq: 1,
            at_micros: 0,
            prev_hash: axa::audit_log::GENESIS_HASH,
            actor: "a",
            action: "x",
            subject: &raw,
            canonical_detail_json: &detail,
        });
        assert_eq!(axa::audit_log::hash_preimage(&preimage).len(), 64);
    }
}
