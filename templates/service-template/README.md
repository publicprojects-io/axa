# Service template

A starting point for a new service on [Axa](https://github.com/publicprojects-io/axa): an
ordinary Axum `main.rs`, one route, Axa's health probes and middleware, rootless Podman
`FROM scratch` OCI containerization, and CI.

## Start a service from it

Copy this directory out of the Axa repository, then rename it:

```sh
cp -R templates/service-template ../your-service
cd ../your-service
git init
```

Replace `service-template` and `service_template` with your service's name, in
`Cargo.toml`, `src/main.rs` (`SERVICE_NAME`) and the docs. The build renders
the container recipe and names the binary and release assets from the package name.
Refresh the package name in the supplied registry lock after renaming and commit it before the first CI run. Then delete
the `[workspace]` table at the end of `Cargo.toml` if your service joins a workspace of
its own.

```sh
cargo check
cargo test --locked
git add Cargo.lock
cargo run --locked -- start
curl localhost:1241/api/v1/status
curl localhost:1241/_health/ready
```

## What is in it

```text
service-template/
├── Cargo.toml                     # axa, axum, serde, and tokio; strict lints
├── Containerfile                  # Multi-stage Fedora 43 -> static MUSL FROM scratch OCI image
├── .containerignore               # Keeps .git, target, .env, keys, and secrets out of context
├── container-vuln-exceptions.json # Time-bounded, owned vulnerability exceptions
├── deny.toml                      # cargo-deny policy for advisories, licenses, bans, sources
├── bin/                           # Podman build, test, scan, sign, verify, publish, cache, digests
├── deploy/
│   ├── base/                      # Minimal Debian base recipe (mmdebstrap + buildah)
│   └── zot/                       # Self-hosted replaceable OCI registry (Project Zot)
├── src/
│   ├── main.rs                    # CLI, settings, *_FILE secrets, logger, and server
│   └── routes.rs                  # The service's routes
├── docs/
│   ├── api.md                     # What the service answers
│   └── architecture.md            # How it is built, and a decision log
├── .github/workflows/             # CI and weekly container rescan
├── .pre-commit-config.yaml
├── .devcontainer/                 # VS Code dev container
└── podman-compose.yml             # Local Postgres and Redis (loopback-only, hardened)
```

From Axa, with no code of its own:

- **Shared CLI** (`start`, `db`, `task`, `check`, `health --ready`). Use plain `start`
  for HTTP. The template has no job queue and refuses `--worker`, `--all` and
  `--server-and-worker` before listening.
- **Health probes** at `/_health/live`, `/_health/ready`, and `/_health/startup`.
  Readiness fails as soon as shutdown begins.
- **The standard middleware**: request ids, security headers, CORS, a cross-site write
  guard, body limits, timeouts, and compression in production.
- **Errors** as RFC 9457 problems that quote nothing the caller sent.
- **Settings** from the environment, with `*_FILE` secret mounts (`DB_URL_FILE`,
  `SERVICE_API_KEY_FILE`) and production refusing unsafe ones at boot.
- **Graceful shutdown** on `SIGTERM` or Ctrl-C.

## Containerize with rootless Podman

No Docker or Google accounts, software, or registries are needed:

```sh
bin/container-build              # Fedora 43 -> static MUSL FROM scratch (.oci.tar + SBOM + SLSA)
bin/container-test               # read-only, 65532:65532, cap-drop ALL, secrets, SIGTERM exit 0
bin/container-scan target/containers/*.oci.tar
bin/container-test-independence  # runs all 4 independence checks including offline rebuild
```

Podman omits the Containerfile's `HEALTHCHECK` from OCI exports. Configure the
orchestrator to run `/usr/bin/<package> health --ready` or probe `/_health/ready`.
The smoke test runs the command explicitly.

Online scans and `bin/container-cache` fetch the CISA Known Exploited Vulnerabilities
catalog and save a validated copy in `.container-cache/kev.json`. For an offline scan,
run `bin/container-scan --offline` with the archives and a populated Trivy cache.
Set `SCAN_KEV_FILE` to use a local CISA JSON catalog in either mode. Check the
reported release date before relying on a saved copy. A missing or invalid catalog
stops the scan. A listed CVE blocks release at any severity unless its entry in
`container-vuln-exceptions.json` has an id, reason, owner, mitigation and current
expiry date (YYYY-MM-DD, UTC).

To publish to a replaceable OCI registry such as self-hosted [zot](deploy/zot/README.md),
sign `RELEASE-MANIFEST.json` with `CONTAINER_SIGNING_KEY=... bin/container-sign`, verify
offline with `bin/container-verify`, and push with `bin/container-publish`.

The release job attaches the OCI bundle. Weekly scans verify and scan the most recent
published archive separately from the fresh build. The independence test rehearses
a transfer locally. Verify the signed bundle on another host before recording a
second-host pass.

## Add a route

In `src/routes.rs`, add a handler that returns `axa::Result<Response>`, and add it to a
group:

```rust,ignore
AppRoutes::with_default_routes().add_route(
    Routes::new()
        .prefix("/api/v1")
        .add("/status", get(status))
        .add("/widgets/{id}", get(show_widget)),
)
```

## Add a database

Turn on a database feature, such as `postgres-sqlx`, name the database in `src/main.rs`,
and pass the pool where `main` passes `()`:

```toml
axa = { version = "0.34", features = ["postgres-sqlx"] }
```

```rust,ignore
let defaults = Defaults { database: SERVICE_NAME, ..Defaults::default() };
// ...
let pool = axa::db::connect(&config.database).await?;
let ctx = AppContext::new(environment, pool, config);
```

`/_health/ready` then asks the database too. Axa's
[`examples/todo-api`](https://github.com/publicprojects-io/axa/tree/main/examples/todo-api)
shows the rest, with migrations and tests.

Every feature, such as `paseto` or `keycloak` for bearer tokens and `queue` for
background jobs, is listed in Axa's
[README](https://github.com/publicprojects-io/axa#installing).

## Test it

```sh
cargo test
cargo clippy --all-targets -- -D warnings
```

The tests drive the router with `tower::ServiceExt::oneshot`, with no server running.
