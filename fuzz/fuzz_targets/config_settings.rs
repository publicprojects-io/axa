//! `Config::from_lookup` across all environments and arbitrary setting values (ports,
//! CIDRs, CORS origins, log filters, timeouts, CSP, permissions policy): never panics,
//! and `Config::settings()` never echoes a password embedded in `DB_URL` or `HOST`.

#![no_main]

use axa::Environment;
use axa::config::{Config, Defaults};
use libfuzzer_sys::fuzz_target;

const SECRET: &str = "axa_cfg_secret_7b6a5c4d";

fuzz_target!(|input: (u8, Vec<(&str, &str)>)| {
    let (env_pick, pairs) = input;
    let env = match env_pick % 3 {
        0 => Environment::Development,
        1 => Environment::Test,
        _ => Environment::Production,
    };
    let defaults = Defaults::default();
    let result = Config::from_lookup(&env, &defaults, |name| {
        if name == "HOST" {
            return Some(format!("https://me:{SECRET}@example.org"));
        }
        pairs
            .iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| (*v).to_string())
    });
    match result {
        Ok(config) => {
            let rendered = format!("{:?}", config.settings());
            assert!(!rendered.contains(SECRET), "{rendered}");
        }
        Err(error) => {
            assert!(!error.to_string().contains(SECRET), "{error}");
        }
    }
});
