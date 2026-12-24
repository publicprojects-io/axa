# Upgrading to Axa 0.29

This covers a service on 0.28. Most services upgrade by changing the version alone. It is a
minor version because a write that times out answers another status. The
[changelog](../../CHANGELOG.md) says what each change is for.

A service on 0.28 that runs `cargo update` gets the fixes in the subcrates, whose numbers
moved by a patch. What is in `axa` itself needs this version: the `504`, the settings that
are not UTF-8, and the TLS counts.

## What will not compile or build

| Change | What to do |
|---|---|
| `axa-test` 0.20 is the one for `axa` 0.29 | Set `axa-test = "0.20"` in `[dev-dependencies]` |

## What production now refuses at boot

| Refused | What to do |
|---|---|
| A number, flag, level, or name whose value is not UTF-8 (CFG-13). It counted as unset | Correct the value |

An `APP_ENV` that is not UTF-8 is now an unknown name, which is treated as production
(ENV-1).

## What changes at run time

| Change | What to do |
|---|---|
| A request that runs past its time limit is a `504` for `POST`, `PUT`, `PATCH`, `DELETE`, and any other method that may write (MID-9). It was a `408` | Change a client, a test, or an alert that looks for the `408`. The `code` is still `request_timeout`, for both |
| `migrate` and `revert` hold a lock on one connection more than the pool's, in the Diesel, SeaORM, and Toasty crates for Postgres and MySQL (DB-11) | Allow for it in the server's limit. One process migrates while the rest wait |
| Behind a pooler in transaction mode, such as PgBouncer, that lock cannot hold | Migrate over a direct connection, as the sqlx crates already need |
| `dangerously_recreate` drops views in every crate | Nothing, unless a test database kept one made by hand |
| An idempotency layer mounted inside `Router::nest` compares the whole path (IDM-3) | Nothing. A key taken before the upgrade and sent again after it is a `422`, and runs nothing, until it expires |
| A version negotiation layer mounted inside `nest("/api", ..)` now works (VER-2) | Expect a `406` where a client asks for a version you do not serve |

A `504` does not say the write failed, only that nobody waited for it. A client that sends it
again needs an [idempotency key](../idempotency-keys/index.md), as it did before.

## New, if you want it

`axa::tls::install_counting_provider` counts the TLS key exchanges by group, so a connection
that lost the post-quantum hybrid shows. See
[Post-quantum cryptography](../post-quantum-cryptography/index.md#count-what-your-connections-agree-on).
