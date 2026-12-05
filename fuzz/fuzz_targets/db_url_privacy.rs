//! `config::redact` and `Config::from_lookup` under `Environment::Production` with any
//! database URL: never panics, and neither redaction nor a refused production `DB_URL`
//! error ever echoes a secret password placed in the URL or keyword pairs.

#![no_main]

use axa::Environment;
use axa::config::{Config, Defaults, redact};
use libfuzzer_sys::fuzz_target;

const SECRET: &str = "axa_fuzz_secret_9f8e7d6c";

fuzz_target!(|input: (&str, &str)| {
    let (name, value) = input;
    let _ = redact(name, value);

    // Any keyword pair carrying `password=<SECRET>` separated by ASCII whitespace or
    // standard delimiters must never leave the secret visible after redaction.
    let keyword = format!("host={value}\tpassword={SECRET}");
    let redacted = redact("DB_URL", &keyword);
    assert!(!redacted.contains(SECRET), "{redacted:?}");

    // Production configuration parsing of arbitrary `DB_URL` strings must never panic
    // and must never echo the password when refusing an insecure URL.
    let url = format!("{value}://{name}:{SECRET}@db.internal/app");
    if let Err(error) = Config::from_lookup(&Environment::Production, &Defaults::default(), |key| {
        (key == "DB_URL").then(|| url.clone())
    }) {
        assert!(!error.to_string().contains(SECRET), "{error}");
    }
});
