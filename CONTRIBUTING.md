# Contributing to axa

Thank you for your interest in contributing to axa! This document outlines how to
set up your development environment, run tests, and submit changes.

---

## Getting Started

### Prerequisites

- Rust 1.99 or newer (axa's `rust-version` in `Cargo.toml`)
- Podman (for local development with containers)
- Git

### Setup

1. **Clone the repository:**
   ```sh
   git clone https://github.com/publicprojects-io/axa.git
   cd axa
   ```

2. **Install Rust:** `rust-toolchain.toml` pins the current stable, 1.101.0, with
   clippy, llvm-tools, and rustfmt, and rustup installs it on the first `cargo` in the
   repository. To check the minimum supported version, 1.99, and 1.100 as well:
   ```sh
   make ci-minimum-supported-rust-version
   ```

3. **Install dependencies:**
   ```sh
   # Install cargo tools
   cargo install cargo-audit cargo-deny
   
   # Install pre-commit hooks
   pip install pre-commit
   pre-commit install
   ```

---

## Development Workflow

### Building

```sh
# Build the entire workspace
cargo build --workspace

# Build with all features
cargo build --workspace --all-features
```

### Running Tests

```sh
# Run all tests (unit tests and doc tests)
cargo test --workspace --all-features

# Run only unit tests
cargo test --workspace

# Run with a specific feature
cargo test --features postgres-sqlx

# The tests that need no server, faster, with cargo-nextest (`cargo install cargo-nextest`):
# each test runs in its own process, across every test binary at once. It runs no
# doctests, and not `cli_exit`, so `make test-fast` runs those with `cargo test`.
make test-fast
```

### Changing a listing in the documentation

CI compiles every Rust listing in the pages under `docs/` and `help/`, and `make docs-listings` does
the same. A listing is compiled as written, with no database feature. One that needs a
database says so on the line before its fence, with `<!-- listing: postgres-sqlx -->` or
`<!-- listing: postgres-seaorm -->`. One that uses what the listing before it declared
has `<!-- listing: continues -->` there. One that leans on the reader's own code, such
as their `App`, has stand-ins in a `<!-- listing-setup` comment before the fence, which
the page does not show: never stand in for an Axa item. A fragment that cannot compile alone is marked
`rust,ignore`, and the text beside it says what it lacks. The quick start is different:
each of its listings is copied from `examples/basic-service`, and a test checks that.
The background jobs and idempotency keys guides are doctests of `axa`, so a hidden line
there starts with `# `, as in any doctest.

### Changing a published crate's public API

CI's `semver` job compares each published crate that a push or pull request changed,
and `axa` beside it, with its last release on crates.io across 3 parallel shards
(`bin/semver --shard K/N`). `make semver` checks every
crate, and `bin/semver BASE` the ones changed since a commit; both need
`cargo install cargo-semver-checks`. Where a crate's
version is still the published one and its API changed in a way that needs a new
version, the job fails: bump the crate's `version` in its own `Cargo.toml` and in the
root `Cargo.toml`, which names it, and say what changed in the CHANGELOG. Before 1.0 a
breaking change is a new minor version, and anything else is a patch.

The check cannot see everything. A changed return type, such as a function that now
returns a `Result`, passes it, so those changes need a version bump by hand and a line
in the upgrade guide. A crate that is already past its release is not checked, as its
bump is the signal. A new crate, or one that is held back, has no release to compare
with, so a held one is named in `bin/semver`'s `unpublished` list until it is published.

### Running Database Tests

Database tests require a running PostgreSQL, MySQL, Redis, and SQL Server instance,
and the S3 tests an S3-compatible endpoint with a bucket.
Use the provided Podman Compose configuration:

```sh
# Start the containers, then make the `axa_test` database and bucket in each server
make up
make test-databases

# Run all workspace database, Redis, and S3 tests via bin/test-ignored
make test-ignored
```

SQL Server listens on port 1434, so it can run beside another SQL Server on 1433. Its
image is built for x86-64 only: on Apple silicon, turn on Rosetta in the Podman machine
(`rosetta = true` under `[machine]` in `~/.config/containers/containers.conf`, then
`podman machine stop` and `podman machine start`), or it crashes under emulation.

```sh

# Make the S3 test bucket once, then run the S3 tests
curl --aws-sigv4 "aws:amz:us-east-1:s3" --user axatest:axatestsecret \
  -X PUT http://localhost:9000/axa-test
AXA_TEST_S3_URL=http://axatest:axatestsecret@localhost:9000/axa-test \
  cargo test -p axa-storage-with-apache-arrow-and-aws --test storage -- --ignored
```

### Property Tests, Fuzzing, Benchmarks, and Mutation Testing

- **Property tests** are `proptest` tests in a `properties` module beside the unit
  tests, in `axa` (`conditional`, `config`, `format`, `middleware`, `operator`) and ten
  subcrates (`axa-api-tokens`, `axa-cursor-pagination`, `axa-mail`, `axa-mssql`,
  `axa-mysql-sqlx`, `axa-openapi-docs`, `axa-paseto-auth`, `axa-postgres-sqlx`,
  `axa-storage-with-apache-arrow-and-aws`, `axa-webhooks`). They run with `cargo test`,
  as any other test.
- **Fuzzing**: `make fuzz` runs each of the 14 targets in [`fuzz/`](fuzz/) for 60
  seconds, on nightly, with `cargo install cargo-fuzz` first. `FUZZ_SECONDS=600 make fuzz`
  runs longer. The targets read untrusted input: `audit_canonical`, `client_address`,
  `config_settings`, `cursor_page`, `db_url_privacy`, `file_name`, `if_match`,
  `mail_address`, `oidc_token`, `openapi_refs`, `operator_auth`, `paseto_guard_path`,
  `storage_key`, and `webhook_verify`. A crash leaves its input in `fuzz/artifacts/`; turn it into a test
  before fixing it.
- **Coverage**: `make coverage` runs `cargo llvm-cov` through [`bin/llvm-cov`](bin/llvm-cov), with
  `cargo install cargo-llvm-cov` first; it measures both `-p axa` and all 42 workspace
  packages in [`docs/coverage/llvm-cov.json`](docs/coverage/llvm-cov.json) (HTML and
  `lcov.info` stay untracked locally). Its two sections, every feature and then `axa`
  with no database, are merged into one report. It covers the tests that need no
  server; add `--include-ignored --test-threads=1` with the database and S3 URLs set
  to include the rest, as CI runs them. `bin/test-coverage` does the same and commits the
  summary in [`docs/coverage/llvm-cov.json`](docs/coverage/llvm-cov.json). CI's coverage
  job runs with `SUMMARY_ONLY=1` and checks both the `-p axa` floor (`FAIL_UNDER=98`)
  and the workspace-wide floor (`WORKSPACE_FAIL_UNDER=85`).
  No one run shows the real figure, as the server tests, the no-database section, and
  the rest each cover what the others cannot. Run each into its own output directory, and
  give every `lcov.info` to `bin/coverage-union`, which counts a line covered when any
  run covered it and leaves out lines inside `tracing::` macro calls, which read as
  uncovered in a process where no subscriber was on. `--files N` lists the worst files.
- **Benchmarks**: `make bench` runs [`benchmarks/`](benchmarks/), with criterion: the
  standard middleware's cost over bare Axum; checking a cursor, signing and verifying a
  webhook with HMAC and Ed25519, and escaping `LIKE` text; and a ping, insert, read by
  key, and page of 50 on
  SQLite, and on Postgres and MySQL when `AXA_BENCH_POSTGRES_URL` and
  `AXA_BENCH_MYSQL_URL` name a database for them. Each makes and drops the table
  `axa_bench_items`. `bin/test-benchmarks` runs the same package with `cargo criterion` and
  writes the report in [`docs/benchmarks/`](docs/benchmarks/), with the revision, Rust
  version, host, and databases that produced it, then commits it (`--no-commit` skips
  that). It replaces the report only when the middleware, primitives, and SQLite
  benchmarks all measured, so a failed or empty run exits nonzero and keeps the last one.
- **Mutation testing**: `make mutants CRATE=axa-webhooks` runs `cargo mutants` on one
  crate with the lean `mutants` profile. A missed mutant is a change no test notices.
  `.cargo/mutants.toml` runs the tests with cargo-nextest (`cargo install cargo-nextest`),
  which kills a test that hangs and ignores `SIGTERM`. It runs no doctests and leaves out
  `cli_exit`, so check a missed mutant against those with `--test-tool cargo`.
  `make mutants-diff`, or `bin/mutants-diff BASE`, mutates only the lines changed since
  `BASE`, `origin/main` by default, uncommitted ones included, and CI runs it on every
  pull request. It leaves out the examples, the template, `fuzz`, and `benchmarks`, which
  are projects of their own, and, with a warning, the crates whose tests need a database
  or Redis server: name one with `-p` to test it against a server, as the script's header
  shows. It fails when cargo-mutants reads none of the changed files, which a diff with the
  wrong path root would cause while seeming to pass. CI sets `MUTANTS_MAX=100`, and a
  branch with more mutants than that is skipped with a warning, as it would not finish in
  the hour: run it by hand, with `-- --shard k/n` to split it.

CI builds and lints `fuzz/` and `benchmarks/` on every push, so neither rots, but does
not run them: fuzzing needs nightly, and the database benchmarks need servers.

### Code Quality Checks

```sh
# Format check
cargo fmt --all --check

# Lint check
cargo clippy --workspace --all-targets --all-features -- -D warnings

# Documentation
cargo doc --workspace --no-deps --all-features

# Container policy check (P1-P10, including self-tests)
make check-containers
```

### Pre-commit Hooks

The repository includes pre-commit hooks that run:
- `cargo fmt --all --check`
- `cargo clippy --workspace --all-targets --all-features -- -D warnings`
- `cargo doc --workspace --no-deps --all-features`
- `cargo test --workspace --all-features --lib`

To install:
```sh
pre-commit install
```

---

## Pull Request Process

1. **Fork the repository** and create a feature branch from `main`.

2. **Follow the spec-first discipline:**
   - Every behavior change requires three parts:
     - A spec edit in `spec/index.md`
     - A code edit
     - A test edit
   - Each spec requirement should name its test.

3. **Run all checks before pushing:**
   ```sh
   cargo fmt --all --check
   cargo clippy --workspace --all-targets --all-features -- -D warnings
   cargo test --workspace --all-features
   cargo doc --workspace --no-deps --all-features
   ```

4. **Update documentation:**
   - Update `llms.txt` and `llms.json` if adding new documentation or crates
   - Update `CHANGELOG.md` for breaking changes

5. **Submit your PR** with a clear description of the changes.

---

## Code Review Principles

- **Library, not framework:** Keep axa as a library. No lifecycle hooks, route
  macros, or code generation.
- **Fail closed:** Production refuses unsafe configurations by default.
- **Audit-friendly:** Every request path must be traceable from `main.rs`.
- **Spec-first:** Code conforms to the specification, not the other way around.

---

## Reporting Issues

Please include:
- The version of axa you're using
- The Rust version
- Steps to reproduce the issue
- Expected vs actual behavior

---

## Keeping the queue engines in sync

The three queue crates ship independently. Edit the shared functions in
`crates/axa-postgres-job-queue/src/lib.rs` and run `bin/sync-queue --write`.
Review the diff in all three engines. CI runs `bin/sync-queue` to catch drift
in job validation, scheduling, claim checks, review and result retries, job execution
and loop supervision. Leave the SQL and locking in each engine.

## Architecture

For a detailed understanding of axa's architecture, see:
- [docs/architecture/](docs/architecture/index.md) - Design principles and structure
- [docs/architecture-diagram/](docs/architecture-diagram/index.md) - Visual diagrams
- [spec/index.md](spec/index.md) - Single source of truth for behavior

---

## See Also

- [README.md](README.md) - Project overview
- [AGENTS.md](AGENTS.md) - Build, test, lint conventions
- [CHANGELOG.md](CHANGELOG.md) - Release notes
- [plan.md](plan.md) - Roadmap and task list
- [tasks.md](tasks.md) - Detailed task breakdown
