# Post-quantum cryptography in Axa

What Axa does about [the guidance](../../spec/post-quantum-cryptography/index.md), what it
does not do, and where cryptography is used. Written on 4 December 2026. No cryptographer
has reviewed it, and nothing here makes a service "quantum-safe".

## Prefer hybrid key exchange

Axa's TLS runs on aws-lc-rs, so a TLS 1.3 connection offers the hybrid `X25519MLKEM768`
with or without this feature. From `rustls` 0.23.48, aws-lc-rs offers `X25519MLKEM768`
first by default; on earlier `rustls` 0.23 locks without the feature `X25519` comes
first. To ensure the hybrid is preferred on every `rustls` 0.23 release:

```toml
axa = { version = "…", features = ["post-quantum-cryptography"] }
```

Classical groups are still accepted, so an old peer connects as before, with no error to
tell you.

With the `postgres-toasty` feature, `ring` is built too, and rustls then picks
neither by itself. Call `axa::tls::install_provider()` as the first line of `main`, before
anything else connects.

aws-lc-rs builds AWS-LC, so the build machine needs a C compiler, with the feature or not.

## What it reaches

| Connection | Hybrid preferred with the feature | Note |
|---|---|---|
| `axa::http_client`, `axa::storage` to S3 | Yes | |
| `axa::redis`, Redis rate limit (`Store::connect_redis`), MySQL Diesel, Postgres Diesel | Yes | |
| Anything through sqlx: Postgres, MySQL, SeaORM, MySQL Toasty, job queues, outbox, idempotency keys, sessions, Postgres rate limit | Yes | sqlx names aws-lc-rs itself |
| Custom Redis rate-limit connection (`Store::redis`), Keycloak key fetch, mail, OpenTelemetry export, Postgres Toasty | Yes, if the provider is installed first | They take the installed provider |
| SQL Server with `Encrypt=strict` (TDS 8.0: SQL Server 2022 and Azure) | Yes, if the provider is installed first | |
| **SQL Server otherwise**, `Encrypt=true` included | **No** | The driver offers TLS 1.2 alone, which has no hybrid |
| Connections into the service | Not Axa's | Axa terminates no TLS: set up the proxy or load balancer |

[`tests/post_quantum.rs`](../../tests/post_quantum.rs) measures what each client offers: it
connects to a local listener that speaks each protocol up to TLS, and notes what the
`ClientHello` settles. It measures sqlx through Postgres, and the Redis rate limit through
`Store::connect_redis`.

That shows the client's side only. Whether your server accepts the hybrid is for you to
check, and no real server, SQL Server among them, was tried.

## Where ring is still built

| Feature | Library | What ring does there |
|---|---|---|
| `keycloak` | `jsonwebtoken` | Checks token signatures |
| `paseto` | `rusty_paseto` | Checks and makes token signatures |
| `postgres-toasty` | Toasty's Postgres driver | Built only: connections use the installed provider |

None of the three lets a service choose otherwise. (`mssql` 4 moved to aws-lc-rs in Axa 0.27.0.) Without them, no `ring` is built. This is
not a FIPS build: that needs the validated module, through the `fips` features of `rustls`
and `aws-lc-rs`, which Axa does not turn on. [A FIPS 140 build](../fips-140/index.md) says
what that takes.

## Check what is negotiated

For a server, with OpenSSL 3.5 or later:

```sh
openssl s_client -connect example.com:443 -tls1_3 -groups X25519MLKEM768 </dev/null 2>&1 | grep -i group
```

This says what the server accepts, not what your client sends. Check clients in the
server's or proxy's logs.

PostgreSQL 18 and 19 do not offer the hybrid until told to. With OpenSSL 3.5 or later:

```
ssl_groups = 'X25519MLKEM768:X25519:prime256v1'
```

### Count what your connections agree on

An old peer takes a classical group and nothing says so. To see it, count the groups. Make
this the first line of `main`, before anything connects:

```rust
if !axa::tls::install_counting_provider() {
    // Something installed a provider first, and nothing is counted.
}
```

`axa::tls::key_exchanges()` then answers pairs such as `("X25519MLKEM768", 12)`, one for
each group agreed so far. Publish them as a counter, with the group as its label, and
alert when `X25519` grows where every peer should have the hybrid. The key exchange is
aws-lc-rs's own, passed on unchanged.

It counts what takes the process's provider: HTTP clients, object stores, Redis, mail,
Keycloak, OpenTelemetry, Postgres through Toasty, MySQL through Diesel, and SQL Server.
sqlx, with everything built on it, and Postgres through Diesel name aws-lc-rs themselves and
are not counted, nor is the TLS a proxy ends. It cannot name the peer: compare the count
before and after you connect to one.

## Inventory

"At risk" means from a quantum computer. The service owns the other end of each.

| Use | Algorithm | Library | At risk |
|---|---|---|---|
| TLS key exchange | X25519, or the hybrid as above | `rustls`, `aws-lc-rs` | Now: recorded traffic |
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
