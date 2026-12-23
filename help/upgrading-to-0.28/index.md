# Upgrading to Axa 0.28

This covers a service on 0.27. It is a security release, and the
[changelog](../../CHANGELOG.md) says what each fix is for. Most services upgrade by
changing the version alone. It is a minor one because `axa_web_session::layer` returns a
different type.

A service on 0.27 that runs `cargo update` gets the fixes in the subcrates whose number
moved by a patch. The fixes in `axa` itself and in `axa-web-session` need this version.

## What will not compile or build

| Change | What to do |
|---|---|
| `axa-test` 0.19 is the one for `axa` 0.28 | Set `axa-test = "0.19"` in `[dev-dependencies]` |
| `axa_web_session::layer` answers a `Stack` of `SignInDeadline` and `SessionScope`, where the second was `SessionLayer` | Nothing, if the service passes it to `Router::layer`. Change the name where the service writes the type out |

## What production now refuses at boot

| Refused | What to do |
|---|---|
| A `DB_URL` without TLS that names any host off this machine, in its address, `host`, or `hostaddr`, or whose `sslmode` and `ssl-mode` disagree (CFG-24) | Name the one address meant, or demand TLS |
| `PGHOSTADDR` naming another machine, beside a local Postgres `DB_URL` without TLS (CFG-24) | Unset it, or demand TLS |
| S3 with `AWS_ALLOW_INVALID_CERTIFICATES` on (STO-2) | Give the store a certificate the service trusts |

A Keycloak URL holding a user or password is refused in every environment (KCK-24): take
them out of it.

## What needs doing in the database

The outbox's fix is in a trigger function (OBX-30). `Outbox::connect` replaces it at boot.
A service that uses `Outbox::connect_existing` adds a migration that runs
`axa_transactional_outbox::SETUP_STATEMENTS` again. Nothing at boot can tell that the old
function is still there, so do this in the same deployment.

## What changes at run time

| Change | What to do |
|---|---|
| Sessions kept in a database are read on every request, about three short queries for one with a session cookie (SES-14) | Allow for them in the size of the pool |
| A session whose row cannot be read, or a sign-out the database refuses, answers `503` with `Retry-After` (SES-15) | Expect it while the database is away, where a visitor was signed out before |
| Keycloak's discovery document and keys are fetched with no redirect followed (KCK-23) | Set the address the realm answers on |
| A PASETO with a blank subject is a `401` in `axa-keycloak-auth` (KCK-6) | Nothing, if every token has a subject |
| A refusal by an inner rate limiter keeps its own headers and `Verdict` (RAT-13) | Expect an audit of refusals to show ones it missed |
| `axa_mail::Error` shows a refusal's code, and not what the server said (MAIL-10) | Match `Error::Smtp` where the words are needed, and keep them out of the log |
| The error for an unreadable `NAME_FILE` names the variable, and not the path (CFG-29) | Look up the variable to see the path |

While replicas on 0.27 and 0.28 run together, those on 0.27 still keep sessions in memory.
Signing out takes effect everywhere once the last of them has stopped.
