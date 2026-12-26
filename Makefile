# Makefile for axa development
# Provides common commands for building, testing, and development

.PHONY: test-ignored test-databases test-coverage test-benchmarks semver sbom docs-listings check-containers test-fast all build test lint doc clean fmt check ci-minimum-supported-rust-version fuzz bench coverage mutants mutants-diff

# Default target
all: check

# Build targets
build:
	cargo build --workspace

build-all:
	cargo build --workspace --all-features

build-release:
	cargo build --workspace --release

# Test targets
test:
	cargo test --workspace

test-all:
	cargo test --workspace --all-features

# The same tests that need no server, faster: cargo-nextest runs each test in its own
# process, across every test binary at once. It runs no doctests, and not `cli_exit`,
# which has a custom harness, so those two run with `cargo test`.
test-fast:
	cargo nextest run --workspace --all-features
	cargo test --workspace --all-features --doc
	cargo test --test cli_exit --all-features

MSSQL_URL = server=tcp:localhost,1434;user=sa;password=Axa_test_2026x;database=axa_test;TrustServerCertificate=true

# Run ignored tests (requires `make up` and `make test-databases`), one at a time, as CI
# runs them: tests that share a database would collide. Pass `SUITE=<name>` to run one.
SUITE ?= all
test-ignored:
	AXA_TEST_DB_URL=postgres://axa:axa@localhost:5432/axa_test \
	AXA_TEST_MYSQL_URL=mysql://axa:axa@localhost:3307/axa_test \
	AXA_TEST_REDIS_URL=redis://localhost:6379 \
	AXA_TEST_S3_URL=http://axatest:axatestsecret@localhost:9000/axa-test \
	AXA_TEST_MSSQL_URL='$(MSSQL_URL)' \
	bin/test-ignored $(SUITE)

# Make the `axa_test` database in each server `make up` starts, if it is not there.
test-databases:
	podman exec axa-postgres psql -U axa -d axa_development -tAc "SELECT 1 FROM pg_database WHERE datname = 'axa_test'" | grep -q 1 || \
	  podman exec axa-postgres psql -U axa -d axa_development -c "CREATE DATABASE axa_test"
	podman exec axa-mysql mysql -uroot -paxa -e "CREATE DATABASE IF NOT EXISTS axa_test; GRANT ALL ON axa_test.* TO 'axa'@'%'"
	podman exec axa-mssql /opt/mssql-tools18/bin/sqlcmd -C -S localhost -U sa -P Axa_test_2026x -b -Q "IF DB_ID('axa_test') IS NULL CREATE DATABASE axa_test"
	curl -sf --aws-sigv4 "aws:amz:us-east-1:s3" --user axatest:axatestsecret -X PUT http://localhost:9000/axa-test || true

# The public API of every published crate against its last release on crates.io
# (cargo install cargo-semver-checks). CI checks only the crates a change touches: run
# `bin/semver BASE` for the same. It cannot see a changed return type.
semver:
	bin/semver

# A CycloneDX bill of materials for axa with every feature, in target/sbom
# (cargo install cargo-cyclonedx --locked). CI makes the same on every change.
sbom:
	bin/sbom

# Compiles every Rust listing in the pages under docs/ and help/, as CI does.
docs-listings:
	bin/docs-listings

# Static policy check for Podman containerization rules P1-P10, including self-tests.
check-containers:
	python3 bin/check-containers --selftest
	python3 bin/check-containers

# Lint and format
lint:
	cargo clippy --workspace --all-targets --all-features -- -D warnings

fmt:
	cargo fmt --all --check

# Documentation
doc:
	cargo doc --workspace --no-deps --all-features

doc-open:
	cargo doc --workspace --no-deps --all-features --open

# Clean targets
clean:
	cargo clean

clean-all:
	cargo clean
	rm -rf target

# Check all
check: fmt lint test doc

# Container management (requires podman)
up:
	podman-compose -f podman-compose.yml up -d

down:
	podman-compose -f podman-compose.yml down

logs:
	podman-compose -f podman-compose.yml logs -f

ps:
	podman-compose -f podman-compose.yml ps

# Security checks
audit:
	cargo audit

supply-chain:
	cargo deny --all-features check advisories bans licenses sources

# Version info
version:
	@echo "Rust: $(shell rustc --version)"
	@echo "Cargo: $(shell cargo --version)"
	@echo "Axa: $(shell grep '^version' Cargo.toml | head -1 | cut -d'"' -f2)"

# CI targets (run locally what CI runs)
ci-fmt:
	cargo fmt --all --check

ci-clippy:
	cargo clippy --workspace --all-targets --all-features -- -D warnings

ci-test:
	cargo test --workspace --all-features

ci-doc:
	cargo doc --workspace --no-deps --all-features
	cargo doc --no-deps -p axa
	cargo doc --workspace --no-deps --all-features --document-private-items

ci: ci-fmt ci-clippy ci-test ci-doc

# Fuzz each target for FUZZ_SECONDS (60 by default), on nightly, with cargo-fuzz.
FUZZ_SECONDS ?= 60
fuzz:
	cd fuzz && for target in $$(cargo +nightly fuzz list); do \
		cargo +nightly fuzz run "$$target" -- -max_total_time=$(FUZZ_SECONDS) || exit 1; \
	done

# Benchmarks: the middleware's cost, and each database. Set AXA_BENCH_POSTGRES_URL and
# AXA_BENCH_MYSQL_URL to include Postgres and MySQL; SQLite always runs.
bench:
	cd benchmarks && cargo bench

# The coverage report, committed in docs/coverage (bin/test-coverage).
test-coverage:
	bin/test-coverage

# The benchmark report, committed in docs/benchmarks (bin/test-benchmarks).
test-benchmarks:
	bin/test-benchmarks

# Test coverage, with cargo-llvm-cov (bin/llvm-cov), into docs/coverage.
coverage:
	bin/llvm-cov

# Mutation testing of one crate, with cargo-mutants: make mutants CRATE=axa-webhooks
mutants:
	cargo mutants -p $(CRATE) --test-package $(CRATE) --profile mutants

# Mutation testing of the lines this branch changed since origin/main: bin/mutants-diff
mutants-diff:
	bin/mutants-diff

# Check every target on the minimum supported Rust (N-2) and on N-1.
ci-minimum-supported-rust-version:
	bin/make-ci-minimum-supported-rust-version

# Install hooks
install-hooks:
	pre-commit install

# Run pre-commit manually
pre-commit:
	pre-commit run --all-files

# Help
help:
	@echo "Available targets:"
	@echo "  build          - Build the workspace"
	@echo "  build-all      - Build with all features"
	@echo "  test           - Run all tests"
	@echo "  test-all       - Run tests with all features"
	@echo "  test-ignored   - Run ignored tests (requires containers)"
	@echo "  lint           - Run clippy"
	@echo "  fmt            - Check formatting"
	@echo "  doc            - Generate documentation"
	@echo "  clean          - Clean build artifacts"
	@echo "  check          - Run all checks (fmt, lint, test, doc)"
	@echo "  up/down/logs   - Manage development containers"
	@echo "  ci             - Run full CI suite"
	@echo "  audit          - Check for security vulnerabilities"
	@echo "  supply-chain   - Check supply chain security"
