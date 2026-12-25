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

The lease guard now accepts the time the relay actually inserts the lease.
The hold guard counts 24 elapsed hours across daylight saving changes.
The new relay refuses the older guards at boot. The built-in loop keeps
reporting in while it marks a publish, records the outcome and returns
untried events. A custom loop must still call `heartbeat` throughout a batch.

## Job queues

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
A newly started instance has no way to know the release order.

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
