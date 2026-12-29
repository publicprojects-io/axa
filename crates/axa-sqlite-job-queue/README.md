# axa-sqlite-job-queue

A SQLite job queue for Axum services, from the [axa](https://github.com/publicprojects-io/axa) family: a pool of job loops with per-job-type limits, delayed jobs, priorities, a job's status by id, and recurring schedules that enqueue each due time once. It is the SQLite twin of `axa-postgres-job-queue`, with the same API, for a service on one machine.

Jobs live in one `axa_queue` table. A loop claims a job in one `UPDATE ... RETURNING`, and SQLite runs one writer at a time, so two loops, or two processes on the same file, never claim the same job. Schedules live in `axa_schedule`, and each due time becomes an ordinary job. The database runs in WAL mode, with a five-second wait for the write lock.

Use `Queue::enqueue_all` for an atomic batch or `enqueue_all_on` inside a sqlx
transaction. There a failed batch rolls back to a savepoint. A bare connection
can keep earlier inserts if a later database write fails.

A handler starts only after its job enters `running`. The worker checks
that the same attempt stored each heartbeat time. It retries a skipped
heartbeat and stops the handler before stale recovery if it cannot confirm
a renewal. It retries a skipped result or review write without calling
the handler again. Stale recovery and schedule archiving read back each
transition after triggers run, rolling back an unapplied write so the row
stays eligible for a later pass and counting only confirmed transitions.

Each scheduled job commits together with its schedule's next due time or
end. If the database skips that update, the job rolls back and the schedule
stays due.

A job row is state, and retention deletes it. A person's act on a job is a record. `cancel` and `retry` take the caller's transaction, a `by`, and a `reason`, and append the act to `axa_job_acts` with the change, so the service's own audit row commits with both. The queue reads the stored job and act together before reporting success. If a trigger skips the change or the stored rows disagree with the request, both writes roll back to a savepoint and the operation returns an error. The acts table is only ever inserted into, and its triggers refuse `UPDATE` and `DELETE`. `Queue::acts` reads a job's acts, which outlive its row.

Depend on this crate and register closures; it is not yet a feature of `axa`. See the crate documentation for usage.

## Security advisory

Releases `0.2.0` through `0.3.1` built the `libsqlite3-sys` (`0.37`) that `sqlx` `0.9.0` allowed, which has
[RUSTSEC-2026-0459](https://rustsec.org/advisories/RUSTSEC-2026-0459.html): a crafted
database and `-wal` file pair can make queries return uninitialized memory. `sqlx` `0.9.1` raises the cap to allow `libsqlite3-sys` `0.40`, resolving `RUSTSEC-2026-0459` in the workspace and in releases built with `sqlx` `0.9.1+` (`0.3.2` and later require `sqlx` `0.9.1+`). As good practice, still point the queue only at a database file your service creates and owns.

## License

See [LICENSE.md](https://github.com/publicprojects-io/axa/blob/main/LICENSE.md).
