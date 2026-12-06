//! `axa_openapi_docs::{swagger_html, routes::dangling_refs}` under arbitrary inputs: never
//! panics and never breaks out of the `<script>` element.

#![no_main]

use axa_openapi_docs::{dangling_refs, swagger_html};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|input: (&str, &str, &[u8])| {
    let (title, spec_url, json_bytes) = input;
    let html = swagger_html(title, spec_url);
    assert_eq!(html.to_ascii_lowercase().matches("</script>").count(), 2);

    if let Ok(doc) = serde_json::from_slice::<serde_json::Value>(json_bytes) {
        let _ = dangling_refs(&doc);
    }
});
