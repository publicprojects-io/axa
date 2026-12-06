//! `axa_mail::address_is_safe` and `Mailer::from_url` under arbitrary inputs: never
//! panics, any accepted address has one `@`, local length <= 64, and no whitespace or control
//! bytes, and production always refuses `memory:`, `file:`, and `smtp:`.

#![no_main]

use axa_mail::{Mailer, address_is_safe};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|input: &str| {
    if address_is_safe(input) {
        assert_eq!(input.bytes().filter(|&b| b == b'@').count(), 1);
        let (local, _) = input.split_once('@').expect("single @ checked");
        assert!(local.len() <= 64);
        assert!(
            !input
                .chars()
                .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
        );
    }

    let _ = Mailer::from_url(input, false);
    if let Ok(mailer) = Mailer::from_url(input, true) {
        let lower = input.trim().to_ascii_lowercase();
        assert!(!lower.starts_with("memory:"));
        assert!(!lower.starts_with("file:"));
        assert!(!lower.starts_with("smtp://"));
        let _ = format!("{mailer:?}");
    }
});
