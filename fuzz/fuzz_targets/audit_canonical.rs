//! `canonical_json`, `canonical_preimage`, `hash_preimage`, and `MacKeyRing` over
//! arbitrary JSON documents and key/tag inputs: canonical encoding always round-trips
//! idempotently, and `MacKeyRing` verifies its own tags and never panics on malformed tags.

#![no_main]

use arbitrary::Arbitrary;
use axa_audit_log::{
    EntryFields, GENESIS_HASH, MacCheck, MacKeyRing, canonical_json, canonical_preimage,
    hash_preimage,
};
use libfuzzer_sys::fuzz_target;

const ACTIVE_KEY: &[u8] = b"0123456789abcdef0123456789abcdef_fuzz_k1";

#[derive(Arbitrary, Debug)]
struct Input<'a> {
    raw_json: &'a str,
    scope: &'a str,
    seq: i64,
    at_micros: i64,
    actor: &'a str,
    action: &'a str,
    subject: &'a str,
    candidate_domain: &'a str,
    candidate_key_id: &'a str,
    candidate_key: &'a [u8],
    corrupted_tag: &'a str,
}

fuzz_target!(|input: Input| {
    let detail_json = if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(input.raw_json)
    {
        let first = canonical_json(&parsed);
        let reparsed: serde_json::Value = serde_json::from_str(&first).unwrap();
        assert_eq!(canonical_json(&reparsed), first);
        first
    } else {
        "{}".to_string()
    };

    let preimage = canonical_preimage(&EntryFields {
        scope: input.scope,
        seq: input.seq,
        at_micros: input.at_micros,
        prev_hash: GENESIS_HASH,
        actor: input.actor,
        action: input.action,
        subject: input.subject,
        canonical_detail_json: &detail_json,
    });
    let digest = hash_preimage(&preimage);
    assert_eq!(digest.len(), 64);

    let _ = MacKeyRing::new(
        input.candidate_domain,
        input.candidate_key_id,
        input.candidate_key,
    );

    let ring = MacKeyRing::new("fuzz-domain", "k1", ACTIVE_KEY).unwrap();
    let tag = ring.sign(&preimage).unwrap();
    assert_eq!(ring.verify(&preimage, &tag), MacCheck::Valid);
    let _ = ring.verify(&preimage, input.corrupted_tag);
});
