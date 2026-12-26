# Self-hosted replaceable OCI registry (zot)

[Project Zot](https://zotregistry.dev/) is an OCI-native registry that can serve
as the primary registry for container releases without Docker Hub or Google
Artifact Registry.

## Run locally

```sh
podman-compose -f deploy/zot/podman-compose.yml up -d
```

The registry binds to `127.0.0.1:5000` only, runs with a read-only root
filesystem, drops all Linux capabilities, and enables `no-new-privileges`. For
production, place it behind TLS termination with authentication enabled and
restrict pushes to maintainer/release credentials.

## Publish a verified release

```sh
bin/container-publish \
  --registry 127.0.0.1:5000/services \
  --allowed-signers /path/to/allowed_signers \
  --signer you@example.org \
  target/containers
```

Always retain the portable `.oci.tar` archive, `.cdx.json` SBOM,
`.provenance.intoto.json`, `RELEASE-MANIFEST.json`, and
`RELEASE-MANIFEST.json.sig` so any release can be verified, restored, or
migrated to another registry without pulling from this one.
