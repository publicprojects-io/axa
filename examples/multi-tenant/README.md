# Multi-tenant

A todo API that many tenants share, on Postgres, with Axa's `postgres-sqlx`, `paseto`,
`oidc`, `audit-log`, and `ratelimit` features. One table holds every tenant's rows,
writes commit a per-tenant hash-chained audit entry in the same transaction, and no
tenant can see or change another's.

## How a tenant is chosen

**From the caller's verified token, and nowhere else.** The auth service puts the
tenant in the token's `attrs`, as `"tenant": ["acme"]` (or an optional OIDC provider
maps a role claim into `tenant` via `MULTI_TENANT_OIDC_*` and
`Guard::with_verifier`, with the provider's keys fetched again in the background, every
five minutes or as its `max-age` says, so that a key it withdraws stops being accepted).
Axa's `axa::paseto::Tenant`
extractor reads it from what the guard verified and allowed, and a handler that
takes `Tenant` cannot run without one.

| The token | The answer |
|---|---|
| None, or not valid | `401` |
| Valid, with no `tenant`, more than one, or one that is not a tenant id | `403`, code `no_tenant` |
| Valid, with one tenant, for an action the policy refuses | `403` |
| Valid, with one tenant, allowed | The request runs in that tenant |

A tenant id is lower-case letters, digits, and hyphens, 1 to 63 characters, not starting
or ending with a hyphen, as a DNS label is. The table checks this too.

Never take the tenant from a header, a path, a subdomain, or a body that the caller
chooses: any caller could then name any tenant. A subdomain can say which tenant a
request means, but the token still has to say the caller belongs to it.

## Two fences

1. **Every query filters on the tenant.** Each row has a `tenant_id`, the primary key is
   `(tenant_id, id)`, and every `SELECT`, `UPDATE`, and `DELETE` says
   `WHERE tenant_id = $1`. Another tenant's todo is `404`, the same as a missing one, so
   ids leak nothing.
2. **Postgres row-level security** refuses another tenant's rows even to a query that
   forgets the filter. Each request runs in a transaction that sets `app.tenant` with
   `set_config('app.tenant', $1, true)`: bound, not formatted into the SQL, and ended
   with the transaction, so a pooled connection never carries a tenant into the next
   request. The policy is in [the migration](migrations/20261113120000_create_todos.sql).

Row-level security does not apply to a superuser or a role with `BYPASSRLS`, so connect
as a role that is neither. At boot, `axa::db::require_row_security` checks this, and that
`todos` has row-level security forced: production refuses to start without both, and
development warns.

```sql
CREATE ROLE todo_app LOGIN PASSWORD 'todo_app';
GRANT CREATE ON SCHEMA public TO todo_app;   -- to run the migration as this role
```

## Run it

```sh
podman-compose up -d postgres                       # from the repository root
podman-compose exec postgres psql -U axa -d axa_development \
  -c "CREATE ROLE todo_app LOGIN PASSWORD 'todo_app'" \
  -c "GRANT CREATE ON SCHEMA public TO todo_app"
cd examples/multi-tenant
export DB_URL=postgres://todo_app:todo_app@localhost:5432/axa_development
export PASETO_KEYS_FILE=./keys.json PASETO_ISSUER=authentication-service PASETO_AUDIENCE=multi-tenant
cargo run
```

`keys.json` is the auth service's public key set, a JSON document with a `keys` array of
Ed25519 keys. Every request to `/api/todos` needs a token from that service:

```sh
curl localhost:1241/api/todos -H "authorization: Bearer $TOKEN"
```

## Routes

| Method | Path | Needs | Answer |
|---|---|---|---|
| `GET` | `/api/todos` | Any verified caller | Up to 100 of the tenant's todos |
| `POST` | `/api/todos` | `access=write` | The new todo |
| `GET` | `/api/todos/{id}` | Any verified caller | The todo, or `404` |
| `PATCH` | `/api/todos/{id}` | `access=write` | The changed todo, or `404` |
| `DELETE` | `/api/todos/{id}` | `access=admin` | `200`, or `404` |

The "Needs" column is the default ABAC policy, which the guard applies before a handler
runs.

## A limit per tenant

Each tenant may make 600 reads and 600 writes a minute, from all its callers together,
so one tenant's burst never uses up another's. Past that, the answer is `429`, with
`Retry-After`. The limit is keyed by the tenant the guard verified, read with
`Tenant::from_extensions`, so it sits inside the guard:

```rust,ignore
Limiter::new(limit, minute).key(|request: &Request| {
    let tenant = Tenant::from_extensions(request.extensions()).ok()?;
    let class = if request.method().is_safe() { "read" } else { "write" };
    Some((tenant, class))
})
```

Each replica counts for itself, so with three replicas a tenant gets three times the
limit.

## What it does not do

- **Tenant administration.** Creating, suspending, and deleting tenants belongs to the
  service that issues tokens.
- **A schema or database per tenant.** One table with row-level security is simpler to
  migrate and to pool. A tenant that needs its own database is a deployment of its own.

## Test it

```sh
cargo test
```

The tests mint tokens with `axa_test::paseto::TestKeys`, a throwaway key, and check that
a caller with no tenant is refused before the database is asked.

`OPERATIONS`, in the tests, is the table above written as code: every method and path, and
who may call it. One test compares it with `routes().mounted()` both ways, so a route added
without a row fails, and so does a row whose route is gone. A second sends every operation
as a caller with no token, a reader, a writer, and an admin. Copy both into your own
service: they are what makes someone decide who may call a new route.

The test that one tenant never sees or changes another's rows needs Postgres, as a role
row-level security applies to:

```sh
AXA_TEST_DB_URL=postgres://todo_app:todo_app@localhost:5432/multi_tenant_test cargo test -- --ignored
```

It drops and recreates `todos` and `_sqlx_migrations`, so give it a database of its own.
