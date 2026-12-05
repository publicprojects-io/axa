# Post-quantum cryptography in Axa

What Axa does about [the guidance](../../spec/post-quantum-cryptography/index.md), what it
does not do, and where cryptography is used. Written on 4 December 2026. No cryptographer
has reviewed it, and nothing here makes a service "quantum-safe".

## Turn on hybrid key exchange

```toml
axa = { version = "…", features = ["post-quantum-cryptography"] }
```

`axa::tls::install_provider` then installs aws-lc-rs in place of ring, and TLS 1.3
connections that take the process's provider offer `X25519MLKEM768` first. Classical groups
are still accepted, so an old peer connects as before, with no error to tell you.

Call it as the first line of `main`:

```rust,ignore
fn main() {
    axa::tls::install_provider();
    // then telemetry, clients, and the rest
}
```

With both ring and aws-lc-rs built, rustls picks neither by itself. A connection made
before a provider is installed either panics or falls back to ring, depending on the
library.

The feature builds AWS-LC, so the build machine needs a C compiler. It is off by default.

## What it reaches

| Connection | Hybrid with the feature | Note |
|---|---|---|
| `axa::http_client`, `axa::storage` to S3 | Yes | |
| `axa::redis`, MySQL Diesel, Postgres Diesel | Yes | |
| Redis rate limit, Keycloak key fetch, mail, OpenTelemetry export, Postgres Toasty | Yes, if the provider is installed first | They take the installed provider |
| SQL Server with `Encrypt=strict` (TDS 8.0: SQL Server 2022 and Azure) | Yes, if the provider is installed first | |
| **SQL Server otherwise**, `Encrypt=true` included | **No** | The driver offers TLS 1.2 alone, which has no hybrid |
| **Anything through sqlx**: Postgres, MySQL, SeaORM, MySQL Toasty, job queues, outbox, idempotency keys, sessions, Postgres rate limit | **No** | sqlx 0.9 picks ring when it is built, whatever is installed |
| Connections into the service | Not Axa's | Axa terminates no TLS: set up the proxy or load balancer |

The `sqlx` row is the largest gap. Until it changes, protect database traffic that must
stay secret for years by another means, such as a tunnel or proxy that offers the hybrid.

[`tests/post_quantum.rs`](../../tests/post_quantum.rs) measures what each client offers: it
connects to a local listener that speaks each protocol up to TLS, and notes what the
`ClientHello` settles. The Redis rate limit alone is not measured; it takes a connection
the service makes with the same `redis` library.

That shows the client's side only. Whether your server accepts the hybrid is for you to
check, and no real server, SQL Server among them, was tried.

## Check what is negotiated

For a server, with OpenSSL 3.5 or later:

```sh
openssl s_client -connect example.com:443 -tls1_3 -groups X25519MLKEM768 </dev/null 2>&1 | grep -i group
```

This says what the server accepts, not what your client sends. Check clients in the
server's or proxy's logs.

PostgreSQL 18 does not offer the hybrid until told to. With OpenSSL 3.5 or later:

```
ssl_groups = 'X25519MLKEM768:X25519:prime256v1'
```

## Inventory

"At risk" means from a quantum computer. The service owns the other end of each.

| Use | Algorithm | Library | At risk |
|---|---|---|---|
| TLS key exchange | X25519, or the hybrid as above | `rustls`, `ring`, `aws-lc-rs` | Now: recorded traffic |
| Server certificates | RSA, ECDSA | `rustls-webpki`, `webpki-roots` | Later |
| PASETO bearer tokens | Ed25519 | `rusty_paseto`, `ed25519-dalek` | Later. PASETO has no post-quantum version |
| Keycloak bearer tokens | RSA, ECDSA, as Keycloak signs | `jsonwebtoken` | Later |
| Webhooks | HMAC-SHA256, or Ed25519 | `hmac`, `sha2`, `ed25519-dalek` | HMAC no; Ed25519 later |
| Cursors, rate-limit keys, S3 signing | HMAC-SHA256 | `hmac`, `sha2` | No |
| API tokens, idempotency keys | SHA-256 | `sha2` | No |
| Outbox payloads at rest | XChaCha20-Poly1305 | `chacha20poly1305` | No, unless the service wraps the key with RSA or elliptic curves |
| Session cookies and data | AES-GCM, HMAC-SHA256 | `axum_session` | No |

Signatures are not changed. Key exchange comes first, and tokens wait until every
verifier supports a post-quantum algorithm.

## Cryptographic crates in the build

Every crate in `Cargo.lock` whose name marks it as cryptographic, direct or not. A test
fails when one appears that is not listed here. It goes by name, so a library with an
unrevealing name still needs a reviewer.

`aead`, `aes`, `aes-gcm`, `aws-lc-rs`, `aws-lc-sys`, `axa-paseto-auth`, `chacha20`, `chacha20poly1305`, `cipher`, `crypto-bigint`, `crypto-common`, `crypto-primes`, `curve25519-dalek`, `curve25519-dalek-derive`, `digest`, `ed25519`, `ed25519-dalek`, `fiat-crypto`, `ghash`, `hkdf`, `hmac`, `hyper-rustls`, `jsonwebtoken`, `md-5`, `openssl-probe`, `poly1305`, `polyval`, `rand_chacha`, `ring`, `rsa`, `rustls`, `rustls-native-certs`, `rustls-pemfile`, `rustls-pki-types`, `rustls-platform-verifier`, `rustls-platform-verifier-android`, `rustls-webpki`, `rusty_paseto`, `sha1`, `sha2`, `signature`, `subtle`, `tls_codec`, `tls_codec_derive`, `tokio-postgres-rustls`, `tokio-rustls`, `webpki-root-certs`, `webpki-roots`, `zeroize`, `zeroize_derive`.
