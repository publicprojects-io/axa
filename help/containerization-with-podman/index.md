# Containerization with Podman

How Axa applies [spec/containerization-with-podman](../../spec/containerization-with-podman/index.md)
across this repository and [`templates/service-template`](../../templates/service-template/README.md).
Everything builds, runs, scans, signs, verifies, and publishes with rootless
Podman, `Containerfile`, `.containerignore`, and OCI images/archives — with no
Docker or Google accounts, software, registries, or hosted services.

## Rules (P1–P10)

| ID | Rule | Enforced by |
|---|---|---|
| P1 | Use rootless Podman, `Containerfile`, `.containerignore`, and OCI images/archives only. Zero `Dockerfile`s, zero `docker` CLI invocations (including CI), and zero Google services/registries. | `bin/check-containers` |
| P2 | Fully qualify and `@sha256:`-pin every external image reference with its human-readable version alongside the digest. Pin downloaded build tools by version and SHA-256. Keep a complete supply-chain inventory below. | `bin/check-containers`, `bin/container-update-digests` |
| P3 | Build `templates/service-template` as a statically linked MUSL binary with `cargo-auditable` `.dep-v0` metadata (verified via `readelf`: no `INTERP`, no `(NEEDED)`, `.dep-v0` present) into a **`FROM scratch`** runtime stage holding only the binary, CA certificates, IANA zoneinfo, minimal `/etc/passwd` and `/etc/group` (`65532:65532`), and OS data package records. Executable-form `ENTRYPOINT` and `HEALTHCHECK` (`service-template health --ready`). | `templates/service-template/Containerfile`, `bin/check-containers` |
| P4 | Explicit non-root `USER 65532:65532` inside the container alongside rootless Podman on the host; `--read-only`, `--cap-drop=ALL`, `no-new-privileges`, explicit `tmpfs`/`volumes`, `cpus`/`mem_limit`/`pids_limit`, loopback `127.0.0.1` compose ports, and fail-closed `*_FILE` secret mounts (`DB_URL_FILE`, `SERVICE_API_KEY_FILE`). Zero `privileged: true` or host engine socket mounts. | `templates/service-template/bin/container-test`, `bin/check-containers` |
| P5 | Smoke-test final images under P4 restrictions: startup, HTTP + CLI readiness, normal request + security headers, RFC 9457 `404`, production fail-closed refusals, secret mount with zero leakage, DNS on container network, persistent volume across restart, and graceful `SIGTERM` exit 0. | `templates/service-template/bin/container-test` |
| P6 | Scan OCI archives with Trivy using explicit `--db-repository ghcr.io/aquasecurity/trivy-db:2` (overriding Trivy's Google `mirror.gcr.io` default). Verify non-zero `rustbinary` package coverage before accepting zero findings. Online scans and `bin/container-cache` cache the CISA KEV catalog for `--offline`. A local `SCAN_KEV_FILE` overrides the source. Check the logged catalog date. Block fixable `HIGH`/`CRITICAL` findings and CISA KEV vulnerabilities; require `id`, `reason`, `owner`, `mitigation`, and non-expired `expiry` on any exception in `container-vuln-exceptions.json`. | `templates/service-template/bin/container-scan`, `.github/workflows/container-rescan.yml` |
| P7 | Export portable `.oci.tar` archives, CycloneDX 1.5 `.cdx.json` SBOMs, and SLSA v1.0 / in-toto `.provenance.intoto.json` bound to the OCI manifest SHA-256. Sign `RELEASE-MANIFEST.json` with an independently controlled OpenSSH Ed25519 key (`ssh-keygen -Y sign -n axa-container`) and verify offline against a separately trusted `allowed_signers` file (including inner OCI blob SHA-256 checks). | `templates/service-template/bin/container-{build,sign,verify}` |
| P8 | Contributors and CI build, test, and scan without registry credentials. Publishing is restricted to maintainer-scoped release jobs targeting any replaceable OCI registry (such as self-hosted `zot` in `templates/service-template/deploy/zot/`). | `templates/service-template/bin/container-publish` |
| P9 | Automate digest update proposals via `.github/dependabot.yml` (`docker`, `docker-compose`) and forge-independent `bin/container-update-digests`. Rescan images weekly in `.github/workflows/container-rescan.yml`. | `.github/dependabot.yml`, `.github/workflows/container-rescan.yml` |
| P10 | Run `bin/check-containers --selftest && bin/check-containers` locally and in CI, and execute the four-step independence test via `templates/service-template/bin/container-test-independence`. | `.github/workflows/ci.yml`, `tests/metadata_sync.rs` |

## Supply-chain dependency inventory

| Component | Source and pin | Docker or Google? | Replacement |
|---|---|---|---|
| Service template builder base | `registry.fedoraproject.org/fedora:43@sha256:540a478fc25d266a6c63f13050b6dfd6232e9937c8af9025e7eb3c4e6e7d8a51` (Fedora 43) | No | `templates/service-template/deploy/base/` (`mmdebstrap` + `buildah` minimal Debian Trixie base) |
| Service template runtime | `FROM scratch` | No | Built from source via `templates/service-template/Containerfile` |
| Dev container image | `mcr.microsoft.com/devcontainers/rust:2-1-trixie@sha256:b7d424781c0e8b5b2897f0c57cb69a15675cc2bbd260be24dce6e0672914830e` (Debian 13 Trixie) | No | Local `deploy/base/Containerfile.rust-builder` |
| Replaceable OCI registry | `ghcr.io/project-zot/zot:v2.1.24@sha256:d8e106547699efc16c0267d7ff29efd7b17d93ecfc8c3b4d76437c2a690d9030` (Project Zot v2.1.24) | No | Build zot from source or transfer portable `.oci.tar` archives directly |
| Vulnerability scanner (image fallback) | `ghcr.io/aquasecurity/trivy:0.77.0@sha256:6c905f47039ccead7e05e9c452b9a880e02d5a410d7eb6b70fa71fd9f7f54a36` (Aqua Trivy 0.77.0) | No (binary/image) | Local `trivy` binary, Grype, or `cargo audit` / `cargo deny` |
| Vulnerability DB | `ghcr.io/aquasecurity/trivy-db:2` (explicitly passed via `--db-repository`) | **Default flagged & overridden** (upstream Trivy tries Google `mirror.gcr.io/aquasec/trivy-db:2` first) | Self-hosted OCI mirror (e.g., `zot`) or `--offline-scan --skip-db-update` |
| Rust toolchain & musl std | `static.rust-lang.org/dist/` (`1.101.0`, SHA-256 pinned in `Containerfile`) | No | Internal HTTP mirror or `.container-cache/tools/` |
| `cargo-auditable` | `github.com/rust-secure-code/cargo-auditable` (`v0.7.8`, SHA-256 pinned) | No | Build from vendored source or `.container-cache/tools/` |
| Rust crates | `crates.io` (`Cargo.lock` SHA-256 checksums) | No | `cargo vendor` (`.container-cache/vendor/`) or private sparse registry |
| Release signing | OpenSSH `ssh-keygen -Y sign` / `verify` (namespace `axa-container`, Ed25519) | No | GPG or self-hosted key signing |
| Test service: PostgreSQL 19 | `docker.io/library/postgres:19-alpine@sha256:6b82e2d3451fb17269ec8993e3aaad8e02f8d729c8c207a0a3cb83a3e938b6b8` | **Flagged (`docker.io`)** | Install signed `postgresql-19` from PGDG (`https://apt.postgresql.org/pub/repos/apt`) on `deploy/base/` |
| Test service: MySQL 26.7 | `docker.io/library/mysql:26.7@sha256:625f74ddf93652d9d0f8d4ea7d741b9189554a5e96d27bb770abd0902d89c6e3` | **Flagged (`docker.io`)** | Install signed distribution MariaDB/MySQL packages on `deploy/base/` |
| Test service: Redis 8 | `docker.io/library/redis:8-alpine@sha256:7c001f908c1ff6b7cb87fabf75dce17abea4de0f4a4a1e26d94a43a7c2a4ddb2` | **Flagged (`docker.io`)** | Install signed `valkey-server` / `redis-server` from Debian main on `deploy/base/` |
| Test service: S3 (RustFS 1.1.0) | `docker.io/rustfs/rustfs:1.1.0@sha256:2b7ab5b97481d4670de29826b09999ec809ad94e1825cec39642023477742620` | **Flagged (`docker.io`)** | Build RustFS from source (`https://github.com/rustfs/rustfs`) and push to `zot` |
| Test service: SQL Server 2025 | `mcr.microsoft.com/mssql/server:2025-latest@sha256:8b39805405ae65bd6342cc9e848ee8fe33f7af819b85899654610c368ebfb901` | No (`mcr.microsoft.com`) | External SQL Server test instance via `AXA_TEST_MSSQL_URL` |

The development stack starts MySQL 26.7 and SQL Server 2025 on fresh
`mysql_26_data` and `mssql_2025_data` volumes. The previous `mysql_data` and
`mssql_data` volumes stay intact. To keep existing data, export it from the
old server and restore it into the new one before switching your service.

> **Why test services still reference `docker.io`:** Upstream official builds of
> PostgreSQL, MySQL, Redis, and RustFS are published on Docker Hub. Every
> reference is fully qualified, pinned by SHA-256 index digest, and flagged
> above with a rebuildable non-Docker alternative. Axa's own service template
> container image (`templates/service-template/Containerfile`) uses zero
> Docker Hub or Google images.

## Runtime permissions beyond defaults

| Workload | User | Read-only rootfs | Caps dropped | Extra permissions and reason |
|---|---|---|---|---|
| `service-template` runtime | `65532:65532` | Yes | `ALL` | Writable `/tmp` tmpfs only; mount durable volumes explicitly if needed |
| `redis` (compose) | `999:999` | Yes | `ALL` | Writable `/tmp` tmpfs + `/data` volume |
| `zot` (compose) | upstream default | Yes | `ALL` | Writable `/tmp` tmpfs + `/var/lib/registry` volume |
| `postgres`, `mysql`, `s3`, `mssql` (dev/test compose) | upstream default | No | default | Upstream entrypoints initialize data-directory ownership on first boot; `no-new-privileges`, loopback `127.0.0.1`, CPU/memory/PID limits enforced |

## Security updates and CI portability

- The repository maintainer owns updating pinned base digests, Rust toolchain
  checksums, `cargo-auditable` checksums, and reviewing any unfixed findings.
- All build, test, scan, sign, verify, publish, cache, and digest-check steps
  live in `bin/` and `templates/service-template/bin/`, so GitLab CI, Forgejo
  Actions, Woodpecker CI, or a local workstation can run them unchanged.
- Contributors build and test without registry credentials.

## Independence test evidence

The 26 December 2026 run used two directories on one Mac. Its smoke test did
not measure DNS, effective capabilities, response bodies or stored data. No
second-host pass was established. Rerun the revised checks before recording a pass.
Keep the logs, archive manifest, platform and source revision together.

`bin/container-test` now checks peer DNS with a second container, reads the CA
bundle and zone data, checks effective capabilities, verifies the read-only flag
and compares a volume marker across restart. This checks the mount, not application
write permissions. The local transfer rehearsal requires both tags to be gone
before loading. Run verification and smoke tests again on a separate host for
the transfer requirement.

Weekly jobs select the latest published OCI assets independently of the current
build. They compare the archive checksum and the embedded OCI manifest digest
before scanning. A library without published archives explicitly skips that step.
CycloneDX here inventories locked dependencies, including build and test packages.
Trivy reports the Rust packages detected in the runtime binary.

The revised smoke test passed on 27 December 2026 on Linux ARM64 under rootless
Podman. Trivy reported 108 Rust packages and zero blocking findings using the
23 December CISA catalog. The tested OCI manifest was
`sha256:8dcd4d3585f744ed138f8bdb7a94d7b6c1ceecf3815170d07160a961e309ff36`.
Podman omitted `HEALTHCHECK` from the OCI export. Configure probes at deployment.
This run did not test a second host.
