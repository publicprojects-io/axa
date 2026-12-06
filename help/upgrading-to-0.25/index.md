# Upgrading to Axa 0.25

This covers a service on 0.24. Most of it is the change of TLS provider, from ring to
aws-lc-rs, and a few changes that make something fail where it used to pass quietly.

## What will not compile or build

| Change | What to do |
|---|---|
| `axa-test` 0.16 is the one for `axa` 0.25 | Set `axa-test = "0.16"` in `[dev-dependencies]` |
| TLS runs on aws-lc-rs, which builds AWS-LC | Install a C compiler on the build machine and in the image that builds the service |
| `axa::storage::install_ring_provider` is deprecated | Call `axa::storage::install_provider`, or `axa::tls::install_provider` |
| `Refused::InFlight` is new in `axa-transactional-outbox` 0.5 | Handle it where you erase, and in any exhaustive match on `Refused` |

## What changes at run time

| Change | What to do |
|---|---|
| Your own code installs or names a `rustls::crypto::ring` provider | Install aws-lc-rs instead. `axa` installs it only when none is installed |
| A `cargo deny` policy bans `aws-lc-rs` or `aws-lc-sys`, as the service template's did | Drop those bans, and ban `ring` if you want it kept out |
| A dependency of yours turns on a `ring` TLS feature of sqlx, such as `sqlx/tls-rustls` or SeaORM's `runtime-tokio-rustls` | Use `tls-rustls-aws-lc-rs` and `runtime-tokio`, or sqlx goes back to ring and its connections lose the hybrid key exchange |
| `Http::timeout_overrides` matches the whole path (MID-11) | An override for `/import` no longer covers `/api/import`: give the full path |
| A job lost with its worker waits in `needs_review` (WRK-45) | Return `true` from `BackgroundWorker::safe_to_repeat` for work that may safely be done again; watch `counts().needs_review`; release with `queue::retry` |
| The outbox and the job queues gained columns | Run `SETUP_STATEMENTS` again: the outbox adds `axa_outbox_owed.sending_since`, and the queue `axa_queue.safe_to_repeat` |
| The local store needs Unix | `Storage::local` and `file://` fail elsewhere: use S3 |

`ring` is still built with the `keycloak`, `paseto`, `postgres-toasty`, and `mssql`
features, whose dependencies name it.

## What is new

| Addition | Use |
|---|---|
| `post-quantum-cryptography` feature | TLS 1.3 connections prefer the hybrid `X25519MLKEM768`. See [the guide](../post-quantum-cryptography/index.md) |
| `AppContext<D = Db>` and `PingDb` | Hold an explicit database pool type |
| [Deployment security checklist](../security-checklist/index.md) and [rotating keys](../key-rotation/index.md) | Read before going live |
