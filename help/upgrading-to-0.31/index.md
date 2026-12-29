# Upgrading to Axa 0.31

For a service on 0.30, set `axa = "0.31"` and, if used, `axa-test = "0.22"`.
Services using the outbox or job queues should check their migrations before
deploying new workers. The minimum Rust version remains 1.99.

## Postgres outbox

Run the new `axa::outbox::SETUP_STATEMENTS` in order in one transaction as
the schema owner before using `Outbox::connect_existing`. `Outbox::connect`
does this at boot. Allow time for rebuilding `axa_outbox_owed_line` on large
backlogs. The migration changes the index and guard functions and leaves
the event and attempt records intact. A second run keeps the new index.

Stop older relays before migration. With the original 0.6.0 setup, a
pre-0.6.0 relay restarting with `Outbox::connect` can put the old lease
guard back and block new claims. Stop that relay and repeat setup to recover.

When deploying the versioned guards, rerun setup even on a 0.6.0 database.
Setup also updates the triggers that maintain `axa_outbox_owed`. They check
each required change to the working table. A relay now refuses an attempt
trigger that only checks a row count, as a trigger that returns the old row
can report success without changing the state. Run setup again if
`connect_existing` reports `axa_outbox_events_owe` or `axa_outbox_attempts_follow`.
The migration moves the triggers to the new functions and reserves the old
function signatures, including `axa_outbox_owed_guard_v2()` from the
earlier development build. An older binary running its own setup fails with
Postgres error `42P13` and leaves the new guards intact. Upgrade that binary
before restarting it. For a rollback, check that the older binary can use
`Outbox::connect_existing` against the migrated schema before switching traffic.

The lease guard now accepts the time the relay actually inserts the lease.
The hold guard allows up to 24 elapsed hours from the statement that sets
the hold, even across daylight saving changes. If `connect_existing` reports
`axa_outbox_owed_guard` or `axa_outbox_owed_refuse_truncate`, rerun setup.
Earlier relays measured the delay from the start of the transaction,
so a slow decision could leave the event due again immediately.
The new relay refuses the older guards at boot. The built-in loop keeps
reporting in while it marks a publish, records the outcome and returns
untried events. In a custom loop, keep the claiming `Outbox` or a clone for
`publishing`, `heartbeat` and outcomes. Call `heartbeat` throughout the batch.
A separately opened relay cannot report on those claims. Roll back the
transaction if any outcome fails.

Check that the consumer can read `axa_inbox.event_id` to verify duplicates.
If `inbox::seen` fails, roll back and leave the event unacknowledged.

## Job queues

Check that the database role used for `cancel` and `retry` can read both
`axa_queue` and `axa_job_acts`. On Postgres and MySQL a role used only for
operator actions may need additional `SELECT` privileges. The queue now
reads the job and its new act back before releasing the savepoint. A
mismatch rolls both writes back and returns an error. No new columns are
required for the check.

For Postgres and SQLite, check the unique indexes on `axa_queue` before
deployment. On Postgres inspect `pg_indexes` for the service schema. On
SQLite inspect `sqlite_schema` for indexes whose `tbl_name` is `axa_queue`.
Compare `axa_queue_unique` with the definition in the engine's
`SETUP_STATEMENTS`. Its keys are `name`, `coalesce(tenant, '')` and
`unique_key`. It applies only to a non-null key with status `queued` or
`running`. A second unconditional index on the same keys can also prevent
a completed job's key from being reused.

If the check fails, pause writers, check for duplicate active keys and
review any conflicting indexes with the schema owner. Resolve duplicates
before replacing an incorrect index in a migration. Rerunning setup alone
leaves a same-named index in place. Check the result with `Queue::check`
before resuming workers. Review any work that relied on a returned ID
while the broader index was present.

On all three engines, the first successful sync of a schedule by a new
queue instance may change its interval or cron pattern. Subsequent ticks
skip a definition that has since changed. Stop old binaries before changing
the cadence, and avoid restarting a superseded version during deployment.
A newly started instance has no way to know the release order. On 0.31 and
0.32.0, if the replacement stops, restart a worker with the intended definition
to resume its schedule. See [Changing a schedule](../background-jobs/index.md#changing-a-schedule)
for recovery in later versions.

A job claimed during shutdown keeps its attempt number so that a late
write cannot change the next run. Its limit increases by one up to
2,147,483,647, the largest representable attempt number. At that ceiling
a return cannot add another try. Very short backoffs now double beyond the
sixteenth doubling until they reach the documented cap.

## Idempotent requests

No schema change is needed. A new claim gets its lease after waiting for
the row lock. If the database takes at least half a lease to confirm the
new deadlines, the layer answers `503 idempotency_unavailable` before
running the handler. Retry with the same key. A committed claim may hold
the key until its lease ends.
