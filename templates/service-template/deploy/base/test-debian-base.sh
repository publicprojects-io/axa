#!/bin/sh
# Smoke-test the shared minimal Debian base image built by build-debian-base.sh.
# Usage: sh deploy/base/test-debian-base.sh [tag]
set -eu

image_tag=${1:-localhost/axa-debian-base:stable}

podman run --rm \
  --user 65532:65532 \
  --read-only \
  --cap-drop=ALL \
  --security-opt=no-new-privileges \
  --network=none \
  --memory=64m \
  --memory-swap=64m \
  --cpus=1 \
  --pids-limit=16 \
  "$image_tag" \
  sh -eu -c '
    test "$(id -u)" -eq 65532
    test "$(id -g)" -eq 65532
    test -s /etc/ssl/certs/ca-certificates.crt
    test -d /usr/share/zoneinfo
    test -s /etc/axa-base-packages.tsv
    echo "base ok: $(wc -l < /etc/axa-base-packages.tsv) packages recorded"
  '
