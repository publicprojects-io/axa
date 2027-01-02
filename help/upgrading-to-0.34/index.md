# Upgrading to Axa 0.34

Set `axa = "0.34"` and, for request tests, `axa-test = "0.25"`, then run
`cargo update`. The release holds security fixes, so upgrade soon. Services
upgrading from before 0.32 should first follow the guides up to
[0.32](../upgrading-to-0.32/index.md).

No code needs to change to compile. Check the behaviour below before you deploy.

## ID and logout tokens (0.34.1)

This applies to services that use OIDC. Until `axa-oidc-auth` 0.1.2, which `axa` 0.34.1
requires, `OidcVerifier` accepted an ID token as an access token when a configured
audience was the id of the client that signs users in, and a back-channel logout token
too when verified email was not required.

- Set `{PREFIX}_OIDC_AUDIENCES` to a name only your API has, and have the provider add
  it to access tokens only. In Keycloak, give the login client an audience mapper for
  it, with "Add to access token" on and "Add to ID token" off. Not every provider marks
  its ID tokens, so the fix does not replace this.
- A client that sends an ID token as its credential now gets `401`. Change it to send
  the access token. With Keycloak's defaults, an access token does not name the login
  client in `aud`, so such a setup needs the audience mapper first.
- Amazon Cognito access tokens normally carry no `aud`, which `OidcVerifier` requires.
  A service that accepted Cognito ID tokens needs access tokens that carry one.

## Audit log

- With a MAC key ring, every row needs a MAC that the ring can check. Keep in the
  ring every key that has signed a row, or verification fails.
- For a log that held rows before it had a key, say where MACs begin with
  `AuditLog::with_macs_required_from`.
- `AuditLog::setup` needs to own the table, so that it can refuse `TRUNCATE` and
  keep its guards on in replica mode. Run it as the role that migrates.

## Authentication

- `axa-oidc-auth`: call `OidcVerifier::spawn_refresh`, so that a key the provider
  withdraws stops being accepted. `discover` and `ready` now fail on a key set
  with no usable key.
- `axa-paseto-auth` and `axa-keycloak-auth`: a `POST` is destructive when its
  path ends in a destructive suffix, whether written plainly or percent-encoded.
  A caller that relied on encoding it now needs the destructive permission.

## Database roles

From Postgres 16, `row_security_for_role` also needs the right to `SET ROLE`.
A membership granted `WITH SET FALSE` now fails at boot. Both row-security
checks also refuse a pooler in statement mode.

## Shutdown, metrics and jobs

- Shutdown waits for upgraded connections, such as WebSockets, up to
  `SHUTDOWN_TIMEOUT_SECONDS`, and `serve_until` waits as long as the socket is
  open. Close them when `Shutdown` begins.
- The count of open connections includes upgraded ones, so it reads higher.
- Postgres and SQLite queues claim a job in a transaction, which adds round
  trips to each poll.

## Sessions

A sign-out or a second sign-in leaves a marker row for the identifier it ended,
which `SessionStore::count` includes. A marker lasts a day longer than the longest a session may live.

## Storage, SQL Server and diagnostics

- On the local store, a key that names no object is now missing: `head` and
  `get` return `None`, and `delete` succeeds.
- `axa::mssql`'s `dangerously_recreate` also drops schema-bound objects,
  security policies and dependent constraints, including a security policy in
  another schema that targets one of the dropped tables.
- Redaction and `Debug` output hide more of a connection string or endpoint.
