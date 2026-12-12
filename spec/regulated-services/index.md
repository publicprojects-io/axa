# Regulated services

A review, on 10 December 2026, of what a service in a hospital, a clinic, or a public
body needs from Axa before an assessor will let it go live, and of what a newcomer in
such a team meets on the way in. The work is in
[tasks T-126 to T-141](../../tasks.md#regulated-production-readiness-10-december-2026),
and the guide for services is
[Axa in regulated services](../../help/regulated-services/index.md).

## What was reviewed, and what was not

Reviewed, from this repository at `988c270`: the specification, the help guides, the
pages under `docs/`, the examples and the service template, the CI workflow, and the
one HTML page Axa serves. The quick start was typed into a new project and built.

Not reviewed: the text of any standard. The themes below are the ones that health and
government assessments commonly raise, such as clinical risk management for health
software, security rules for health records, data protection law, government control
catalogues, and accessibility rules for public bodies. Nothing here maps a requirement
to a clause, and a service must do that against the text its own regulator names. The
code was scanned for a few patterns, compared secrets, secrets in `Debug` output or
log lines, and lint exceptions, and was not audited again: the audits of 3 and 7
December 2026 are the recent ones.

## Why this has a safety case

P-2 lets one consumer justify a change when it keeps a control that a hazard log, a
regulator, or a security review holds the service to. Evidence is such a control. A
service cannot be assessed on a library whose behaviour it cannot point to, so pages
that say where each control is specified and tested, and checks that keep those pages
true, pass P-2 without a second consumer. New run-time capability does not, and waits.

## What Axa already had

| Need | State at the review |
|---|---|
| Requirements with ids, each naming its tests | In place. `spec_requirement_tests_exist_in_tree` fails when a named test is missing |
| Known gaps stated | In place, under [Verification gaps](../index.md#verification-gaps) |
| Fail closed in production | In place (P-3) |
| Records that cannot be edited | In place for job acts and outbox attempts (P-7, P-9) |
| Nothing personal in logs or metrics from Axa itself | In place (MID-10, PRM-2, AUD-2) |
| Supply chain checks on every change | In place: advisories, licences, sources, pinned actions and images, a secret scan |
| A deployment checklist | In place, as [the security checklist](../../help/security-checklist/index.md) |
| A page an assessor can start from | Missing |
| A first tutorial that works | Missing: see below |

## What the review found

### The quick start did not compile

`docs/quickstart` used `chrono`, which was not among the dependencies it listed, and
borrowed `config.server` after `AppContext::new` had taken `config`. A later step
applied `?` to `into_router`, which returns no `Result`, and named a handler that was
never defined. The page was prose with code fences, so nothing built it. A newcomer's
first ten minutes ended in a compiler error, in a project whose case rests on being
checked.

The remedy is structural, not a correction: every Rust listing in the quick start is
now a run of lines from [`examples/basic-service`](../../examples/basic-service/README.md),
which CI builds, lints, and tests, and a test fails when the two differ (T-126).

### The other pages under `docs/` named APIs that do not exist

The same fault ran through the rest of `docs/`. Each Rust listing was compiled against
this repository: 3 of the 33 in `docs/examples` built, 3 of the 7 in
`docs/configuration`, and not the one in `docs/architecture`. The pages named functions
and types Axa has never had, the token examples were invented, and the configuration
reference gave wrong defaults and left out four settings. They are corrected against the
code (T-129), by hand, once. Nothing yet stops them going stale again, and T-141 is the
check that would.

### No page for an assessor

The controls were all specified, across 1,300 lines and forty crates. Nothing gathered
them by the question an assessor asks, said which were Axa's and which the service's,
or said plainly what Axa is not. The guide does (T-127), and a test keeps each
requirement it cites present in the specification (T-128).

### The page Axa serves had no landmark and no fallback

The Swagger UI page from `axa-openapi-docs` named its language, and had no `main`
landmark and nothing for a reader whose browser runs no scripts. OAP-10 adds both
(T-130). The viewer inside is Swagger UI, and its accessibility is not Axa's to state.

### The documentation index repeated itself and left out the production pages

`docs/README.md` listed the quick start three times, eleven of the twenty upgrading
guides, and none of the security checklist, key rotation, or post-quantum pages. It is
now ordered as try, learn, adopt, run, upgrade (T-131).

### No bill of materials, and a release script outside the repository

Procurement in health and government increasingly asks for a bill of materials in a
standard format, and an assessor asks how a published crate relates to the source that
was reviewed. The owner approved `cargo-cyclonedx` on 10 December 2026. `bin/sbom` writes
a CycloneDX document for `axa` with every feature, CI makes it on every change, and a
workflow attaches it to a release when a version tag is pushed (T-132). The publish
script, which was in the maintainer's own files, is `bin/publish` (T-133). On 12 December
2026 the owner decided that a release is published from CI with crates.io trusted
publishing, from a tag signed with a key named in `.github/allowed_signers`, after the
owner approves the run in the `release` environment. No long-lived crates.io token is
used. The first release made this way is the next one.

## Open, and why each waits

| Gap | Why it matters here | Why it is not done | Task |
|---|---|---|---|
| Fixes go into the newest minor only | A validated system cannot take a breaking minor to get a security fix. This is the largest barrier to adoption the review found | Decided on 10 December 2026: no support window before 1.0, stated plainly in `SECURITY.md`, the roadmap, and the guide. A second release line for each fix is a standing cost while minors still break. Open again near 1.0 | T-134 |
| The API documentation page loads its viewer from a public CDN | Clinical networks often block it, and a third-party script on a service's origin needs a justification | Serving the viewer from the service means vendoring its files or a new dependency | T-135 |
| No FIPS 140 build is documented or tested | Some government buyers require a validated module | [What it takes](../../help/fips-140/index.md) is written down, and one build was made by hand. A build and a CI job wait for a consumer under P-2 | T-136 |
| A boot refusal prints in Rust's debug form, `Error: Message("...")` | The person reading it at 3 a.m. is an operator, not a Rust programmer | Built after the 0.26.1 release: `cli::exit_code` (CLI-16). The quick start, `examples/basic-service`, and the template take it up when a release carries it | T-137 |
| The service template has no security policy, hazard log, or threat model to fill in | A team that starts from the template starts without the documents its assessment needs | Which documents, and how much of each, should come from a consumer that has been through an assessment | T-138 |
| The listings under `docs/` are not built in CI | They were wrong for weeks without a failing check, and a team that copies one loses trust in the rest | Built after the 0.26.1 release: `bin/docs-listings` compiles them in CI. The pages under `help/` are a separate pass | T-141 |
| Axa is not on the organisation's website | A newcomer who finds the organisation does not find Axa | The site has its own specification: each string needs a translation in every locale, and each number a dated source | T-139 |
| The standards were not read | The guide's themes are from general knowledge of what assessments ask | It needs someone with the texts, and ideally an assessor's review of the guide | T-140 |

## What not to add

- **A claim of compliance, a badge, or a mapping to clauses.** A standard is met by an
  organisation for a deployed system. A library that claims it invites a service to
  skip its own assessment.
- **An audit log of a service's records.** Axa does not know what a record is, who may
  read it, or what counts as access. P-9 already lets a service's audit row commit with
  each outcome Axa records.
- **Encryption of a service's tables.** That is the database's, or the service's, with
  its own key management.
- **Consent, data classification, or retention policy.** Each is a decision about
  meaning, which stays in the service.
- **Accessibility helpers for a service's pages.** A design system does this, and Axa
  serves JSON. Its part is stable error codes and field errors a page can present.

## Sources

None were read for this review beyond this repository. The guide links to the pages
in it that each row rests on.
