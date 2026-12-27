# Release checklist

A crate cannot be unpublished, only yanked, and a new crate name is claimed for good.
Get the user's explicit go-ahead first, and name any crate being published for the
first time, because that is a scope decision rather than a mechanical step.

## 1. Decide what ships

Compare crates.io with the repository. A version in `Cargo.toml` does not prove it was
published.

```sh
git tag | tail -3
for crate in crates/*; do
  echo "$crate: $(git diff --stat "$LAST_TAG" HEAD -- "$crate" | tail -1)"
done
```

- A subcrate with code changes since its published version needs a new version. Doc
  comments alone do not.
- Update each changed subcrate's version in its own `Cargo.toml` and in the root
  `Cargo.toml`, which depends on them by version.
- A subcrate with no changes is not republished.
- Run `make semver` before choosing versions: it names a crate whose API changed while
  its version is still the published one. It misses a changed return type, so also read
  `git diff "$LAST_TAG" HEAD -- crates/*/src | grep '^[-+] *pub '`.
- After the release, take any crate that was held, and is now published, out of
  `unpublished` in `bin/semver`. CI checks only the crates a change touches, so run
  `make semver`, which checks every one.

## 2. Prepare

- Move `[Unreleased]` in `CHANGELOG.md` under the new version, and name each crate
  covered, in the intro of that section.
- Update the upgrade guide for anything a service must act on.
- Update versions in `README.md`, `llms.txt`, `llms.json`, and the guides.
- Make sure `skill/axa-skill/SKILL.md` describes the new version.

## 3. Verify

Publish only from a commit where everything in section 5 of `spec/index.md` has passed.

1. Commit and push, and wait for CI on that exact commit: `check`, `supply chain`,
   `workflow audit`, and `secret scan` must all pass. CI is the only place the full
   Postgres and Redis suite is sure to have run.
2. Fetch, and confirm that `HEAD` equals `origin/main` and the tree is clean.
3. Dry-run every crate going out, naming each with `-p`. Cargo resolves unpublished
   workspace members in this mode:

```sh
cargo publish --dry-run -p axa-environment -p axa-postgres-sqlx -p axa -p ...
```

## 4. Publish

[`bin/publish`](../../../bin/publish) does this section and the tag in section 5.
`bin/publish --list` shows the order. The owner runs `bin/publish --tag <commit>` with
the commit CI passed on: it signs the tag and pushes it, which starts
`.github/workflows/publish.yml`. Approve its run in the `release` environment; it checks
the signature, the commit, and CI, and publishes with a crates.io token from trusted
publishing. A crate added since the last release needs `bin/trusted-publishing` first,
with a crates.io token that has the trusted-publishing scope. If the workflow cannot
publish, `bin/publish --local [--allow-publish-age] <commit>` requires the full commit
id at clean, current main. It checks the latest main push run for that commit with
`gh`, signs and verifies the local tag, publishes from the owner's machine and
pushes the tag. A retry verifies the existing tag again. The rest of this section is what it does and
why, and how to recover when it stops: a failed run of the workflow can be run again,
as published crates are skipped.

Subcrates publish before `axa`, because it depends on them by version. `axa-postgres-job-queue` is
one of them, as the `queue` feature needs it. `axa-problem` goes before `axa-idempotency-key`, `axa-paseto-auth`, `axa-request-rate-limit`, and `axa-accepts-version-negotiation`, which
depend on it. No other subcrate depends on another, so the rest can go in any order.
`axa-test` is the one crate that depends on `axa`, so it publishes after `axa`.

Until the SQLite adapter crates (`axa-sqlite-sqlx`, `axa-sqlite-seaorm`, and
`axa-sqlite-diesel`) are published for the first time (`RUSTSEC-2026-0459` was retired
in the workspace once `toasty` `0.12` unlocked `sqlx` `0.9.1` and `libsqlite3-sys`
`0.40`), keep `axa-sqlite-job-queue`'s README advisory note current for `0.2.0`–`0.3.1`
and `0.9.1+`. If the SQLite adapter crates are not yet being published in this release,
keep them out of the published `axa` by publishing from the tagged commit with the
`sqlite-*` features and their dependencies removed from the root `Cargo.toml` in the
working tree only (`cargo publish -p axa --allow-dirty`), then restore `Cargo.toml`
and document that in the CHANGELOG. If publishing them for the first time, remember to
take them out of `unpublished` in `bin/semver` after they are live on crates.io.

`axa-pagination` and `axa-offset-pagination` are retired, as Axa 0.9 removed offset
paging. Never publish either again.

**crates.io limits new crates.** After a small burst, each new name waits about ten
minutes, and the 429 names the time to retry. Existing crates are not held back. A
partial publish is a normal state to recover from:

- Publish the existing crates first where you can, then the new ones.
- Run a loop that retries on a 429 and stops on any other error, with `axa` last.
- A new crate that depends on `axa`, such as `axa-test` was in 0.10.0, must not wait
  behind it. Hold `axa` until the 429's retry time has passed, then publish `axa` and
  that crate back to back. In 0.10.0, `axa` went out nine minutes before `axa-test`,
  and a service following the upgrade path in the CHANGELOG found no `axa-test`.
- Tell other sessions only once every crate is in the index.
- Do not treat the shell's exit code as the result. Read cargo's output, and check the
  crates.io index for each crate.

## 5. Finish

- `bin/publish --tag` made and pushed the signed tag. Check it:

```sh
git -c gpg.ssh.allowedSignersFile=.github/allowed_signers tag -v vX.Y.Z
```

- Once every crate is published, `.github/workflows/publish.yml` makes a GitHub release
  of that name with the bill of materials from `bin/sbom`. Check that it ran.
- Build a fresh project against the published crates, with `axa = "=X.Y.Z"` and the
  features you changed, and run `cargo check`.
- Start a new `## [Unreleased]` section in `CHANGELOG.md`.
- Tell any other session working here that main is free, with the commit and the crates.
