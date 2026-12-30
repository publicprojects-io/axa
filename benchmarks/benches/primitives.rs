//! The per-request work Axa adds that is not middleware: checking a page's cursor,
//! verifying a webhook with each kind of key, and escaping text for `LIKE`.

use std::hint::black_box;

use axa_audit_log::{
    EntryFields, GENESIS_HASH, MacCheck, MacKeyRing, canonical_json, canonical_preimage,
    hash_preimage,
};
use axa_cursor_pagination::{CursorKey, CursorLimits, CursorPage, escape_like};
use axa_webhooks::{Signer, SigningKey, Verifier};
use axum::http::Uri;
use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use serde_json::json;

const LIMITS: CursorLimits = CursorLimits {
    default_limit: 50,
    max_limit: 200,
};

fn cursors(c: &mut Criterion) {
    let key = CursorKey::new(&[7; 32]).unwrap();
    let first: Uri = "/things?status=open&owner=ada&limit=50".parse().unwrap();
    let page = CursorPage::new(&key, LIMITS, &first).unwrap();
    let link = page.next_link().unwrap();
    let next: Uri = link
        .to_str()
        .unwrap()
        .trim_start_matches('<')
        .split('>')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let mut group = c.benchmark_group("cursor page");
    group.bench_function("first page", |b| {
        b.iter(|| CursorPage::new(&key, LIMITS, black_box(&first)).unwrap());
    });
    group.bench_function("next page, cursor verified", |b| {
        b.iter(|| CursorPage::new(&key, LIMITS, black_box(&next)).unwrap());
    });
    group.finish();
}

fn webhooks(c: &mut Criterion) {
    let hmac: SigningKey = "whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw".parse().unwrap();
    let ed25519: SigningKey = "whsk_BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc="
        .parse()
        .unwrap();
    let body = vec![b'x'; 4096];
    let mut group = c.benchmark_group("webhook, 4 KiB body");
    group.throughput(Throughput::Bytes(body.len() as u64));
    for (name, key) in [("hmac", hmac), ("ed25519", ed25519)] {
        let signer = Signer::new(key.clone());
        let headers = signer.headers("msg_1", 1_700_000_000, &body).unwrap();
        let verifier = Verifier::new(key.verifying_key());
        group.bench_function(format!("{name}: sign"), |b| {
            b.iter(|| {
                signer
                    .signature("msg_1", 1_700_000_000, black_box(&body))
                    .unwrap()
            });
        });
        group.bench_function(format!("{name}: verify"), |b| {
            b.iter(|| {
                verifier
                    .verify_at(&headers, black_box(&body), 1_700_000_000)
                    .unwrap()
            });
        });
    }
    group.finish();
}

fn like(c: &mut Criterion) {
    let text = "50% off_everything \\ today ".repeat(8);
    let mut group = c.benchmark_group("escape_like");
    group.bench_function("216 bytes", |b| {
        b.iter(|| escape_like(black_box(&text)));
    });
    group.finish();
}

fn audit_log(c: &mut Criterion) {
    let detail = json!({
        "tenant": "acme",
        "actor_role": "admin",
        "changed_fields": ["status", "assignee", "priority"],
        "before": { "status": "open", "priority": 2_i64 },
        "after": { "status": "closed", "priority": 1_i64 },
    });
    let ring = MacKeyRing::new(
        "bench-svc",
        "k1",
        b"0123456789abcdef0123456789abcdef_bench_k1",
    )
    .unwrap();
    let canonical = canonical_json(&detail);
    let preimage = canonical_preimage(&EntryFields {
        scope: "acme",
        seq: 42,
        at_micros: 1_700_000_000_000_000,
        prev_hash: GENESIS_HASH,
        actor: "user-123",
        action: "incident.close",
        subject: "incident/9001",
        canonical_detail_json: &canonical,
    });
    let tag = ring.sign(&preimage).unwrap();

    let mut group = c.benchmark_group("audit_log");
    group.bench_function("canonical_json + sha256", |b| {
        b.iter(|| {
            let encoded = canonical_json(black_box(&detail));
            let bytes = canonical_preimage(&EntryFields {
                scope: "acme",
                seq: 42,
                at_micros: 1_700_000_000_000_000,
                prev_hash: GENESIS_HASH,
                actor: "user-123",
                action: "incident.close",
                subject: "incident/9001",
                canonical_detail_json: &encoded,
            });
            hash_preimage(&bytes)
        });
    });
    group.bench_function("hkdf-hmac: sign", |b| {
        b.iter(|| ring.sign(black_box(&preimage)).unwrap());
    });
    group.bench_function("hkdf-hmac: verify", |b| {
        b.iter(|| {
            assert_eq!(
                ring.verify(black_box(&preimage), black_box(&tag)),
                MacCheck::Valid
            );
        });
    });
    group.finish();
}

criterion_group!(benches, cursors, webhooks, like, audit_log);
criterion_main!(benches);
