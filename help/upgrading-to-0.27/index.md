# Upgrading to Axa 0.27

This covers a service on 0.26. Most services upgrade by changing the version alone.
The release is a minor one because two dependencies whose types are in Axa's API moved
to new major versions: `mssql` 4, behind the `mssql` feature, and
`authentication-verifier` 0.10, behind the `paseto` feature and in `axa-test`.

## What will not compile or build

| Change | What to do |
|---|---|
| `axa-test` 0.18 is the one for `axa` 0.27 | Set `axa-test = "0.18"` in `[dev-dependencies]` |
| `axa-mssql` 0.2 takes `mssql` 4, and `axa::mssql::Client` is its client | A service that names `mssql` itself moves to `mssql = "4"`. Its enums are now `#[non_exhaustive]`, so a `match` on one needs a `_` arm. Its `Manager` is no longer `UnwindSafe` or `RefUnwindSafe` |
| `axa-paseto-auth` 0.8 takes `authentication-verifier` 0.10, whose verifier and policy build a `Guard` | A service that names `authentication-verifier` itself moves to `"0.10"`. Token checks are unchanged |

## What changes at run time

| Change | What to do |
|---|---|
| `mssql` 4 lowers `Query::MAX_PARAMETERS` to 2098 | Split a statement that binds more parameters |
| `mssql` 4 counts `rows_affected()` only for statements that report a count | Check code that reads the count after a statement that reports none |
| `mssql` 4 refuses a malformed UTF-16 string instead of replacing the bad character | Expect an error where such data was read before |
| `mssql` 4 uses aws-lc-rs, so the `mssql` feature builds no `ring` (SRV-24) | Nothing, unless a build check expected `ring` there |
| `authentication-verifier` 0.10 prefers `X25519MLKEM768` when it fetches a key set | Nothing: an identity provider without it still gets a classical key exchange |

## What is new

| Addition | Use |
|---|---|
| `axa::cli::exit_code` (CLI-16) | Have `main` return `std::process::ExitCode` and call `axa::cli::exit_code(run().await)`, so a refused start prints `error: ` and the message as one line instead of Rust's debug form. The quick start and the service template now do this |
| Signed release tags | From `v0.27.0`, each tag is signed; [`SECURITY.md`](../../SECURITY.md) says how to check one |
