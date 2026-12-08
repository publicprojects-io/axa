# Faster test automation · 7 December 2026

**For faster pull requests, parallelize the semver comparisons on large changes. For faster local edits, select the affected package and test binary.** These solve different delays. On the 0.25.0 release merge, semver finished 20m 21s after the next required job. On this Mac, rerunning one SQLite queue regression took 0.29–0.33s.

## Where CI time goes

I sampled four successful GitHub Actions runs from 6 December. Elapsed time is workflow creation to completion. The last column is the difference between completion of semver and the last other prerequisite of the required `check` job. It bounds how much speeding up semver alone could have saved on that run, assuming the other jobs finished at the same times.

| Run | Workflow elapsed | Semver job | Last other prerequisite | Gap |
|---|---:|---:|---|---:|
| [0.25.0 release PR](https://github.com/publicprojects-io/axa/actions/runs/47691584915) | 31m 06s | 30m 58s | All-features tests | 24m 10s |
| [0.25.0 release merge](https://github.com/publicprojects-io/axa/actions/runs/47697260922) | 26m 41s | 26m 34s | Default, queue and SQLx tests | 20m 21s |
| [Hardening merge](https://github.com/publicprojects-io/axa/actions/runs/47649152672) | 22m 59s | 22m 50s | Lint | 15m 42s |
| [Croner dependency PR](https://github.com/publicprojects-io/axa/actions/runs/47697572849) | 8m 29s | 5m 26s | MySQL tests | 47s |

### 1. Split large semver runs by measured crate cost

The release-merge log contains 31 completed comparisons totaling 1,496.6s. The root crate took 180.0s, `axa-test` took 81.0s, and the Postgres and MySQL SeaORM crates took 77.4s and 75.1s. The tool built both current and published baselines even for crates whose versions had just increased. Skipping those comparisons on the strength of a version bump would remove checks that ran on this release. [Release semver log](https://github.com/publicprojects-io/axa/actions/runs/47697260922/job/146232957720) · [Crate and feature selection](../../../bin/semver)

Pilot three parallel jobs for release-sized selections. Use the existing changed-crate list, unpublished-crate exclusions, fallback for a missing base, and root feature list. Assign each comparison once, longest measured first, placing it on the least-loaded job. Replaying the 31 observed durations gives job loads of **8m 15s to 8m 21s** before runner startup, cache transfer, or duplicated builds. This is a scheduling estimate. Separate runners can lose dependency reuse and spend more aggregate runner time.

Keep small changes on one runner initially. The Croner PR compared four packages and had only 47s of headroom. Before enabling the split, compare the union of selected packages and features with the current script on a release, a root-only change, a dependency change, and an unknown base. Make the aggregate status wait for every selected comparison. [Dependency PR semver log](https://github.com/publicprojects-io/axa/actions/runs/47697572849/job/146233960866) · [Required status](../../../.github/workflows/ci.yml#L624)

### 2. Measure build and link time before adding test shards

On the release merge, Cargo spent **3m 28s** building the default nextest run. Nextest then ran 1,337 tests across 85 binaries in **22.54s**. Distributing an already-built set of tests can recover at most those 22.54s from this invocation. Rebuilding it on each shard would duplicate the larger cost. The project already combines integration modules in one binary where process isolation permits, uses lighter dependency debug information, and runs nextest in CI. [Default test job log](https://github.com/publicprojects-io/axa/actions/runs/47697260922/job/146232957627) · [Integration test layout](../../../tests/main.rs) · [Cargo profiles](../../../Cargo.toml#L305)

Capture Cargo build timings for the default and all-features jobs on a cache hit and a miss. Compare the longest compilations and links, cache restore time, and actual test time. Use that breakdown to choose a build or cache change. Retain the separate doctest and custom `cli_exit` commands when comparing inventories. Keep the no-database and single-adapter feature sets, which compile different tests. [CI selections](../../../.github/workflows/ci.yml#L199) · [Nextest configuration](../../../.config/nextest.toml)

### 3. Make the local edit loop narrow and repeatable

These are complete command wall times from two successive runs per command on a single Apple Silicon Mac with Rust 1.100.1, an existing target directory and the machine's configured kache runner. Both rounds passed. They are development-loop measurements, not clean Linux build estimates.

| Command | First | Second | Coverage of this check |
|---|---:|---:|---|
| `cargo test --locked --workspace --all-features` | 100.66s | 67.61s | Workspace, harness tests and doctests |
| `make test-fast` | 59.73s | 38.35s | Workspace nextest, all-features doctests and custom CLI harness |
| `cargo test --locked -p axa-sqlite-job-queue --test sqlite` | 9.51s | 5.11s | 47 SQLite integration tests |
| Previous command plus `a_job_that_panics_fails_and_its_loop_carries_on -- --exact` | 0.33s | 0.29s | One named regression, confirmed as one test run |

For a full local pass, the existing `make test-fast` completed 29.26s sooner than the Cargo workspace command on their second runs. The commands ran in sequence with a shared build cache. During a queue fix, run the named test while editing, widen to its package before review, then use the workspace checks for integration. For the root crate, use the feature the test needs and a module filter on `--test main`. For fixes shared by the three engines, include their respective real-database suites. The local `test-ignored` target currently omits several of those suites. [Feature-specific verification](../../../spec/index.md#5-verification) · [Local target audit](2026-12-07.md#6-medium--the-documented-local-database-test-target-skips-most-database-suites)

### 4. Shorten real-time waits where the assertion permits it

Two SQLite schedule tests each took about 4.55s in the default CI run. Each races six replicas repeatedly while real time advances through several due times. Pilot a test fixture that makes the schedule row due, releases concurrent replicas from a barrier, and checks exactly one job per due time. Repeat for several rounds. Keep separate clock-based tests for cadence and drift. A paused Tokio clock alone cannot advance SQLite's clock. [Interval race](../../../crates/axa-sqlite-job-queue/tests/sqlite.rs#L677) · [Cron race](../../../crates/axa-sqlite-job-queue/tests/sqlite.rs#L1876)

The serial Postgres queue suite includes a deliberate 62s sleep while another transaction holds a row lock. A smaller blind sleep would weaken the assertion. Keep the real lock and test the supervision deadline with controlled worker time after observing heartbeat contention. Retain a real-clock integration check of the production stale threshold. Measure this separately from the SQLite changes because these jobs run in parallel in CI. [Postgres heartbeat test](../../../crates/axa-postgres-job-queue/tests/postgres.rs#L920)

### 5. Render only the coverage output CI consumes

The coverage job runs two instrumented suites, then invokes the report command four times for HTML, JSON, LCOV and the line floor. The workflow consumes the floor. Give CI a summary-only path and keep the existing formats for local reports. Preserve both instrumented feature sets, the filename exclusions, and the 95% threshold. Compare covered and total lines on one commit before adopting the change. The full coverage step took 114s on the release merge. Report rendering was not separately timed, so its saving is still unknown. [Coverage script](../../../bin/llvm-cov) · [CI invocation](../../../.github/workflows/ci.yml#L728)

## How to judge the pilot

Start with the semver split on the same release-sized commit. Record time to the required status, summed job minutes, time waiting for runners, and selected package/feature pairs. Repeat with warm and cold caches and an ordinary dependency change. Keep a change when it reduces the intended delay at an acceptable runner cost and preserves the check inventory. For local work, record the exact command and executed test count alongside wall time so an empty filter cannot look like a speedup.
