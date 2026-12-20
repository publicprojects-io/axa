# A FIPS 140 build of a service on Axa

Some government buyers require that a service's cryptography runs in a module with a
FIPS 140 certificate. This page says what that takes for a service built on Axa, and
what it cannot cover. Written on 10 December 2026.

Read this first:

- **Axa has no FIPS build in CI.** Builds were made by hand, as
  [What the builds showed](#what-the-builds-showed) says. Nothing keeps them working.
- The steps come from the source of `rustls` 0.23.48 and `aws-lc-rs` 1.19.0, the
  versions in Axa's `Cargo.lock` when this page was written.
- No FIPS text, certificate, or security policy was read. No cryptographer or assessor
  has reviewed this page.

## What a validated module covers

A certificate covers the cryptography that runs inside the module, and nothing else in
the process. In a service on Axa, one library can be that module: AWS-LC, through
`aws-lc-rs`, which `rustls` uses for TLS.

| Cryptography | Library | Inside AWS-LC |
|---|---|---|
| TLS to the database, Redis, S3, and other services | `rustls`, `aws-lc-rs` | Yes, with the build below |
| PASETO bearer tokens (`paseto`) | `rusty_paseto`, `ed25519-dalek`, `ring` | No |
| Keycloak bearer tokens (`keycloak`) | `jsonwebtoken`, `ring` | No |
| Webhook signatures (`webhooks`) | `hmac`, `sha2`, `ed25519-dalek` | No |
| Cursors, rate-limit keys, S3 request signing | `hmac`, `sha2` | No |
| API tokens, idempotency keys | `sha2` | No |
| Outbox payloads at rest (`outbox-encryption`) | `chacha20poly1305` | No, and XChaCha20-Poly1305 is not an approved algorithm |
| Session cookies and data (`session`) | `axum_session` | No |

So the build below puts the service's outbound TLS in the module, and leaves every
other row where it is. Whether that is enough is for your assessor: some programmes
ask only about data in transit, and some about every use. A service that needs every
row inside a module cannot get that from Axa's features today, and should say so
early. [The inventory](../post-quantum-cryptography/index.md#inventory) lists the same
uses with their algorithms.

Connections into the service are not Axa's. Axa ends no TLS, so the proxy or load
balancer in front needs a module of its own, as does the database server.

## What the build takes

From the `rustls` manual and the `aws-lc-rs` README:

1. **The feature.** Depend on `rustls` yourself, with its `fips` feature. Cargo unifies
   features, so Axa's `rustls` is then built the same way:

   ```toml
   rustls = { version = "0.23", features = ["fips"] }
   ```

   That turns on `aws-lc-rs`'s `fips` feature, which builds the AWS-LC FIPS module
   from the `aws-lc-fips-sys` crate, in place of `aws-lc-sys`.

2. **The build machine.** The FIPS module needs CMake and Go as well as a C compiler,
   and on some targets `bindgen`. The usual build needs only the C compiler.

3. **The provider.** Install the FIPS provider as the first line of `main`. Axa's own
   `axa::tls::install_provider` keeps a provider that is already installed:

   ```rust,ignore
   rustls::crypto::default_fips_provider()
       .install_default()
       .expect("no provider is installed before this one");
   ```

4. **The check at boot.** Refuse to start when the provider is not the module, so a
   build without the feature cannot run where a FIPS build is required:

   ```rust,ignore
   let fips = rustls::crypto::CryptoProvider::get_default().is_some_and(|provider| provider.fips());
   if !fips {
       return Err(axa::Error::Message("the TLS provider is not in FIPS mode".into()));
   }
   ```

The two listings are fragments: they need the `fips` feature, which this repository
does not build.

## What the builds showed

On 11 December 2026, a program depending on `axa` 0.26.1 (from this repository, with
`postgres-sqlx` and `http-client`) and on `rustls` with `fips` was built and run
twice: on macOS on Apple silicon, and on Linux (Debian 12 on aarch64, in a container,
with Go 1.19 and CMake 3.25 from Debian). It did steps 1 to 3, then called
`axa::tls::install_provider`, then read the installed provider. Both gave the same
results:

| Check | Result |
|---|---|
| `CryptoProvider::fips()` after Axa's `install_provider` | `true`: Axa kept the FIPS provider |
| `aws_lc_rs::try_fips_mode()` | `Ok(())` |
| `ClientConfig::fips()` for a client built from it | `true` |
| Key exchange groups | `X25519MLKEM768`, `secp384r1`, `secp256r1`. Plain `X25519` is gone |
| Cipher suites | TLS 1.3 AES-256-GCM and AES-128-GCM, and four TLS 1.2 ECDHE suites with AES-GCM. ChaCha20-Poly1305 is gone |
| Module | `aws-lc-fips-sys` 0.14.4. The binary's AWS-LC symbols all carry its prefix |

So the post-quantum hybrid stays offered in a FIPS build. A peer that offers only
`X25519`, or only ChaCha20-Poly1305, cannot connect to or from it.

The plain `aws-lc-sys` was compiled too, because `aws-lc-rs` names it by default, but
none of its symbols were in either binary. Check yours with `nm` or its equivalent.

On macOS, the same program then made two `https` requests to public sites through
`axa::http_client`. Both TLS handshakes completed, and the provider was still the
FIPS one afterwards. Which group each handshake settled on was not recorded.

On Linux the release build took about nine minutes in the container, most of it the
FIPS module.

Not tried: x86-64, a connection to a database, the `keycloak`, `paseto`, `mssql`, or
`postgres-toasty` features, and a build without Go or CMake.

## Features to leave off, or to account for

| Feature | Why |
|---|---|
| `keycloak`, `paseto` | They build `ring`, which has no certificate, and check token signatures with it |
| `postgres-toasty` | It builds `ring` because its driver names it. Its connections use the installed provider, so install it first |
| `outbox-encryption` | Its algorithm is not an approved one |
| `session`, `webhooks` | Their cryptography is in Rust libraries with no certificate |

With `ring` in the build, `rustls` picks no provider by itself, so step 3 matters
twice over. [Where ring is still built](../post-quantum-cryptography/index.md#where-ring-is-still-built)
has the list.

## What to check on the certificate

A build that uses the module is not a validated service. Before you rely on it:

- **Which module version you built.** `aws-lc-fips-sys` binds one version of the
  AWS-LC FIPS module, and a new `aws-lc-rs` may bind a newer one. Pin `aws-lc-rs` in
  your lock file, and note the module version it names.
- **That version's status.** A module that has been submitted is not validated. The
  `rustls` manual names certificate #4816 for an earlier module. Look the certificate
  up on NIST's site yourself, and check that it is active.
- **The operating environment.** A certificate lists the operating systems and
  processors it was tested on. Yours must be one of them, or your assessor must accept
  the difference.
- **The algorithms.** The `fips` feature leaves out the key exchange groups and cipher
  suites the module does not report as approved: [the builds](#what-the-builds-showed)
  list what remained. Whether the certificate covers each of them, `X25519MLKEM768`
  above all, is a question for the certificate, not for this build. Check what your
  service negotiates, as
  [the post-quantum guide](../post-quantum-cryptography/index.md#check-what-is-negotiated)
  shows.
- **The other end.** The database, the cache, and the proxy each need their own answer.

## What is not done

- No example builds with FIPS, and no CI job makes one. That waits for a service that
  needs it (T-136 in [the task list](../../tasks.md)).
- Axa has no setting that refuses to start outside FIPS mode. Step 4 is the service's.
- Nobody has measured what a FIPS build does to build time, binary size, or speed.

See also [Axa in regulated services](../regulated-services/index.md).
