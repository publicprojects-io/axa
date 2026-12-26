# Deployment security checklist

What to check before a service built on Axa takes real traffic. Axa refuses some
mistakes in production; the rest are the service's to get right. This list is not a
claim that a service passing it is secure. A service that an assessor will read, in a
hospital or a public body, should read [Axa in regulated services](../regulated-services/index.md)
too.

## What production refuses by itself

These hold only in a production-like environment, so first check that production
runs as one.

- A `DB_URL` that could cross a network without TLS, unless `DB_ALLOW_INSECURE` says
  otherwise.
- `*` as a CORS origin.
- A setting that is set but invalid.
- SMTP in the clear or with opportunistic TLS, and the file and memory mail transports.
- The memory file store, and S3 over plain `http` or with its certificate unchecked.
- A Keycloak URL that is not `https`, or that holds a user or password.

## Transport

- [ ] Axa's server speaks plain HTTP. TLS is ended by a proxy or load balancer in
      front, and nothing else can reach the service's port.
- [ ] `DB_URL` checks the server's certificate: `sslmode=verify-full` on Postgres,
      `ssl-mode=VERIFY_IDENTITY` on MySQL. `require` is accepted, and encrypts
      without checking who answers. `postgres-toasty` needs `sslrootcert` beside
      `verify-full`: the authority's file, or `system` for this machine's own list.
- [ ] `DB_ALLOW_INSECURE` is unset.
- [ ] Redis is reached with `rediss://` across any network. Production does not
      refuse `redis://`.
- [ ] HSTS is on (it is by default in production), once every host it covers serves
      HTTPS.
- [ ] If post-quantum key exchange matters to you, read
      [what it reaches](../post-quantum-cryptography/index.md): SQL Server below
      `Encrypt=strict` is not covered.

## Proxies and clients

- [ ] `TRUSTED_PROXIES` names your proxies and nothing wider. Unset, `X-Forwarded-For`
      is ignored, and every client behind a proxy looks like the proxy.
- [ ] `CORS_ALLOWED_ORIGINS` lists only origins you run.
- [ ] Each entry in `Http::cross_site_paths` authenticates its caller some other way,
      such as a webhook signature.

## Who may call what

- [ ] Every route that needs a caller has a guard. Axa authenticates nothing until the
      service mounts one, and every public prefix is meant to be public.
- [ ] Authentication enforcement is on.
- [ ] `/metrics.prom` and the health routes are on `INTERNAL_PORT`, not reachable by
      the public.
- [ ] Operator routes are wrapped with `protect`.
- [ ] Rate limits are mounted where needed, such as sign-in. With several replicas,
      use the shared limiter, and choose what happens when its store is down.
- [ ] A browser app uses `SessionOptions::production`, never `development`.

## What may be kept, and by whom

Axa marks an answer that sets a cookie `no-store`. It cannot tell that any other answer is
private: one to a request that only carried a cookie or a token has no `cache-control`
unless the service sets it.

- [ ] Every route that needs a caller answers `no-store`, its guard's refusals included.
- [ ] Only a route whose answer is the same for everyone says `public`, and only on a `200`.
- [ ] That is decided by the group a route is declared in, never by matching its path.
- [ ] Routes that a session cookie opens refuse a write that does not say it comes from your
      own pages. The standard stack refuses a write another site sent, and lets through one
      that says nothing, because an API client says nothing.

This service does all four. Its pages are on `https://clinic.example`, and the two
`needs_` functions stand in for your own session layer and token guard:

