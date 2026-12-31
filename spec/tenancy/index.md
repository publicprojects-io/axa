# Multi-tenancy

The 13 November 2026 study identified eleven capabilities for services that share
infrastructure between tenants. TN-1 to TN-11 shipped in Axa 0.13 and 0.14.
The entries below give the requirement IDs and the implementation chosen for each.
See [tasks T-43 to T-53](../../tasks.md#multi-tenancy) and the
[multi-tenant example](../../examples/multi-tenant/README.md).

## Why it has a safety case

The worst failure a shared service has is one tenant reading or changing another's data.
It is the first risk in the OWASP API Security Top 10, as broken object-level
authorization, and it is the kind of failure a hazard log or a security review names. So
the parts that keep tenants apart pass P-2 on one consumer with that safety case. Parts
that only make tenancy more convenient wait for two.

## Axa at the time of the study

From Axa's own code, at the commit this page was written on:

| Part | What it does for tenants today |
|---|---|
| `axa-paseto-auth` | A verified token's `attrs` can carry a tenant, as `"tenant": ["acme"]`, and the ABAC policy can match on it. Nothing reads it as a tenant, so each service writes its own extractor. |
| `axa-keycloak-auth` | The same `attrs` map, from Keycloak's claims. |
| `axa-request-rate-limit` | `by_key` counts by any key a service returns, so a limit per tenant is possible. There is no example. |
| `axa-idempotency-key` | Keys are scoped by the text a service returns for a request. Its documentation already says a service with tenants should return a text naming both. |
| `axa-cursor-pagination` | A cursor is signed over its position, the path, and the filters. The tenant is not among them unless a service makes it a filter. |
| `axa-redis-cache` | One prefix per cache, usually the service name. Nothing stops a key from one tenant being read for another. |
| Job queues and outbox | No tenant on a job or an event. A job that should run in a tenant has to carry it in its arguments. |
| Logging | The request span holds the method, route, and request id. No caller or tenant. |
| Database crates | A connection runs as whatever role `DB_URL` names. Nothing checks whether row-level security can apply to it. |

## What others do

- **Rails, `acts_as_tenant`**: a current tenant set per request, a default scope on each
  tenant model, and an ActiveJob extension that saves the tenant into a job and restores
  it when the job runs. Scoping every query by default is convenient, and it is the kind
  of database abstraction Axa does not add. Carrying the tenant into jobs is the part
  worth taking.
- **Loco, `TenantEntity`**: SeaORM-only scoping that a developer calls, studied in
  [the Loco page](../compare/loco/index.md). It was left out there because it covers one
  of Axa's four database libraries, and a scope a developer must remember is weaker than
  one the database enforces.
- **Laravel, Tenancy for Laravel**: tenants found from the domain or subdomain, and mostly
  a database per tenant, switched per request. A domain can say which tenant a request
  means, but it says nothing about whether the caller belongs to it.
- **Windmill**: Postgres row-level security, with the tenant set per transaction, studied
  in [the Windmill page](../compare/windmill/index.md) as `begin_with`.
- **Postgres row-level security in practice**: the reports agree on four traps. A plain
  `SET` lasts for the session, so through a pool it leaks into the next request, and
  `set_config(name, value, true)` or `SET LOCAL` lasts only for the transaction. A table's
  owner skips its policies unless the table has `FORCE ROW LEVEL SECURITY`. A superuser or
  a role with `BYPASSRLS` skips them always. A pooler in statement mode can run one
  transaction's statements on different connections.
- **AWS, SaaS tenant isolation and the SaaS lens**: isolation is judged resource by
  resource, the tenant comes from the caller's identity, and each tenant gets its own
  throttle, so one tenant cannot use up a shared limit, the "noisy neighbour".

## What Axa could add

| Id | Capability | Why | Effort | Case |
|---|---|---|---|---|
| TN-1 | A `Tenant` extractor in both auth crates, from the verified token only | Every service writes this, and the mistakes are taking it from a header or accepting a token with two tenants | S | Safety |
| TN-2 | A tenant transaction in the Postgres crates: `begin_with(pool, &[("app.tenant", id)])` | Row-level security needs the setting per transaction, bound, on the same connection as the queries | S | Safety |
| TN-3 | A boot check that row-level security can apply: production refuses a role that is a superuser or has `BYPASSRLS`, and names any listed table without `FORCE ROW LEVEL SECURITY` | The policy silently does nothing otherwise, and tests run as a superuser pass anyway | S | Safety |
| TN-4 | Isolation helpers in `axa-test`: tokens minted with given `attrs`, and a check that a route answers `404` for another tenant's id | A cross-tenant test is the one that proves the fences, and each service writes it from nothing | M | Safety |
| TN-5 | A tenant on a job: an optional `tenant` column on the job queues, set at enqueue and handed to the worker | A job runs outside any request, so the tenant is lost unless the queue carries it | M | Two consumers |
| TN-6 | A cache scoped to a tenant: `cache.for_tenant(&tenant)`, putting the tenant in every key | One tenant's cached answer served to another is a leak, and a prefix written by hand is easy to forget | S | Safety |
| TN-7 | A limit per tenant, documented and tested, with `by_key` on `(tenant, class)` beside the limit per client | The noisy neighbour, without a new crate | S | Two consumers |
| TN-8 | A cursor bound to a context, such as the tenant, inside its signature | A cursor from one tenant is then refused in another, even where the queries forget | S | Two consumers |
| TN-9 | A tenant field on the request span, opt-in, never a metrics label | Logs filtered by tenant help operators. A tenant label on metrics grows without bound | S | Two consumers |
| TN-10 | A tenant on an outbox event, for routing and ordering per tenant | Consumers downstream often split by tenant | M | Two consumers |
| TN-11 | A suspended tenant refused with `403`, code `tenant_suspended`, from a check the service passes in | Suspension belongs to the service that issues tokens, but tokens live for minutes | S | Two consumers |

**TN-1, the tenant from the token.** Done in 0.13.0, as T-43: PST-13 to PST-15 and
KCK-14 and KCK-15. `Tenant` reads the `Allowed` the guard left, so it
exists only after the policy allowed the request. It takes exactly one value of a named
attribute, `tenant` unless the guard's config names another, and refuses a value that
is not a tenant id: lower-case letters, digits, and hyphens, 1 to 63 characters, not
starting or ending with a hyphen, as a DNS label is. No token is `401`, and a token with no tenant, two tenants, or a bad one is
`403`, code `no_tenant`. There is no way to take a tenant from a header, a path, or a
host, as P-10 asks: a service that routes by subdomain compares the host's tenant with
the token's and refuses a mismatch.

**TN-2, the tenant transaction.** Done in 0.13.0 in all four Postgres crates, as T-44:
`begin_with` in sqlx (SQX-8, SQX-9), SeaORM (SOR-5), and Toasty (TOA-4), and `set_local`
in Diesel (DSL-6), called inside the service's own transaction, as Diesel's are closures.
Each refuses any name that is not a custom dotted setting, so it cannot set `role` or
`search_path`. In `axa-postgres-sqlx`, a function that opens a
transaction and runs `SELECT set_config($1, $2, true)` for each pair, so each value is
bound and lasts until the transaction ends. In 0.33.0 (T-216), all four Postgres crates
added `begin_with_role` (`set_local_with_role` in Diesel: SQX-16, SOR-8, DSL-10, TOA-8)
for services whose pool connects as an owner/migrator role and drops privileges per
transaction via `SET LOCAL ROLE` before binding `set_config($1, $2, true)`. The policies stay in the service's own
migrations, so this adds no query layer. SeaORM and Diesel follow with the same shape.
MySQL and SQLite have no row-level security, so their crates have no TN-2 or TN-3, and a
service on either keeps the first fence only: the tenant in every query.

**TN-3, the boot check.** Done in 0.13.0 with any Postgres database feature, as T-45:
`axa::db::require_row_security`, DB-9, over each crate's `row_security`. `SELECT rolsuper OR rolbypassrls FROM pg_roles WHERE rolname =
current_user`, and `relforcerowsecurity` from `pg_class` for each table the service names.
In 0.33.0 (T-216), `axa::db::require_row_security_for_role` and each crate's
`row_security_for_role` added the same check for a target role assumed per transaction
with `begin_with_role`, verifying that the pool's role may `SET ROLE` to it, `pg_has_role(current_user, role, 'SET')`
from Postgres 16, where a member may lack that right, and `'MEMBER'` before, as well as
`!rolsuper && !rolbypassrls` and `relforcerowsecurity`.
Production refuses to boot when either fails. Development warns, so that a local
superuser still works, but `axa-test` can run the isolation tests as a role the policies
apply to.

**TN-4, isolation tests.** Done in 0.13.0, as T-46: `axa_test::isolation`, TST-3, and
`axa_test::paseto::TestKeys`, TST-4. For `axa-paseto-auth`, a test key and a `token(attrs)` that the
guard accepts, as `examples/multi-tenant` writes by hand. Then a helper that, given a
route that creates a resource and the routes that read, change, and delete it, runs them
as a second tenant and expects `404` from each.

**TN-6, the tenant's cache.** Done in 0.13.0, as T-47: `Cache::for_tenant`, RDS-8 and
RDS-9. Keys are `prefix#tenant:key`, and an unscoped key is `prefix:key`, so the
character after the prefix keeps them apart whatever a key holds, and a tenant id holds
no `:`, so no tenant's key is another's. A cache with no prefix is refused a tenant, as
the separation would not hold.

**TN-7, a limit per tenant.** Done in 0.14.0, as T-49: RAT-16, with
`Tenant::from_extensions` in both auth crates (PST-16, KCK-16) for the key, and
`examples/multi-tenant` limiting each tenant's reads and writes apart. The layer sits
inside the guard, where the tenant is known. Each replica counts for itself.

**TN-9, the tenant in logs.** Done in 0.14.0, as T-51: MID-30, PST-17, and KCK-17.
`HTTP_LOG_TENANT` gives the request span an empty `tenant` field, made before the guard
runs, and the guard records the tenant it verified into it. A tenant is never a metrics
label.

**TN-11, a suspended tenant.** Done in 0.14.0, as T-53: PST-18 and KCK-18.
`refuse_suspended` takes a `SuspendedCheck`, a function the service passes in, as
suspension belongs to the issuer. It runs on every request, so it answers from memory.

**TN-8, a cursor bound to the tenant.** Done in 0.14.0, as T-50: PAG-15,
`CursorPage::new_in`. The context goes into the hash the cursor is signed over, after a
byte no query part can hold and its length, so no context reads as another.

**TN-10, the outbox.** Done in 0.14.0, as T-52: OBX-40 and OBX-41. A `tenant` column on
the events and on what is owed, a line per tenant, topic, and key, and a second
fingerprint that covers the tenant and is the first, byte for byte, without one.

**TN-5, jobs.** Done in 0.14.0, as T-48: WRK-29, WRK-30, JOB-5, and MYQ-6, in all three
job queues. `BackgroundWorker::perform_later_for(ctx, tenant, args)`, a nullable `tenant`
column checked as a tenant id, and the tenant handed to the worker's `perform_for`
beside the arguments, so that the worker opens its own tenant transaction. It is
`_for`, not `_in`, as `perform_in` already means a delay. A handler that takes no tenant
fails a tenant's job rather than run it with none. Claiming stays fair across jobs, not
tenants. Fair claiming per tenant is a further step, once a service shows one tenant
starving the rest.

## What not to add

- **A tenant from a header, path, subdomain, or body alone.** Any caller can name any
  tenant. This is what `examples/multi-tenant` did before it was rewritten.
- **Scoping every query by default.** It is a database abstraction, which Axa does not
  add, and it hides the filter that a reviewer needs to see.
- **A schema or database per tenant, made at run time.** Creating schemas from request
  data is a door for injection and exhaustion, migrations must then run once per tenant,
  and pools multiply. A tenant that needs its own database is a deployment of its own.
- **A tenant label on metrics.** Every new tenant is a new series.
- **Tenant administration**, such as creating and suspending tenants. It belongs to the
  service that issues tokens.

## Open questions

- Keycloak 26+ can emit an `organization` claim (object keyed by org alias or array of
  org aliases depending on mapper configuration). Because role and claim shapes vary by
  realm, `axa-oidc-auth` and `axa-keycloak-auth` already allow mapping role names into
  `attrs["tenant"]`; supporting structured `organization` claims directly without
  weakening PST-13's single-tenant invariant is tracked in [T-228](../../tasks.md).
- A transaction-breaking connection pooler in statement mode (`pool_mode = statement` in
  PgBouncer) runs `SET LOCAL` / `set_config(..., true)` and subsequent queries on
  different backend connections or aborts multi-statement transactions. Detecting this at
  boot in `row_security` / `row_security_for_role` by verifying that a transaction-local
  canary GUC survives a second round-trip inside one `BEGIN ... ROLLBACK` block is
  tracked in [T-222](../../tasks.md).

## Sources

- [OWASP API Security Top 10, API1: broken object-level authorization](https://api-security.owasp.org/editions/2023/en/0xa1-broken-object-level-authorization)
- [acts_as_tenant](https://rdoc.info/gems/acts_as_tenant)
- [Tenancy for Laravel](https://tenancyforlaravel.com/)
- [AWS, SaaS tenant isolation strategies](https://docs.aws.amazon.com/whitepapers/latest/saas-tenant-isolation-strategies/saas-tenant-isolation-strategies.html)
- [AWS Well-Architected SaaS lens, PERF 1](https://wa.aws.amazon.com/saas.question.PERF_1.en.html)
- [Common Postgres row-level security footguns](https://www.bytebase.com/blog/postgres-row-level-security-footguns.md)
- [Postgres RLS multi-tenancy: two traps that silently disable your policies](https://dev.to/wenceslaudev/postgres-rls-multi-tenancy-two-traps-that-silently-disable-your-policies-5gn8)
- [PostgreSQL documentation, row security policies](https://www.postgresql.org/docs/current/ddl-rowsecurity.html)
