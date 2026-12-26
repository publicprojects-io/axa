#!/bin/sh
# Build a minimal Debian base OCI image from GPG-verified Debian packages using
# mmdebstrap and Buildah — without Docker Hub or Google services.
#
# Usage:
#   sh deploy/base/build-debian-base.sh [tag]
#
# Environment:
#   DEBIAN_SUITE    default: trixie
#   DEBIAN_MIRROR   default: https://deb.debian.org/debian
#   SECURITY_MIRROR default: https://security.debian.org/debian-security
#   DEBIAN_KEYRING  default: /usr/share/keyrings/debian-archive-keyring.gpg
set -eu

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
image_tag=${1:-localhost/axa-debian-base:stable}
suite=${DEBIAN_SUITE:-trixie}
mirror=${DEBIAN_MIRROR:-https://deb.debian.org/debian}
security_mirror=${SECURITY_MIRROR:-https://security.debian.org/debian-security}
keyring=${DEBIAN_KEYRING:-/usr/share/keyrings/debian-archive-keyring.gpg}
packages_file=${script_dir}/packages.txt

command -v mmdebstrap >/dev/null 2>&1 || {
  echo "mmdebstrap is required (install mmdebstrap and debian-archive-keyring on Linux)" >&2
  exit 2
}
command -v buildah >/dev/null 2>&1 || {
  echo "buildah is required" >&2
  exit 2
}
[ -f "$keyring" ] || {
  echo "Debian archive keyring not found at $keyring" >&2
  exit 2
}

include=$(grep -vE '^[[:space:]]*(#|$)' "$packages_file" | paste -sd, -)
work=$(mktemp -d "${TMPDIR:-/tmp}/axa-debian-base.XXXXXX")
container=""
cleanup() {
  if [ -n "$container" ]; then
    buildah rm "$container" >/dev/null 2>&1 || true
  fi
  rm -rf "$work"
}
trap cleanup EXIT INT TERM

cat >"${work}/sources.list" <<EOF
deb [signed-by=${keyring}] ${mirror} ${suite} main
deb [signed-by=${keyring}] ${security_mirror} ${suite}-security main
deb [signed-by=${keyring}] ${mirror} ${suite}-updates main
EOF

echo "== mmdebstrap ${suite} (${include})"
mmdebstrap \
  --variant=minbase \
  --mode=unshare \
  --include="${include}" \
  --aptopt="Dir::Etc::Trusted=\"${keyring}\"" \
  --aptopt="Acquire::Check-Valid-Until=true" \
  "${suite}" \
  "${work}/rootfs.tar" \
  "${work}/sources.list"

echo "== assembling OCI image ${image_tag} with buildah"
container=$(buildah from scratch)
buildah add "$container" "${work}/rootfs.tar" /
buildah run "$container" -- sh -eu -c '
  dpkg-query -W -f="${Package}\t${Version}\n" | sort > /etc/axa-base-packages.tsv
  if ! grep -q "^service:" /etc/group; then
    printf "service:x:65532:\n" >> /etc/group
  fi
  if ! grep -q "^service:" /etc/passwd; then
    printf "service:x:65532:65532:service:/app:/sbin/nologin\n" >> /etc/passwd
  fi
  rm -rf /var/lib/apt/lists/* /var/cache/apt/archives/* /tmp/*
'
buildah config \
  --label org.opencontainers.image.title="axa-debian-base" \
  --label "org.opencontainers.image.description=Minimal Debian ${suite} base built with mmdebstrap and buildah" \
  --label org.opencontainers.image.licenses="MIT OR Apache-2.0 OR BSD-3-Clause OR GPL-2.0-only OR GPL-3.0-only OR OGL-UK-3.0 OR CC-BY-SA-4.0" \
  --user 65532:65532 \
  "$container"
buildah commit --format oci "$container" "$image_tag"
echo "built ${image_tag}"
