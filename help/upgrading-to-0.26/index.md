# Upgrading to Axa 0.26

This covers a service on 0.25. Most changes are dependency floors and reliability fixes, alongside a major `toasty` upgrade on the Toasty crates and the first crates.io release of the SQLite database crates and features.

## What will not compile or build

| Change | What to do |
|---|---|
| `axa-test` 0.17 is the one for `axa` 0.26 | Set `axa-test = "0.17"` in `[dev-dependencies]` |
| `axa-postgres-toasty` and `axa-mysql-toasty` 0.4 upgrade `toasty` to `0.12` | Update Toasty code and schema/migration callers for `toasty` `0.12` (`Driver::generate_migration` was removed upstream) |
| `serde_json` `>= 1.0.157` and `sqlx` `>= 0.9.1` floors | Run `cargo update` so `serde_json` (`RUSTSEC-2026-0649`, `RUSTSEC-2026-0650`) and `sqlx` / `libsqlite3-sys` `0.40` (`RUSTSEC-2026-0459`) update cleanly |

## What changes at run time

| Change | What to do |
|---|---|
| `axa_schedule` gained `ended_at` for exhausted cron schedules (WRK-35, SQJ-2) | Run `SETUP_STATEMENTS` again for `axa_schedule`, or on SQLite `connect_existing` run `ADD_SCHEDULE_ENDED` once in a migration |
| `sqlx` `0.9.1` retries stale prepared statements (`0A000`) automatically outside transactions | Transactional stale plans still retire older pooled connections and return `503`; custom tests checking `0A000` must run inside a transaction (`SQX-11`, `SOR-7`) |
| Oversized compressed wire or decoded request bodies (`MID-29`, `WHK-5`) | Handlers receive full `413` RFC 9457 problem answers (`payload_too_large` / `webhook_body_too_large`) rather than bare status mutations |
| `axa-paseto-auth` `Guard::claims` refuses empty or whitespace-only `sub` (PST-3) | Tokens without a non-whitespace subject now fail with `401` |

## What is new

| Addition | Use |
|---|---|
| `sqlite-sqlx`, `sqlite-seaorm`, and `sqlite-diesel` on crates.io | Enable SQLite support directly from `axa`, or depend on `axa-sqlite-sqlx`, `axa-sqlite-seaorm`, or `axa-sqlite-diesel` `0.1.0` |
| `axa_request_rate_limit::shared::Store::connect_redis` and `post-quantum-cryptography` | Shared Redis rate limits install `aws-lc-rs` and inherit `axa`'s `post-quantum-cryptography` feature (`RAT-17`) |
| `axa_web_session::persist` | Preserve opt-in session state across `Session::renew()` (`SES-11`) |
| `axa::queue::warn_if_unserved_for<D>` | Warn when an `AppContext<D>` configures a queue without starting workers |
