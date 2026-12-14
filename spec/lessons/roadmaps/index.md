# What Axa middleware can learn from DHCW Roadmaps

14 December 2026 · [Plan](../../../plan.md#middleware-lessons-from-roadmaps-14-december-2026) · [Tasks T-144 to T-150](../../../tasks.md#middleware-lessons-from-roadmaps-14-december-2026)

**Start with what the operator can observe.** Axa already limits the methods that
appear in metrics. Give request spans and refusal warnings the same discipline.
Next, pin down when a request can reach the handler and where a failure can be seen.
A status code alone answers neither question.

This is advice against Axa `b68bb3e6`, version 0.26.1 with unreleased changes.
The [specification](../../index.md) governs behaviour. I read DHCW Roadmaps at
`f46e38c2`. Roadmaps paths below are relative to `apps/api/src/roadmaps_api/`
for implementation and `apps/api/tests/` for tests, unless given from the root.
The decisions are in `docs/adr/`, ADR-015 and ADR-017 through ADR-020.

## What the service needs

A Product Lead can save a draft that the public must never see. A separate public
deployment serves published snapshots from the same database. The editor uses a
same-origin session. The public reader has no sign-in routes, uses a separate database
role and lets other sites read its published response. A failed publish, a retry and
a stale read each have different consequences.

That split explains three engineering choices worth carrying over.

- **Make the route inventory testable.** Check which operations exist, who may call
  each one and what changed after the call. A new endpoint should make a missing test
  obvious.
- **Decide what may leave the service at each output.** A response, a warning, a
  span, process stderr and a stored replay can all carry different information about
  the same request.
- **Keep business decisions close to the data.** The service checks current access
  and owns the transaction. An HTTP layer cannot decide which snapshot is public or
  whether a retry may see a one-time credential.

## What I reproduced in Axa

I ran a temporary Rust binary offline against the local Axa crate with default features.
It used `middleware::apply`, an in-memory Axum router and `ServiceExt::oneshot`.
The body limit was 1,000 bytes, compression and timeouts were off and the process used
a formatting subscriber and the default panic hook. All inputs were synthetic.

| Request and handler | Observed result | What to decide |
|---|---|---|
| `DEMOA /things/1` then `DEMOB /things/2` on one `any` route returning plain-text 400 | Both spans used `/things/{id}`. Each method appeared verbatim in its span and in a separate warning. | Group unknown methods before logging and before counting distinct warnings. |
| POST with `Content-Length: 1001` and 1,001 bytes to a handler taking no body | The handler's 200 reached the caller. | State whether the limit governs reads or admission to the handler. |
| A GET carrying a synthetic Authorization header, returning 200 with no cookie or cache directive | No `Cache-Control` header was added. | Give private reads an explicit service policy. The request header alone establishes no authentication in this test. |
| A handler panicking with a distinctive marker | The response was 500. The tracing event said `handler_panicked`. The marker appeared separately on stderr. | Describe the scope of the logging guarantee and test both streams. |

These observations cover the router and the local process. They say nothing about
network framing, a deployed proxy, a log collector or a database. The Roadmaps
comparisons below come from its source and tests.

## 1. Give logs a finite vocabulary for methods

Roadmaps' `access_log.py` maps unknown methods to `_OTHER` and uses a route template
or `unmatched`. `middleware.py` uses that name for the access line and the span.
`test_logs.py` covers mounted apps, unknown methods and routing failures. The tests
also protect a dependency on how FastAPI records the chosen route.

Axa's [request span and refusal handling](../../../src/middleware.rs) already use
`MatchedPath`. Both branches of `request_span` display the original method.
`shape_refusals` also passes it to `first_replacement`, whose set stops at 1,024
entries. Distinct spellings can consume distinct entries for one route and status.
The set is bounded. The vocabulary used to fill it is open.

**T-144.** Use one private display function in the root crate for both places.
Keep the nine standard methods and call the rest `_OTHER`. Leave the request intact
for routing, policy and idempotency. Preserve the existing metric labels in
[OpenTelemetry](../../../crates/axa-opentelemetry/src/lib.rs) (`_OTHER`, OTL-6)
and [Prometheus](../../../crates/axa-prometheus-metrics/src/lib.rs) (`other`, PRM-2).
OpenTelemetry recognises nine methods. Prometheus recognises seven and groups
TRACE and CONNECT with other methods. Document that distinction for operators.
A shared crate would add a dependency for a small match. Record the impact on
consumers using custom verbs before changing MID-10 and ERR-22.

## 2. Count handler calls as well as bytes

Roadmaps' `test_middleware.py` records the status, route name and handler call count.
At a non-reading endpoint a declared oversize body produces 413 **after one call**.
An undeclared stream stays unread and the handler's 200 stands. A client seeing the
first response cannot infer that the write was prevented.

Axa's `LimitedLater::poll_frame` binds the limit on first read. This lets a route
change the limit before consumption. `limit_wire_body` wraps encoded requests before
decompression and `limit_decoded_body` bounds decoded bytes. MID-7's short wording
is broader than the behaviour observed for an unread body.

**T-145.** Characterise the current contract with a counter and a body that records
polls. Include exact and over-limit reads, a larger route limit, an unread stream and
a declared oversize request. Preserve MID-29's two byte limits. For a service that
must refuse before a write, validate the required input before committing. A new
global length check could wrongly reject a route with a larger allowance. Replacing
a success after commit with a 413 could invite a duplicate write. Decide admission
separately if a consumer requires it.

## 3. Check what the process emits

Roadmaps' `logs.py` restricts fields and `test_server.py` checks both streams from a
real server. Axa's [request logging test](../../../tests/request_logging.rs)
inspects a tracing writer. The comment on `panicked` describes the separate stderr
output. Both the test and the observed marker are consistent with that code.

**T-146.** Specify MID-6 in terms of the problem response and Axa's own event.
Use a subprocess like [the logger test](../../../tests/logger_init.rs) to distinguish
these outputs from the process panic hook. Give operators a check for their actual
collector. Keep panic messages free of request values. Installing a process-wide
hook inside a reusable router would affect unrelated tasks and libraries.

## 4. Turn the route list into tests of access

Roadmaps' `authz/routing.py` checks the effective routes at startup. Its independent
`CALL_SPECS` table in `integration/test_authorisation.py` detects missing, stale and
weakened policies. The same cases drive role and tenant tests, including a check of
database state after refusal. This catches a handler that writes and then returns 404.

**T-147.** Start in [the multi-tenant example](../../../examples/multi-tenant/src/main.rs).
It already tests cross-tenant access and a query without a tenant filter. Compare a
reviewed table with [`routes().mounted()`](../../../src/routes.rs) in both directions
(RTE-7 and RTE-8). Include health routes, account for implicit HEAD beside GET and
review any `ANY` entry. A census covers the declarations it sees. Exercise the
assembled router too, since layers and routes added later can change access.

Use the same table for anonymous, read, write and admin calls. For a foreign todo,
compare the owner's actual values before and after PATCH and DELETE. A final GET
returning 200 proves existence alone. [`assert_hidden`](../../../crates/axa-test/src/isolation.rs)
(TST-3) can check visibility where its probes fit. Keep role expectations and SQL
in the example. There is no need for a policy language in Axa.

## 5. Make the private and public responses explicit

Roadmaps' `RequestContext.tier` chooses headers by endpoint identity and status.
`test_editor_files.py`, `test_public_mode.py` and `test_headers.py` cover fallbacks.
A published 200 can be cached for five minutes. A public 404 or 5xx stays readable
cross-origin with `no-store`. Editor API responses use `no-store` and omit CORS.
The five minutes are a product decision about how long an old publication may remain.

**T-148.** Show two explicit Axum route groups. Put private cache policy where it
covers guard refusals and where [automatic tagging](../../../src/conditional.rs)
can see it before compression. Test errors produced farther outside separately.
MID-21 supplies `no-store` for a response setting a cookie without its own cache
policy. MID-22 marks credential headers sensitive. A private GET that sets no cookie
still needs its own directive. Preserve the [existing conditional tests](../../../tests/conditional.rs)
for a handler's own ETag, a refusal with a matching tag and a bodyless 304.

The browser rules differ too. Roadmaps' `authz/guards.py` requires same-origin
evidence for writes, checks both headers when present and requires JSON for declared
bodies. Axa deliberately admits requests without browser headers, accepts
`same-site` and `none` and has explicit exceptions (MID-23 through MID-28).
A session service can add its stricter guard inside `apply` before extraction.
Keep its canonical origin, host allow-list and media choices in the service. In
particular, making a public GET readable must not grant write access to the editor.

## 6. Separate retrying a write from replaying its bytes

Roadmaps' `services/invitations.py` stores a token hash. An authorised retry finds the
existing invitation and returns its current state with no raw token.
`integration/test_invitations.py` covers replay after change and purge.

Axa's [idempotency layer](../../../crates/axa-idempotency-key/src/lib.rs) stores
eligible successful responses. Omitting `Set-Cookie` from `KEPT_HEADERS` still leaves
a token in a JSON body eligible for replay. HTTP `no-store` does not select which
operations this layer covers. The [existing guide](../../../help/idempotency-keys/index.md)
already recommends excluding token responses.

**T-149.** Show a positive list of replayable operations with `only` (IDM-28).
Keep guards outside replay (IDM-7). For one-time issuance the service must still
deduplicate the operation, recheck access and commit its record with the outcome.
Exclusion alone would allow a second issue. A generic response filter cannot
reconstruct current state or decide what the caller may see now.

## 7. Bound the work of explaining an error

Roadmaps limits input collections and unknown fields in `wire.py`, then limits a 422
to 25 entries and 128 characters per string location segment in `errors.py`.
`test_errors.py` exercises both boundaries. The editor's
`apps/editor/src/infrastructure/roadmaps-api/api-error.ts` maps known codes
exhaustively and falls back by status.

**T-150.** Axa already limits the keys in a deserialisation pointer (ERR-15).
[`Problems::field`](../../../src/error.rs) instead collects each error a service
adds (ERR-19). Show a service stopping collection after its own budget, using fixed
details and safe field names. Check the encoded response size and leave the RFC 9457
shape intact. A universal 25-error limit would change existing clients' results.

## Where to stop

Keep Roadmaps' roles, issuer choices, publication rules and database grants in
the service. For example, `services/readiness.py` checks the expected role for each
deployment. Axa already offers [readiness checks](../../../src/health.rs),
migration checks and [a production row security check](../../../src/db.rs) (DB-9).
A service can supply its own role check if a successful ping is insufficient.

Roadmaps is evidence of a design need in a Python service. It supplies no second
Axa consumer. Under P-1, P-2 and P-6, start with tests and examples, record the
case for a behaviour change and raise any new dependency first. None of these
recommendations requires a new crate.
