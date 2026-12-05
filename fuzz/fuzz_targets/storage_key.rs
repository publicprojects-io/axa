//! `axa_storage_with_apache_arrow_and_aws::{Key, Storage}` under arbitrary inputs: never
//! panics, accepted keys contain no `%`, `\`, control bytes, empty/`.`/`..` segments, or
//! leading/trailing `/`, and stay within `1..=1024` bytes.

#![no_main]

use axa_storage_with_apache_arrow_and_aws::{Key, Storage};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|input: &str| {
    if let Ok(key) = Key::new(input) {
        let s = key.as_str();
        assert!(!s.is_empty() && s.len() <= 1024);
        assert!(!s.contains(['%', '\\']));
        assert!(!s.chars().any(char::is_control));
        assert!(s.split('/').all(|seg| !matches!(seg, "" | "." | "..")));
    }

    let _ = Storage::from_url(input, false);
    if Storage::from_url(input, true).is_ok() {
        let lower = input.to_ascii_lowercase();
        assert!(!lower.starts_with("memory:"));
    }
});
