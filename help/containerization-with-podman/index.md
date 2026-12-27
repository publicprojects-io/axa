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
| Test service: MySQL 8.4 | `docker.io/library/mysql:8.4@sha256:40cbe63f35f4ebcf8261d4bf3eceabce8a7d0043fef38b36315206a0c91a60ea` | **Flagged (`docker.io`)** | Install signed distribution MariaDB/MySQL packages on `deploy/base/` |
| Test service: Redis 8 | `docker.io/library/redis:8-alpine@sha256:7c001f908c1ff6b7cb87fabf75dce17abea4de0f4a4a1e26d94a43a7c2a4ddb2` | **Flagged (`docker.io`)** | Install signed `valkey-server` / `redis-server` from Debian main on `deploy/base/` |
| Test service: S3 (RustFS 1.0.6) | `docker.io/rustfs/rustfs:1.0.6@sha256:ee717072290bec9b11abfc0365f8310b00df1cd9b3639943edae47bdef05044a` | **Flagged (`docker.io`)** | Build RustFS from source (`https://github.com/rustfs/rustfs`) and push to `zot` |
| Test service: SQL Server 2022 | `mcr.microsoft.com/mssql/server:2022-latest@sha256:aa8b3d8c1fcfbc2613c30c9f47df4cdb83cca7d1af3793809be23d9268dc8aff` | No (`mcr.microsoft.com`) | External SQL Server test instance via `AXA_TEST_MSSQL_URL` |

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

## Independence test record

Executed `2026-12-26` on macOS `arm64` (rootless Podman, Trivy `0.77.0`) via
`CARGO_RESOLVER_INCOMPATIBLE_PUBLISH_AGE=allow templates/service-template/bin/container-test-independence --local-axa`.

| Step | Check | Status | Notes |
|---|---|---|---|
| 1 | Clean build, runtime test, and scan with Docker CLI and Docker/Google registries blocked | **PASS** | Built `localhost/service-template:0.1.0-linux-arm64` (`FROM scratch`, static MUSL + `cargo-auditable` `.dep-v0` verified via `readelf`), passed `bin/container-test` (`65532:65532`, read-only rootfs, `--cap-drop=ALL`, `no-new-privileges`, secret mount zero leakage, `/_health/{live,ready,startup}`, in-container `health --ready`, security headers, RFC 9457 `404`, persistent volume restart, `SIGTERM` exit `0`), and passed Trivy `0.77.0` scan via `ghcr.io/aquasecurity/trivy-db:2` (`108` `rustbinary` packages, `0` vulnerabilities/secrets/misconfigurations). |
| 2 | Cache pinned inputs and rebuild offline (`--no-cache --pull=never --network=none`) + offline scan | **PASS** | Cached pinned Fedora 43 base image, 39 GPG-verified RPMs, SHA-256-verified Rust `1.101.0` + musl std + `cargo-auditable` `v0.7.8`, and `cargo vendor` crates. Rebuilt offline with all registries blocked (`location = "*"`, `blocked = true`): manifest `sha256:c419a84c8ff5e3ce8d7cac237c41eabbaa08fbcb00a6b451d8892c4f7bb5660a`, `service-template-0.1.0-linux-arm64.oci.tar` (`3,870,720` bytes), `158` CycloneDX components. Offline Trivy scan passed (`108` `rustbinary` packages, `0` blocking findings). |
| 3 | Ed25519 sign, tamper rejection, transfer, delete local tags, offline verify, `podman load`, and smoke test | **PASS** | Signed `RELEASE-MANIFEST.json` with an independent Ed25519 key (`ssh-keygen -Y sign -n axa-container`), confirmed tampered manifest rejection, copied bundle to isolated dir, deleted local tags, verified signature + archive/inner blob/SBOM/provenance SHA-256 offline with all registries blocked, loaded via `podman load`, and passed `bin/container-test`. |
| 4 | Scope and remaining dependencies | **RECORDED** | Native `linux/amd64` was not executed on this `arm64` host (CI runs on `ubuntu-latest` x86-64). Remaining build-time dependencies (zero Docker/Google): `registry.fedoraproject.org`, `static.rust-lang.org`, `github.com/rust-secure-code/cargo-auditable`, `crates.io`, and `ghcr.io/aquasecurity/trivy-db:2` (each has a replacement listed in the inventory above). |
