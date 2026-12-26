# Justfile for axa development
# Install: https://just.systems/managing-projects/installation/

# Default recipe - runs all checks
default:
    just check

# Run all checks
check:
    just fmt
    just lint
    just test
    just doc

# Format code
fmt:
    cargo fmt --all --check

# Run linter
lint:
    cargo clippy --workspace --all-targets --all-features -- -D warnings

# Run tests
test:
    cargo test --workspace

# Run tests with all features
test-all:
    cargo test --workspace --all-features

# Run database tests (requires podman-compose); optionally pass one or more suite names
test-db *SUITES:
    podman-compose -f podman-compose.yml up -d
    AXA_TEST_DB_URL=postgres://axa:axa@localhost:5432/axa_test \
      AXA_TEST_MYSQL_URL=mysql://axa:axa@localhost:3307/axa_test \
      AXA_TEST_REDIS_URL=redis://localhost:6379 \
      AXA_TEST_S3_URL=http://axatest:axatestsecret@localhost:9000/axa-test \
      AXA_TEST_MSSQL_URL='server=tcp:localhost,1434;user=sa;password=Axa_test_2026x;database=axa_test;TrustServerCertificate=true' \
      bin/test-ignored {{SUITES}}

# The same tests as `make test-fast`, with cargo-nextest
test-fast:
    make test-fast

# Run the ignored tests against running servers; optionally pass one suite name
test-ignored SUITE="all":
    make test-ignored SUITE={{SUITE}}

# Make the `axa_test` database in each server `just up` starts
test-databases:
    make test-databases

# Compare each crate's public API with its last release
semver:
    make semver

# Mutation testing of one crate, such as `just mutants axa-webhooks`
mutants CRATE:
    make mutants CRATE={{CRATE}}

# Mutation testing of the lines this branch changed
mutants-diff:
    make mutants-diff

# Test coverage, into docs/coverage
coverage:
    make coverage

# Check the minimum supported Rust version and the one after it
ci-minimum-supported-rust-version:
    make ci-minimum-supported-rust-version

# Write a bill of materials
sbom:
    make sbom

# Compile every Rust listing in docs/ and help/
docs-listings:
    make docs-listings

# Static policy check for Podman containerization rules P1-P10
check-containers:
    make check-containers

# Fuzz each target
fuzz:
    make fuzz

# Generate documentation
doc:
    cargo doc --workspace --no-deps --all-features

# Build the project
build:
    cargo build --workspace

# Build with all features
build-all:
    cargo build --workspace --all-features

# Clean build artifacts
clean:
    cargo clean

# Run a specific test
# Usage: just test-one package::test_name
test-one TEST:
    cargo test --workspace {{TEST}}

# Start development containers
up:
    podman-compose -f podman-compose.yml up -d

# Stop development containers
down:
    podman-compose -f podman-compose.yml down

# View container logs
logs:
    podman-compose -f podman-compose.yml logs -f

# Audit dependencies
# Requires: cargo install cargo-audit
audit:
    cargo audit

# Check for supply chain issues
# Requires: cargo install cargo-deny
supply-chain:
    cargo deny --all-features check advisories bans licenses sources

# Update dependencies
update:
    cargo update

# Show version information
version:
    echo "Rust version: $(rustc --version)"
    echo "Cargo version: $(cargo --version)"
    echo "Axa version: $(grep '^version' Cargo.toml | head -1 | cut -d'"' -f2)"

# Run pre-commit hooks manually
pre-commit:
    pre-commit run --all-files

# Install pre-commit hooks
install-hooks:
    pre-commit install

# Check for outdated dependencies
outdated:
    cargo outdated --workspace

# Run a specific clippy check
clippy-one PACKAGE:
    cargo clippy -p {{PACKAGE}} --all-targets --all-features -- -D warnings
