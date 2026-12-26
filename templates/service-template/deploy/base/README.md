# Shared minimal Debian base recipe

This directory keeps a version-controlled, reproducible recipe for building a
minimal Debian (`trixie`) OCI base image using `mmdebstrap` and `buildah` from
GPG-verified Debian archives (`deb.debian.org` and `security.debian.org`) with
no Docker Hub or Google dependencies.

The default `../../Containerfile` builds directly from Fedora 43
(`registry.fedoraproject.org/fedora:43`, digest-pinned) into `FROM scratch`.
Use this recipe when you want a shared Debian base across multiple services or
need an internal Debian mirror (`DEBIAN_MIRROR` / `SECURITY_MIRROR`).

## Rebuild and test

On a Linux host with `mmdebstrap`, `buildah`, and `debian-archive-keyring`:

```sh
sh deploy/base/build-debian-base.sh localhost/axa-debian-base:stable
sh deploy/base/test-debian-base.sh localhost/axa-debian-base:stable
podman build --format oci -f deploy/base/Containerfile.rust-builder \
  -t localhost/axa-rust-builder:local deploy/base
bin/container-build --builder-image localhost/axa-rust-builder:local
```

Package versions installed into the base image are recorded in
`/etc/axa-base-packages.tsv`.

## Replacing Docker Hub test services

For `podman-compose.yml` services whose upstream official images live on
`docker.io`, install the signed distribution packages onto this base image
instead:

- **PostgreSQL 19**: `postgresql-19` from the GPG-verified PGDG archive
  (`https://apt.postgresql.org/pub/repos/apt`).
- **Redis-compatible cache**: `valkey-server` (or `redis-server`) from Debian
  main.
- **MySQL 8.4**: distribution MariaDB or Oracle MySQL signed packages.

## Security-update ownership

The service maintainer owns rebuilding this base image when Debian publishes
security updates for any package listed in `packages.txt`, and updating the
pinned builder image digest in `../../Containerfile`.
