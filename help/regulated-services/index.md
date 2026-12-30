# Axa in regulated services

For a team that runs a service in a hospital, a clinic, a public body, or anywhere
else an assessor reads the design before it goes live. It says which controls Axa
gives a service, where each is specified and tested, and which stay with the service
and its operator.

Axa is a library. It holds no certificate, and using it makes no service compliant
with anything. A standard is met by an organisation, for a deployed system, with
evidence. What Axa can do is supply some of that evidence, and keep a service from a
set of mistakes that assessments keep finding. This page is not legal or regulatory
advice.

## How to use this page

1. Read [what Axa is evidence for](#what-axa-is-evidence-for), and decide how your
   quality system treats a third-party library.
2. Go through [the controls](#controls-by-theme) with your own control list beside
   it. Each row names requirement ids in the [specification](../../spec/index.md),
   and each id there names the tests that hold it.
3. Copy the rows of [the hazards](#hazards-axa-is-built-around) that apply into your
   hazard log or risk register, with the part that stays yours.
4. Work through the [deployment security checklist](../security-checklist/index.md)
   before real traffic.

## What Axa is evidence for

An assessor will ask how you know a library does what you rely on it to do. Standards
for health software call such a library software of unknown provenance, and ask for
its requirements, its verification, its known defects, and control of its version.
Axa is built so that each has an answer you can point to.

| Question | Where the answer is |
|---|---|
| What is it required to do? | [`spec/index.md`](../../spec/index.md): each behaviour is a numbered requirement, such as `ERR-1` or `HLT-11` |
| How is each requirement verified? | The same row names its tests. A test fails the build if a named test is missing from the tree |
| What is not verified? | [Verification gaps](../../spec/index.md#verification-gaps), stated in the specification |
| How well do the tests exercise the code? | A coverage floor and a mutation test of changed lines run in CI, with [fuzz targets](../../fuzz) for the parsers that take untrusted input. [CONTRIBUTING.md](../../CONTRIBUTING.md) says how to run each |
| What is it built from? | A CycloneDX bill of materials attached to each release from 0.26.1, made by [`bin/sbom`](../../bin/sbom) from `Cargo.lock`, with `cargo audit` and `cargo deny` for advisories, licences, and sources on every change. Advisories that are accepted are listed with a reason in [`deny.toml`](../../deny.toml) |
| What changed between versions? | [`CHANGELOG.md`](../../CHANGELOG.md), and an upgrading guide in [`help/`](..) for each minor version that breaks |
| How was a published version made? | From 0.27.0, by [`publish.yml`](../../.github/workflows/publish.yml) with crates.io trusted publishing, from a tag signed with a key in [`.github/allowed_signers`](../../.github/allowed_signers) on a commit CI passed, after the owner approves the run. [`bin/publish`](../../bin/publish) is the script. Up to 0.26.1, the owner ran it with a login, and tags were not signed |
| How are defects reported and fixed? | [`SECURITY.md`](../../SECURITY.md) |
| What language risks are excluded? | Unsafe code is forbidden in every crate, and library code may not panic on an `unwrap` or overflow silently: see [checked arithmetic](../../spec/rust-checked-arithmetic/index.md) |

Two limits matter to a quality system. Axa is before 1.0, so each minor version may
break, and fixes go into the newest minor only, with no backports. That is a decision,
not an oversight, so a security fix can mean a breaking upgrade: keep one rehearsed, and
see [Stability and support](../../ROADMAP.md#stability-and-support). And its evidence
covers Axa, not your service: your own requirements, tests, and hazard log are still
yours to write.

### Pinning a version

A validated system changes only on purpose. Pin Axa exactly, commit the lockfile, and
treat an upgrade as a change under your own change control:

```toml
axa = { version = "=0.33.0", features = ["postgres-sqlx", "queue"] }
```

Before an upgrade, read the changelog entry and the upgrading guide, whose first
lines say whether a service upgrades by changing the version alone. After it, run
your own tests, and `cargo audit`.

## Controls by theme

Each row says what Axa does, with the requirement ids to cite, and what stays with
the service. The last column names where the theme is usually asked about. It is
there to help you find the row, and is not a clause-by-clause mapping.

| Theme | What Axa does | What stays with you | Often asked under |
|---|---|---|---|
| **Fail closed** | In production a missing, invalid, or unsafe setting stops the service at boot, and never falls back to a development value (P-3, CFG-24) | Running production as a production environment, so the refusals apply | Secure configuration, change management |
| **Encryption in transit** | Production refuses a database URL that could cross a network in the clear, SMTP without TLS, and S3 over `http`. HSTS is on in production | Ending TLS in front of the service, since Axa serves plain HTTP. Certificates, and `rediss://` for Redis, which production does not refuse | Transmission security |
| **Who is calling** | Bearer tokens checked by `axa-paseto-auth` (including multi-verifier dispatch with `axa-oidc-auth` and remote/inline key rotation, PST-20, PST-21, OIDC-1 to OIDC-4) or `axa-keycloak-auth`, enforcement on unless turned off (PST-8), `WWW-Authenticate` on every `401`, sessions that are signed, `Secure`, and end a fixed time after sign-in (SES-2, SES-11) | Mounting a guard on every route that needs a caller. Axa authenticates nothing until you do. Issuing tokens, multi-factor sign-in, and account lifecycle belong to your identity provider | Authentication, access control |
| **What they may do** | The verified claims, a tenant taken only from the verified token (PST-14), and a guard for operator routes | Every decision about a record: role checks, patient or case relationships, break-glass. Axa does not know your records | Access control, least privilege |
| **Audit trail of refusals** | Each refused request writes one `auth_refused` line with the status, the action, and the client address, and never the token or email (AUD-1, AUD-2) | Shipping logs somewhere they cannot be changed, keeping them as long as your policy says, and reviewing them | Audit controls, monitoring |
| **Audit trail of acts** | A person's cancel or retry of a job, and every outcome of an outbox event, is appended with who, why, and when, in the same transaction as the change, and the database refuses to update or delete those rows (P-7, P-9, WRK-24 to WRK-27, OBX-23). For your own domain mutations, `axa-audit-log` appends hash-chained and optionally keyed-MAC entries in your transaction with append-only triggers and full or incremental witness checkpoint verification (ADL-1 to ADL-5) | Calling `AuditLog::append` in every mutation transaction you must account for, storing `MacKeyRing` keys outside the database, and publishing `ChainHead` witness checkpoints externally | Audit controls, integrity, accountability |
| **Personal data in logs and metrics** | Log lines and metrics carry the route template, never the path or query string (MID-10, PRM-2). Credential headers are marked sensitive (MID-22). Settings are printed redacted (CFG-17, CLI-8). An error's internal text is logged and never sent (P-4, ERR-1, ERR-24) | What your own code logs. Identifiers in a path are kept out of Axa's lines, and nothing stops a handler writing one. Wrap such values in `axa_tracing::Redacted` (TRC-1) | Data minimisation, confidentiality |
| **Keeping tenants apart** | A tenant from the verified token only, a transaction that sets it (and optionally assumes a restricted role with `SET LOCAL ROLE`, SQX-16, SOR-8, DSL-10, TOA-8) for Postgres row-level security, a boot check that the policies apply to that role (DB-9), a cache scoped to a tenant, and test helpers that prove another tenant gets `404`: see the [tenancy study](../../spec/tenancy/index.md) | Writing the policies, and using the tenant transaction for every query | Segregation, access control |
| **A write happens once** | `Idempotency-Key` runs a write once and replays the first answer, and a run that ended without an answer holds its key rather than running again (IDM-1, IDM-2) | Requiring a key on the routes where a duplicate does harm, and clients that send one | Integrity, clinical safety |
| **Work is not lost or repeated** | Jobs and outbox events are stored in your database, in your transaction. A job whose worker vanished is held for a person to review rather than run again, unless it was queued as safe to repeat (WRK-45) | Watching for jobs in review, and deciding each | Integrity, clinical safety, continuity |
| **Availability** | Three health probes, readiness that fails as shutdown begins (HLT-11), graceful shutdown, a timeout on each request, limits on body size before and after decompression (MID-29), `503` with `Retry-After` when the database is the trouble, and rate limits that replicas can share | Capacity, replicas, backups and tried restores, failover, and recovery objectives | Availability, contingency planning |
| **Erasure and retention** | Outbox payloads can be erased while the record that they existed stays (OBX-30), and can be encrypted at rest (OBX-34). Idempotency rows can be forgotten by key or caller. Finished jobs are deleted after `retention_days` | A retention schedule, erasing your own tables, and telling downstream systems. Erasure does not reach what a broker already has | Storage limitation, right to erasure |
| **Secrets** | Read from the environment or from a file named by `NAME_FILE`, never printed, and compared in constant time where they are checked | A secret store, a secret per environment, and [rotation](../key-rotation/index.md) | Key management |
| **Outbound requests** | `axa-http-client` refuses private and metadata addresses after DNS lookup and on every redirect. `axa-webhooks` signs and verifies with a time window | Using them for every URL a user can influence | Server-side request forgery, boundary protection |
| **Browser protections** | Security headers by default, a cross-site write guard, no `*` CORS origin in production, and `no-store` on answers that set a cookie | A content security policy that fits your pages | Web application security |
| **Supply chain** | Advisories, licences, and sources checked on every change, actions pinned to a commit and images to a digest, the whole history scanned for secrets, and new dependencies raised with the maintainer first (P-6) | The same checks, and a bill of materials, for your own service: the one for Axa says what Axa can bring, and yours says what you ship. The [service template](../../templates/service-template/README.md) starts with a `deny.toml` and CI that makes one | Supply chain risk, software bill of materials |
| **Cryptography** | TLS through `rustls` with `aws-lc-rs`, and an opt-in preference for post-quantum hybrid key exchange, with an [inventory](../post-quantum-cryptography/index.md) of where cryptography is used | A validated module, if you need one: Axa's default build is not a FIPS build. The guide says what that would take | Cryptographic protection |
| **Time** | Queue and schedule times are instants in UTC on the database's clock, so workers in different time zones agree | Synchronised clocks on your hosts, and showing local time to users | Audit, integrity |

## Hazards Axa is built around

Several requirements exist because of a specific way a service can do harm. Each row
is a starting point for a hazard log entry: the cause, the control Axa supplies, and
the risk that remains for the service to judge.

| Hazard | Control in Axa | What remains |
|---|---|---|
| A request is sent twice, by a retry or a double click, and an order or a message is made twice | The idempotency layer runs the write once and replays the first answer | Routes that do not require a key, and clients that send a new key on a retry |
| A worker dies part way through a job, the job runs again, and an action happens twice | A lost job waits in review for a named person, and their decision is recorded (WRK-45, WRK-24) | Nobody watches the review queue. A job wrongly marked safe to repeat |
| A record is saved and its event is never sent, or the event is sent and the record rolls back | The outbox writes the event in the record's transaction, and a relay sends it after commit, keeping every attempt | A consumer that cannot take a duplicate: delivery is at least once |
| An instance that is shutting down, or not yet migrated, is sent requests that then fail | Readiness answers `503` from the start of shutdown and while migrations are pending (HLT-11, HLT-12) | An orchestrator that does not ask readiness, or asks too rarely |
| An error message shows a caller a record, a query, or a path | Internal text is logged and never sent, and a problem quotes nothing the caller sent (P-4, ERR-1) | Text your handlers choose to put in a `400` |
| One tenant reads another's records | Row-level security set per transaction from the verified token, and a boot check that it can apply | A query run outside the tenant transaction, or by a role that bypasses the policies |
| A forged `X-Forwarded-For` gets past a limit, or puts a false address in the audit line | Forwarding headers are read only from proxies named in `TRUSTED_PROXIES` | A range set wider than your proxies |
| A development setting reaches production, such as a database without TLS or an open CORS origin | Production refuses it at boot (P-3) | Production not marked as production |
| A large or compressed body exhausts memory | Limits on wire and decoded bytes, and uploads spooled to disk within limits | Limits raised on a route without a reason |
| A person undoes a final outcome without trace | A helper never undoes a final outcome. Putting work back is a separate act, by a named person, kept as a record (P-8) | Changes made directly in the database by someone with the rights to |

## What Axa does not do

So that nobody assumes otherwise:

- It does not decide who may see a record. That is your authorization code.
- It does not audit reads and changes of your records, only its own acts.
- It does not encrypt your tables or your backups. It encrypts sessions in Postgres,
  and outbox payloads when asked.
- It does not end TLS for incoming requests.
- It is not a FIPS 140 validated build. [A FIPS 140 build](../fips-140/index.md) says
  what one would take, and which cryptography it would leave outside the module.
- It does not make backups, or test a restore.
- It does not collect consent, or classify data.
- It does not make an interface accessible: see below.
- It has not been assessed or certified by any regulator or notified body.

## Accessibility

Public bodies are usually held to the Web Content Accessibility Guidelines for what
people use. Axa is the server side, so most of this is your interface's work, and
Axa's part is to not get in its way:

- **Errors a client can present well.** Every error is a problem with a stable
  `code`, so an interface can show its own text in the user's language rather than
  an English string from a server.
- **Form errors beside their fields.** `extract::Form` and `FormContext` give a page
  each field's value and message (ERR-17, ERR-18), which is what a form needs to mark
  the field in error and describe it in text.
- **Escaped output.** The Tera and MiniJinja helpers escape every value in an HTML
  template unless the template says otherwise, and Maud escapes by construction.
- **Pages Axa serves itself.** The only one is the optional API documentation page
  from `axa-openapi-docs`. It names its language, has a main landmark, and tells a
  reader with scripts off where the document is. The viewer inside it is Swagger UI,
  a third-party component, so check it against your own standard before you publish
  it to the public, or serve the OpenAPI document alone.

The documentation in this repository is plain Markdown with described diagrams, so
that it reads in a screen reader and in translation.

## See also

- [Deployment security checklist](../security-checklist/index.md)
- [Rotating keys and credentials](../key-rotation/index.md)
- [Post-quantum cryptography](../post-quantum-cryptography/index.md)
- [The transactional outbox](../transactional-outbox/index.md), and
  [the outbox as a record](../proposals/outbox-as-a-record/index.md)
- [Background jobs and schedules](../background-jobs/index.md)
- [Idempotency keys](../idempotency-keys/index.md)
- [The tenancy study](../../spec/tenancy/index.md)