```rust
use axa::{conditional, error::ErrorDetail, format, prelude::Response};
use axum::{
    Router,
    extract::{Path, Request},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{Next, from_fn},
    response::IntoResponse,
    routing::{get, post},
};

/// Where this service's own pages are served from.
const OUR_ORIGIN: &str = "https://clinic.example";

/// For every route that needs a caller: nothing may keep the answer, a refusal
/// included. `no-store` also turns off compression and the generated `ETag`.
async fn private_answers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// For routes whose answer is the same for everyone. Only a `200` may be kept: a
/// shared cache holding a `404` would hide the page once it is published.
async fn public_answers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let caching = if response.status() == StatusCode::OK {
        "public, max-age=60"
    } else {
        "no-store"
    };
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static(caching));
    response
}

/// For routes a session cookie opens: a write must say it comes from our own pages.
/// Axa's own guard lets through a write with no browser headers, which an API client
/// needs and a browser holding our cookie never sends.
async fn only_from_our_pages(request: Request, next: Next) -> Response {
    if request.method().is_safe() || is_from_our_pages(request.headers()) {
        return next.run(request).await;
    }
    let detail = ErrorDetail::with_reason("not_from_our_pages");
    axa::Error::CustomError(StatusCode::FORBIDDEN, detail).into_response()
}

/// Whether there is one `origin`, ours, and no `sec-fetch-site` that disagrees.
fn is_from_our_pages(headers: &HeaderMap) -> bool {
    let one = |name: &str, wanted: &str| {
        let mut values = headers.get_all(name).iter();
        let first = values.next()?;
        Some(first == wanted && values.next().is_none())
    };
    one("origin", OUR_ORIGIN) == Some(true) && one("sec-fetch-site", "same-origin") != Some(false)
}

/// Stands in for your session layer.
async fn needs_session(request: Request, next: Next) -> Response {
    if request.headers().contains_key(header::COOKIE) {
        return next.run(request).await;
    }
    StatusCode::UNAUTHORIZED.into_response()
}

/// Stands in for your bearer-token guard.
async fn needs_token(request: Request, next: Next) -> Response {
    if request.headers().contains_key(header::AUTHORIZATION) {
        return next.run(request).await;
    }
    StatusCode::UNAUTHORIZED.into_response()
}

async fn record() -> axa::Result<Response> {
    format::json(["a private answer, long enough that compression would take it"])
}

async fn leaflet(Path(id): Path<u32>) -> axa::Result<Response> {
    if id != 1 {
        return Err(axa::Error::NotFound);
    }
    format::json(["a public answer, long enough that compression will take it"])
}

/// Each route is in one group, and the group decides. Nothing reads the path to
/// decide, so `/leaflets/drafts` is private though it looks like a public one.
/// `route_layer` keeps a group's layers off paths that match nothing.
pub fn routes() -> Router {
    let session = Router::new()
        .route("/record", get(record).post(record))
        .route("/leaflets/drafts", get(record))
        .route_layer(from_fn(only_from_our_pages))
        .route_layer(from_fn(needs_session));
    let api = Router::new()
        .route("/api/records", post(record))
        .route_layer(from_fn(needs_token));
    let private = session.merge(api).route_layer(from_fn(private_answers));

    let public = Router::new()
        .route("/leaflets/{id}", get(leaflet))
        .route_layer(from_fn(public_answers));

    // Outside both groups, so that it sees `no-store` and leaves those answers alone.
    private.merge(public).layer(from_fn(conditional::etag))
}
```

Give `routes()` to `axa::middleware::apply` as usual. With it in place:

| Request | Answer |
|---|---|
| A signed-in read, or the `401` without a session | `no-store`, no `etag`, not compressed |
| `/leaflets/drafts`, which looks public and is not | The same |
| `/leaflets/1` | `public, max-age=60`, an `etag`, compressed for a caller that asks |
| `/leaflets/1` with that `etag` in `if-none-match` | `304`, with the same `cache-control` |
| `/leaflets/2`, which is missing | `404`, `no-store` |
| A path in no group, or a refusal by the standard stack | No `cache-control` |
| A session write with no `origin`, or with two that disagree | `403`, code `not_from_our_pages` |
| `/api/records` with a token and no `origin` | Served, and `no-store` |

The listing is [a tested file](../../tests/response_policy/service.rs), and
[its tests](../../tests/response_policy.rs) check each row.

## Secrets

- [ ] Secrets come from a secret store, through the environment or `NAME_FILE`, and are
      not in the image or the repository.
- [ ] Every environment has its own.
- [ ] You know [how to rotate each one](../key-rotation/index.md), and what stops
      working when you do.

## Data

- [ ] Only what may change the objects of a `file://` store can write its directory.
      The store follows no symlink there, but another writer can still replace an object,
      or hard link a file into it. `Storage::store` does follow symlinks.
- [ ] The database role the service runs as cannot change the schema, where
      migrations run apart (`DB_AUTO_MIGRATE` is off by default in production).
- [ ] If you erase outbox payloads, try again on `Refused::InFlight`, call
      `publishing` in a relay loop of your own, and tell consumers too: erasure does
      not call back what the broker has.
- [ ] Outbox payloads that need to be unreadable at rest use the `encryption` feature.
- [ ] Backups are encrypted, and a restore has been tried.
- [ ] stderr goes to the same protected log store as stdout, or the service sets its own
      panic hook with `std::panic::set_hook`. A handler's panic is answered as a plain
      `500` and logged as `handler_panicked` without its text, but Axa installs no hook,
      so Rust's default one writes the text, `thread '…' panicked at …` and the message,
      to stderr. Keep request values, such as a patient's identifier, out of panic
      messages (`expect("…")` included).

## Outbound requests

- [ ] A URL a user can influence is fetched with
      [`axa-http-client`](../../crates/axa-http-client), which refuses private and
      internal addresses.

## Containers

- [ ] Build and run with rootless Podman, a `Containerfile`, and an explicit non-root
      numeric `USER`, read-only root filesystem, `--cap-drop=ALL`, and
      `no-new-privileges` (see [Containerization with Podman](../containerization-with-podman/index.md)).
- [ ] Pin external images by SHA-256 digest and keep secrets in mounted `*_FILE` paths,
      never in build arguments or image layers.

## Left to the service

Input validation beyond types and limits, authorization of each record, output
escaping outside the templates, dependency updates and advisories (`cargo audit`,
`cargo deny`), network policy, and incident response. Report a flaw in Axa as
[SECURITY.md](../../SECURITY.md) says.
