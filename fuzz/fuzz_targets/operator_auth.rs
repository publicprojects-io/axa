//! `operator::Operator` credential parsing and constant-time matching under arbitrary
//! inputs: never panics, `Debug` never prints a secret, and `accepts` never matches a
//! different credential.

#![no_main]

use axa::operator::Operator;
use libfuzzer_sys::fuzz_target;

const BEARER_SECRET: &str = "axa_fuzz_operator_bearer_secret_0123456789";
const BASIC_PASSWORD: &str = "axa_fuzz_basic_pw_012345";

fuzz_target!(|input: (&str, &str, &[u8])| {
    let (user, secret, header) = input;

    if let Ok(op) = Operator::bearer(secret) {
        let debug = format!("{op:?}");
        assert!(!debug.contains(secret), "{debug}");
        let mut exact = b"Bearer ".to_vec();
        exact.extend_from_slice(secret.as_bytes());
        assert!(op.accepts(&exact));
    }

    if let Ok(op) = Operator::basic(user, secret) {
        let debug = format!("{op:?}");
        assert!(!debug.contains(secret), "{debug}");
    }

    let fixed = Operator::bearer(BEARER_SECRET)
        .expect("fixed bearer")
        .or(Operator::basic("ops", BASIC_PASSWORD).expect("fixed basic"));
    let _ = fixed.accepts(header);
    if let Some(mut rest) = header.strip_prefix(b"Bearer ") {
        while let Some(trimmed) = rest.strip_prefix(b" ") {
            rest = trimmed;
        }
        if rest != BEARER_SECRET.as_bytes() {
            assert!(!fixed.accepts(header));
        }
    }
});
