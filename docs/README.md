# Axa documentation

Where to find things, in the order most people need them. This matches Axa 0.34.0.

## Try it

| Page | What you get |
|---|---|
| [Quick start](quickstart/index.md) | Build, run, and test a small JSON service. About ten minutes, and every listing is copied from an example that CI tests |
| [Tutorial: a to-do API on Postgres](tutorial/index.md) | Read through a service with a database, part by part: settings, migrations, handlers, errors, readiness, and tests. About half an hour, and every listing is copied from an example that CI tests |
| [Example services](../examples/README.md) | Six services to run: hello world, a basic service, a todo API on Postgres, a service many tenants share, webhooks, and file uploads |

## Learn it

| Page | What you get |
|---|---|
| [Choosing features](choosing-features/index.md) | A decision tree from what the service does to the features to turn on |
| [Features](features/index.md) | Each feature and crate, compared |
| [Choosing a database and library](../help/choosing-a-database/index.md) | Postgres, MySQL, SQLite, and SQL Server, with sqlx, SeaORM, Diesel, and Toasty |
| [Configuration](configuration/index.md) | Every environment variable, its default, and what production refuses |
| [Examples and recipes](examples/index.md) | Patterns to copy into a handler, a job, or a test |
| [Architecture](architecture/index.md), with [diagrams](architecture-diagram/index.md) | How the parts fit, and why |
| [Background jobs and schedules](../help/background-jobs/index.md) | The job queue, workers, and cron schedules |
| [The transactional outbox](../help/transactional-outbox/index.md) | Publishing events that commit with the record |
| [Idempotency keys](../help/idempotency-keys/index.md) | Running a write once, and where the layer goes |
| [A service with its own store](../help/a-service-with-its-own-store/index.md) | Using Axa without one of its database crates |

## Adopt it

| Page | What you get |
|---|---|
| [Service template](../templates/service-template/README.md) | A new service with CI, a dependency policy, and a dev container |
| Coming from [Loco](../help/axa-for-loco-users/index.md), [actix-web](../help/axa-for-actix-users/index.md), [Rocket](../help/axa-for-rocket-users/index.md), [Poem](../help/axa-for-poem-users/index.md), or [Topcoat](../help/axa-for-topcoat-users/index.md) | What maps to what, and what does not |
| [From Loco into Axa](../help/from-loco-into-axa/index.md), and [with SeaORM](../help/from-loco-seaorm-into-axa-seaorm/index.md) | Converting a project step by step |
| [Stability and support](../ROADMAP.md#stability-and-support) | What a version number promises before 1.0 |

## Run it in production

| Page | What you get |
|---|---|
| [Deployment security checklist](../help/security-checklist/index.md) | What to check before real traffic |
| [Axa in regulated services](../help/regulated-services/index.md) | For a clinical, hospital, or government service: the controls Axa gives, the requirement and tests behind each, hazards for a hazard log, and what stays yours |
| [Rotating keys and credentials](../help/key-rotation/index.md) | How to change each secret, and what stops working when you do |
| [Post-quantum cryptography](../help/post-quantum-cryptography/index.md) | What the opt-in hybrid key exchange reaches |
| [A FIPS 140 build](../help/fips-140/index.md) | What a validated module would cover in a service on Axa, what it would not, and what the build takes. Built once by hand; not in CI |
| [Containerization with Podman](../help/containerization-with-podman/index.md) | Rootless Podman `FROM scratch` OCI images, supply-chain inventory, scanning, signing, self-hosted `zot` registry, and independence tests |
| [Benchmarks](benchmarks/index.md) | Middleware timings, with the machine and build that made them |
| [Security policy](../SECURITY.md) | Reporting a vulnerability |

## Upgrade it

Each minor version that breaks has a guide, and its first lines say whether a service
upgrades by changing the version alone. The [changelog](../CHANGELOG.md) has every
release.

- [Upgrading to 0.34](../help/upgrading-to-0.34/index.md)
- [Upgrading to 0.32](../help/upgrading-to-0.32/index.md)
- [Upgrading to 0.31](../help/upgrading-to-0.31/index.md)
- [Upgrading to 0.30](../help/upgrading-to-0.30/index.md)
- [Upgrading to 0.29](../help/upgrading-to-0.29/index.md)
- [Upgrading to 0.28](../help/upgrading-to-0.28/index.md)
- [Upgrading to 0.27](../help/upgrading-to-0.27/index.md)
- [Upgrading to 0.26](../help/upgrading-to-0.26/index.md)
- [Upgrading to 0.25](../help/upgrading-to-0.25/index.md)
- [Upgrading to 0.24](../help/upgrading-to-0.24/index.md)
- [Upgrading to 0.23](../help/upgrading-to-0.23/index.md)
- [Upgrading to 0.22](../help/upgrading-to-0.22/index.md)
- [Upgrading to 0.21](../help/upgrading-to-0.21/index.md)
- [Upgrading to 0.20](../help/upgrading-to-0.20/index.md)
- [Upgrading to 0.19](../help/upgrading-to-0.19/index.md)
- [Upgrading to 0.18](../help/upgrading-to-0.18/index.md)
- [Upgrading to 0.17](../help/upgrading-to-0.17/index.md)
- [Upgrading to 0.16](../help/upgrading-to-0.16/index.md)
- [Upgrading to 0.15](../help/upgrading-to-0.15/index.md)
- [Upgrading to 0.14](../help/upgrading-to-0.14/index.md)
- [Upgrading to 0.13](../help/upgrading-to-0.13/index.md)
- [Upgrading to 0.12](../help/upgrading-to-0.12/index.md)
- [Upgrading to 0.11](../help/upgrading-to-0.11/index.md)
- [Upgrading to 0.3](../help/upgrading-to-0.3/index.md)

## Reference

- [Specification](../spec/index.md): the single source of truth. Each behaviour is a
  numbered requirement that names its tests.
- [API documentation on docs.rs](https://docs.rs/axa)
- [README](../README.md): every feature, with a short example of each
- [Roadmap](../ROADMAP.md), [plan](../plan.md), and [tasks](../tasks.md)
- [Request for comments process](rfc/index.md)
- [Contributing](../CONTRIBUTING.md)

## A mistake in these pages

The specification says what Axa does, and the code in `src/` and `crates/` does it. If
a page disagrees with them, the page is wrong: please open an issue or a pull request.
