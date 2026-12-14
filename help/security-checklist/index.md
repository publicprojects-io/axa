# Deployment security checklist

What to check before a service built on Axa takes real traffic. Axa refuses some
mistakes in production; the rest are the service's to get right. This list is not a
claim that a service passing it is secure. A service that an assessor will read, in a
hospital or a public body, should read [Axa in regulated services](../regulated-services/index.md)
too.

## What production refuses by itself

These hold only in a production-like environment, so first check that production
runs as one.

- A `DB_URL` that could cross a network without TLS, unless `DB_ALLOW_INSECURE` says
  otherwise.
- `*` as a CORS origin.
- A setting that is set but invalid.
- SMTP in the clear or with opportunistic TLS, and the file and memory mail transports.
- The memory file store, and S3 over plain `http`.

## Transport

- [ ] Axa's server speaks plain HTTP. TLS is ended by a proxy or load balancer in
      front, and nothing else can reach the service's port.
- [ ] `DB_URL` checks the server's certificate: `sslmode=verify-full` on Postgres,
      `ssl-mode=VERIFY_IDENTITY` on MySQL. `require` is accepted, and encrypts
      without checking who answers.
- [ ] `DB_ALLOW_INSECURE` is unset.
- [ ] Redis is reached with `rediss://` across any network. Production does not
      refuse `redis://`.
- [ ] HSTS is on (it is by default in production), once every host it covers serves
      HTTPS.
- [ ] If post-quantum key exchange matters to you, read
      [what it reaches](../post-quantum-cryptography/index.md): SQL Server below
      `Encrypt=strict` is not covered.

## Proxies and clients

- [ ] `TRUSTED_PROXIES` names your proxies and nothing wider. Unset, `X-Forwarded-For`
      is ignored, and every client behind a proxy looks like the proxy.
- [ ] `CORS_ALLOWED_ORIGINS` lists only origins you run.
- [ ] Each entry in `Http::cross_site_paths` authenticates its caller some other way,
      such as a webhook signature.

## Who may call what

- [ ] Every route that needs a caller has a guard. Axa authenticates nothing until the
      service mounts one, and every public prefix is meant to be public.
- [ ] Authentication enforcement is on.
- [ ] `/metrics.prom` and the health routes are on `INTERNAL_PORT`, not reachable by
      the public.
- [ ] Operator routes are wrapped with `protect`.
- [ ] Rate limits are mounted where needed, such as sign-in. With several replicas,
      use the shared limiter, and choose what happens when its store is down.
- [ ] A browser app uses `SessionOptions::production`, never `development`.

## Secrets

- [ ] Secrets come from a secret store, through the environment or `NAME_FILE`, and are
      not in the image or the repository.
- [ ] Every environment has its own.
- [ ] You know [how to rotate each one](../key-rotation/index.md), and what stops
      working when you do.

## Data

- [ ] Only what may change the objects of a `file://` store can write its directory.
      The store follows no symlink there, but another writer can still replace an object,
      or hard link a file into it. `Storage::store` does follow symlinks.
- [ ] The database role the service runs as cannot change the schema, where
      migrations run apart (`DB_AUTO_MIGRATE` is off by default in production).
- [ ] If you erase outbox payloads, try again on `Refused::InFlight`, call
      `publishing` in a relay loop of your own, and tell consumers too: erasure does
      not call back what the broker has.
- [ ] Outbox payloads that need to be unreadable at rest use the `encryption` feature.
- [ ] Backups are encrypted, and a restore has been tried.
- [ ] stderr goes to the same protected log store as stdout, or the service sets its own
      panic hook with `std::panic::set_hook`. A handler's panic is answered as a plain
      `500` and logged as `handler_panicked` without its text, but Axa installs no hook,
      so Rust's default one writes the text, `thread '…' panicked at …` and the message,
      to stderr. Keep request values, such as a patient's identifier, out of panic
      messages (`expect("…")` included).

## Outbound requests

- [ ] A URL a user can influence is fetched with
      [`axa-http-client`](../../crates/axa-http-client), which refuses private and
      internal addresses.

## Left to the service

Input validation beyond types and limits, authorization of each record, output
escaping outside the templates, dependency updates and advisories (`cargo audit`,
`cargo deny`), network policy, and incident response. Report a flaw in Axa as
[SECURITY.md](../../SECURITY.md) says.
