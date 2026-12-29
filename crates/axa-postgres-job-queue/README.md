# axa-postgres-job-queue

A Postgres job queue for Axum services, from the [axa](https://github.com/publicprojects-io/axa) family: a pool of job loops with per-job-type limits, delayed jobs, priorities, a job's status by id, and recurring schedules that enqueue each due time once across replicas.

Jobs live in one `axa_queue` table and are claimed with `FOR UPDATE SKIP LOCKED`, so no broker is needed. Schedules live in `axa_schedule`, and each due time becomes an ordinary job, so retries, status, limits, and recovery are the queue's.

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

A job row is state, and retention deletes it. A person's act on a job is a record. `cancel` and `retry` take the caller's transaction, a `by`, and a `reason`, and append the act to `axa_job_acts` with the change, so the service's own audit row commits with both. The queue reads the stored job and act together before reporting success. If a trigger skips the change or the stored rows disagree with the request, both writes roll back to a savepoint and the operation returns an error. The acts table is only ever inserted into, and its triggers refuse every change. `Queue::acts` reads a job's acts, which outlive its row.

Enable it through the `queue` feature of `axa`, which adds the `BackgroundWorker` trait over it, or depend on this crate alone and register closures. See the crate documentation for usage, and the [guide](https://github.com/publicprojects-io/axa/blob/main/help/background-jobs/index.md) for what a service changes.

## License

See [LICENSE.md](https://github.com/publicprojects-io/axa/blob/main/LICENSE.md).
