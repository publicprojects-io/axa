# Background jobs and schedules

`axa-postgres-job-queue` is the Postgres job queue behind the `queue` feature. It runs jobs in a
pool of loops, delays and orders them, says where each job is, and queues jobs on a
schedule. This guide says how a service uses each part, and what it must decide.

## Registering and queuing

A job type is a `BackgroundWorker`. Register each one on the queue, and queue a job
with `perform_later`, which follows `WORKER_MODE`:

```rust
# use std::{sync::Arc, time::Duration};
# use axa::{AppContext, Result, queue::{Queue, QueueOptions}, worker::BackgroundWorker};
# #[derive(serde::Serialize, serde::Deserialize)]
# struct Args { id: u64 }
# struct ReportWorker;
# #[async_trait::async_trait]
# impl BackgroundWorker<Args> for ReportWorker {
#     fn build(_: &AppContext) -> Self { Self }
#     async fn perform(&self, _: Args) -> Result<()> { Ok(()) }
# }
# async fn example(mut ctx: AppContext, uri: String, id: u64) -> Result<()> {
let mut queue = Queue::connect(&uri, QueueOptions::default()).await?;
queue.register(ReportWorker::build(&ctx));
ctx.queue_provider = Some(Arc::new(queue));

ReportWorker::perform_later(&ctx, Args { id }).await?;
ReportWorker::perform_in(&ctx, Args { id }, Duration::from_mins(10)).await?;
# Ok(())
# }
```

To queue a job with the record it is about, use the caller's transaction:

```rust
# use axa::{AppContext, Result, queue, worker::BackgroundWorker};
# #[derive(serde::Serialize, serde::Deserialize)]
# struct Args { id: u64 }
# struct ReportWorker;
# #[async_trait::async_trait]
# impl BackgroundWorker<Args> for ReportWorker {
#     fn build(_: &AppContext) -> Self { Self }
#     async fn perform(&self, _: Args) -> Result<()> { Ok(()) }
# }
# async fn example(pool: sqlx::PgPool, id: u64) -> Result<()> {
let mut transaction = pool.begin().await?;
// ... write the record ...
queue::enqueue_on::<ReportWorker, _, _>(&mut *transaction, &Args { id }).await?;
transaction.commit().await?;
# Ok(())
# }
```

`queue::job::<W, _>(&args)?` builds a job you can delay with `run_in` or `run_at`, put
ahead of others with `priority`, or give a `timeout`, and then queue with
`queue::enqueue_job_on` or `Queue::enqueue_job`. `Queue::enqueue_all` queues a batch in
one transaction, so all or none.

## One job at a time per key

`unique` names a key, and while a job of the same type, tenant, and key is queued or
running, queuing another adds nothing and answers the id of the one there:

```rust
# use axa::{AppContext, Result, queue::{self, Queue}, worker::BackgroundWorker};
# #[derive(serde::Serialize, serde::Deserialize)]
# struct Args { id: u64 }
# struct SyncWorker;
# #[async_trait::async_trait]
# impl BackgroundWorker<Args> for SyncWorker {
#     fn build(_: &AppContext) -> Self { Self }
#     async fn perform(&self, _: Args) -> Result<()> { Ok(()) }
# }
# async fn example(queue: &Queue, id: u64) -> Result<()> {
let job = queue::job::<SyncWorker, _>(&Args { id })?.unique(format!("sync:{id}"));
let first = queue.enqueue_job(&job).await?;
assert_eq!(queue.enqueue_job(&job).await?, first, "already queued");
# Ok(())
# }
```

The first job's arguments, priority, and time stand. Once it completes, fails, is
cancelled, or goes to review, the key is free again. A unique index holds to this, so it
holds across replicas, and against a job queued in a transaction that has not yet
committed. A key is a code, at most 200 characters with no line breaks, and is kept on
the row, so put an id in it, never personal data.

## Retries

A job gets one attempt unless its worker's `max_attempts` says more, because a retry
repeats its work. Each retry waits about twice as long as the last, from the queue's
`retry_backoff`, up to an hour, spread at random over the upper half of that wait, so a
hundred jobs that failed in the same outage do not all come back in the same second.

A job told when to come back, such as by a `429` or `503` with `Retry-After`, says so:

```rust
# use std::time::Duration;
# use axa::{Error, Result};
use axa::queue::RetryAfter;

# fn example(status: u16, asked: Option<Duration>) -> Result<()> {
// `asked` is what the answer's `Retry-After` said, if it had one.
if status == 429 {
    let delay = asked
        .unwrap_or(Duration::from_secs(60))
        .max(Duration::from_secs(1))
        .min(Duration::from_hours(1));
    let later = RetryAfter::new(delay, "the receiver is rate limiting")?;
    return Err(Error::RetryAfter(later));
}
# Ok(())
# }
```

`RetryAfter::new` refuses a delay under a second or over an hour, so hold one that another
service chose within that, as here, or the job fails with that mistake. It still counts as an attempt, so a job
with none left fails as any other.

## How many at once

`QueueOptions::workers` is how many job loops a process runs, so the most jobs it runs
at once. It is 2 by default. To keep one job type below that, so that a slow report
cannot take every loop:

```rust
# use axa::{AppContext, Result, queue::Queue, worker::BackgroundWorker};
# #[derive(serde::Serialize, serde::Deserialize)]
# struct Args { id: u64 }
# struct ReportWorker;
# #[async_trait::async_trait]
# impl BackgroundWorker<Args> for ReportWorker {
#     fn build(_: &AppContext) -> Self { Self }
#     async fn perform(&self, _: Args) -> Result<()> { Ok(()) }
# }
# fn example(queue: &mut Queue) {
queue.limit::<_, ReportWorker>(1);
# }
```

A limit counts jobs in this process. Three worker processes with a limit of one may run
three reports at once. Work that must never overlap anywhere needs a lock of its own,
such as a unique constraint or an advisory lock.

## Time limits

A job has no time limit unless you give it one. Set one on the worker, and every run
of its jobs past it is stopped and counted as failed, with `timed out after` and the
limit as its error:

```rust
# use std::time::Duration;
# use axa::{AppContext, Result, worker::BackgroundWorker};
# #[derive(serde::Serialize, serde::Deserialize)]
# struct Args { id: u64 }
# struct ReportWorker;
# #[async_trait::async_trait]
# impl BackgroundWorker<Args> for ReportWorker {
#     fn build(_: &AppContext) -> Self { Self }
#     async fn perform(&self, _: Args) -> Result<()> { Ok(()) }
fn timeout() -> Option<Duration> {
    Some(Duration::from_mins(5))
}
# }
```

The queue retries a timed-out job only if it has attempts left. There is no
default limit, and none is taken from a schedule's interval.

In `BackgroundAsync` the timer starts after the delay. A zero timeout allows
only work ready on the first poll. A timeout drops the future at a yield point,
so keep blocking work off the runtime. Look up failures, timeouts and panics
by the returned job id in the log. This mode has no retries and loses queued
work on restart. `ForegroundBlocking` runs directly without the timer.

## Queue a batch

Use `queue.enqueue_all(&jobs)` for an atomic batch. To include a batch in a
larger change, pass a transaction opened through sqlx to
`queue::enqueue_all_on(&mut tx, &jobs)`. A savepoint keeps a failed batch
from leaving some jobs queued or losing earlier writes in the transaction.
A bare connection checks the whole batch before starting, but each successful
insert can commit before a later one fails at the database.

## A job for a tenant

A job runs outside any request, so a tenant's job must carry its tenant. Queue it with
`perform_later_for`, taking the tenant from the verified token, and implement
`perform_for` to run it in that tenant's transaction:

```rust,ignore
#[async_trait]
impl BackgroundWorker<Args> for ReportWorker {
    fn build(ctx: &AppContext) -> Self { Self { pool: ctx.db.clone() } }

    async fn perform(&self, _: Args) -> Result<()> {
        Err(axa::Error::Worker("a report is always for a tenant".into()))
    }

    async fn perform_for(&self, tenant: Option<String>, args: Args) -> Result<()> {
        let tenant = tenant.ok_or_else(|| axa::Error::Worker("no tenant".into()))?;
        let mut tx = axa::postgres_sqlx::begin_with(&self.pool, &[("app.tenant", tenant.as_str())]).await?;
        // ... the report's queries, which row-level security keeps to this tenant ...
        tx.commit().await?;
        Ok(())
    }
}

ReportWorker::perform_later_for(&ctx, tenant.as_str(), Args { id }).await?;
```

The tenant is kept in the job's row, in a `tenant` column, and `queue.job(&id)` shows
it. A worker that does not implement `perform_for` refuses a job with a tenant, and the
job fails saying so, rather than running with no tenant. Claiming is fair across jobs,
not tenants, so one tenant's many jobs can delay another's.

## Where a job is

`perform_later` and the enqueue functions return the job's id. Keep it to ask later:

| Call | What it does |
|---|---|
| `queue.job(&id)` | The job's state, attempts, priority, time limit, times, and last error. Never its arguments |
| `queue::cancel(&mut tx, &id, by, reason)` | Cancels a job that is still queued, as an act of `by`. A running job runs on |
| `queue::retry(&mut tx, &id, by, reason)` | Queues a failed job, or releases one waiting for review, for one more try, as an act of `by` |
| `queue.acts(&id)` | Every act a person did to the job, oldest first, with who, why, and when |
| `queue.counts()` | How many are ready, waiting, running, finished, failed, cancelled, or waiting for review, and how long the oldest ready job has waited |

These are library calls. A service that shows them to users exposes them through its
own routes, behind its own authorisation. A job's error text is whatever its error
said, so it is for operators, and never goes to a client as it is.

Export `counts` as metrics. A rising `oldest_ready_seconds` means jobs are not being
run, and anything in `needs_review` needs a person.

## A person's acts

A job row is state. It changes as the job runs, and retention deletes it after
`retention_days`. What a person does to a job is a record, so it is kept apart, in
`axa_job_acts`.

`cancel` and `retry` take the caller's transaction, who did it, and why. Each changes
the job and appends the act in one statement. Write your own audit row on the same
transaction, and all three commit together or not at all:

```rust
# use axa::{Result, queue};
# struct User { id: String }
# async fn example(pool: sqlx::PgPool, id: String, user: User) -> Result<()> {
let mut transaction = pool.begin().await?;
if queue::cancel(&mut transaction, &id, &user.id, "customer_asked").await? {
    // ... write the service's own audit row ...
}
transaction.commit().await?;
# Ok(())
# }
```

The queue reads back the job and its new act before reporting success.
The caller needs permission to read both `axa_queue` and `axa_job_acts`.
The queue checks the job, attempt count, action, actor and reason. For a
retry or release, it also checks that the job is ready for one more try.

A savepoint protects both writes. If the database skips an applicable
change, rewrites the reason or leaves the job in its old state, the
operation returns an error and rolls back to that savepoint. The caller can
still commit earlier work. If the database aborted the entire transaction,
as in a deadlock, retry it in full.

There is no form that takes a pool. An act that does not apply, such as cancelling a
job already running, answers `false`, changes nothing, and keeps no act. A `retry` of a
failed job is kept as `retried`, and of one in review as `released`.

`by` and `reason` are short codes, not free text: 1 to 200 characters, with no line
breaks. Anything else is refused with `Error::BadRequest`, before anything is written.
Name the person by an id your service keeps, and give a reason such as `duplicate`,
not a sentence about the customer.

`axa_job_acts` is only ever inserted into. Its triggers refuse `UPDATE`, `DELETE`, and
`TRUNCATE` from any role, even with `session_replication_role` set to `replica`. An act
names its job by id, with no foreign key, and keeps the job's name and attempts, so it
outlives the job's row. `queue.acts(&id)` reads them for your own review screens.

## When the database skips a write

A handler starts only after the claim puts the job in `running`. If the
database skips a completion, failure or retry while the worker still owns
the claim, the worker retries the write without calling the handler again.
It also retries a skipped review mark while the job still needs one.
An operator's release or retry takes precedence.

## Lost jobs

A running job reports in every `heartbeat_interval`. The worker reads back
`updated_at` on the same running attempt. If a trigger skips the update or
keeps the old time, the worker tries again while the handler runs. If it
cannot confirm a heartbeat for `stale_minutes` less two heartbeat intervals,
it stops the handler and marks the job `needs_review`. It stops the handler
immediately if the claim is gone.

If a job goes unheard for `stale_minutes`, recovery assumes its worker is lost.
The job may have done part of its work, or all of it, or still be running,
cut off from the database. Recovery marks it `needs_review` with
`abandoned by its worker`. This covers a crash or a process stopped before
its jobs finished. Recovery verifies each stored transition after triggers
run, rolling back an unapplied write to a savepoint so the job stays stale
for a later pass and returning only the count of jobs actually queued again.

Where doing a job's work again is safe, its worker says so, and a lost job is then
queued again while it has attempts left, and fails after:

```rust,ignore
impl BackgroundWorker<Args> for SyncWorker {
    fn safe_to_repeat() -> bool { true }
    fn max_attempts() -> Option<i32> { Some(3) }
    // build and perform
}
```

For a job built by hand, call `NewJob::safe_to_repeat`. `max_attempts` alone does not
say this: it is for a run that reported its failure.

## A run that lost its claim

When a run taken for lost is in fact still going, after a long database outage for
example, it finds its claim gone. That run is **stopped**, and the job is marked
`needs_review` with the reason, even if it is safe to repeat, because it may be running
twice.

A job in `needs_review` is never tried again by itself: not by stale recovery, not by
retention, and not by its attempts. A person checks what it did, and calls
`queue::retry(&mut tx, &id, by, reason)` to let it run again, which is kept as a
`released` act. A run that finishes but finds its claim gone
when it writes its result is marked the same way.

## Schedules

A schedule queues an ordinary job every interval. It is built in code, beside the
worker registrations:

```rust
# use std::time::Duration;
# use axa::{AppContext, Result, queue::Queue, worker::BackgroundWorker};
# struct SweepWorker;
# #[async_trait::async_trait]
# impl BackgroundWorker<()> for SweepWorker {
#     fn build(_: &AppContext) -> Self { Self }
#     async fn perform(&self, (): ()) -> Result<()> { Ok(()) }
# }
# fn example(queue: &mut Queue, ctx: &AppContext) -> Result<()> {
queue.register(SweepWorker::build(&ctx));
queue.every::<_, SweepWorker>("idempotency-sweep", Duration::from_hours(1), &())?;
# Ok(())
# }
```

Two jobs that every service with these crates should schedule:

- **`axa-idempotency-key`'s sweep.** Expired answers stay on disk until it runs. A
  `SweepWorker` whose `perform` calls `keys.sweep().await` every hour does it.
- **Retention of a service's own tables**, as the queue deletes its finished rows after
  `retention_days`: a worker that runs one `DELETE ... WHERE created_at < now() - ...`.

Each due time becomes one job, so its retries, status, time limit, and recovery are the
queue's. Across any number of worker processes, each due time is queued once: the
schedule's row is locked while its job is queued, in the same transaction.
Before commit the queue checks the job id and the next due time or end of
the schedule. If that update was skipped, the job rolls back. The schedule
stays due and the other schedules still get their turn.

- **No drift.** The next time is counted from when the last was due.
- **Missed times run once.** After every process was down for a day, one job is queued,
  and the next time stays a whole number of intervals from the first.
- **No stacking.** A due time is skipped while the schedule's last job is still queued
  or running. A last job that failed, was cancelled, or waits for review does not hold
  the next one back.
- **The first time** is as soon as the schedule's row is made, unless you give one:

```rust
# use std::time::Duration;
# use axa::queue::{NewJob, Queue, Schedule, Timestamp};
# fn example(queue: &mut Queue, job: NewJob, next_two_am_utc: Timestamp) -> axa::Result<()> {
let first = next_two_am_utc;
queue.schedule(Schedule::every("nightly", Duration::from_hours(24), job)?.first_at(first))?;
# Ok(())
# }
```

A time is a `queue::Timestamp`, which is `jiff::Timestamp`, an instant in UTC. The
first time is used only when the row is made, so a schedule every 24 hours first
due at 02:00 runs at 02:00 each day, on the database's clock in UTC.

## Cron schedules

`cron` queues a job at each time a cron pattern names, in UTC on the database's clock:

```rust
# use axa::{AppContext, Result, queue::Queue, worker::BackgroundWorker};
# struct ReportWorker;
# #[async_trait::async_trait]
# impl BackgroundWorker<()> for ReportWorker {
#     fn build(_: &AppContext) -> Self { Self }
#     async fn perform(&self, _: ()) -> Result<()> { Ok(()) }
# }
# fn example(queue: &mut Queue) -> Result<()> {
queue.cron::<_, ReportWorker>("nightly-report", "0 2 * * *", &())?;
queue.cron::<_, ReportWorker>("weekday-digest", "0 9 * * MON-FRI", &())?;
# Ok(())
# }
```

A pattern has five fields, minute, hour, day of month, month, and day of week, six with
seconds first, or seven with a year last. Its first time is the pattern's next after the
row is made. The rules above hold: each due time is queued once across processes, times
missed while every process was down queue one job and the next time is the pattern's
next after now, and a due time is skipped while the last job is queued or running. A
changed pattern takes its next time from the new pattern. A pattern that does not parse,
or can never match, such as the 30th of February, is an error at boot, from
`Schedule::cron`. With a year as a seventh field, as in `0 0 9 1 4 * 2027`, a schedule
ends after its last time. The service still starts once it has, logging a warning that
names the schedule, until you remove it. Times are UTC: a schedule for 09:00 in a zone
with daylight saving moves by an hour twice a year.

A job queued wakes an idle worker at once, through `LISTEN` and `NOTIFY` on the
`axa_queue` channel, on one connection of the queue's pool. A delayed job, or one queued
while the listener reconnects, waits for the next poll.

The worker process ticks schedules on every poll, `poll_interval`, 1 second by default,
so a due job is queued within about that. A process with no job loops can call
`queue.tick_schedules()` itself.

A schedule name keys its row, so keep it stable. A name that is empty, over 200
characters, or used twice, or an interval under a second, is an `Error::Schedule` at
boot: `Schedule::every`, `Schedule::cron` and `Queue::schedule` return it.

### Changing a schedule

The first successful sync by a new queue can replace the stored pattern or
interval. If the database skips that change, the next tick can try again
immediately.
A running queue checks the definition under lock and skips a mismatch.
Only a matching replica refreshes `seen_at`. If a deployment changes a schedule
and then stops, a surviving replica can restore its own definition on the first
sync after `stale_minutes` has elapsed on the database clock. Keep the polling
interval below that threshold on all replicas and use the same threshold on each.
The database cannot identify which binary is newer. Stop old binaries
before changing cadence and keep them from restarting. See
[Upgrading to 0.31](../upgrading-to-0.31/index.md) for index checks.

### Removing a schedule

A schedule taken out of code is **archived**, never deleted, so its history can be
audited. Each process that has a schedule in code marks its row as seen, at most once
a minute. Housekeeping archives a row no process has seen for `stale_minutes`, so an
old replica that still has the schedule during a rolling deploy keeps it alive until
it stops, and the new one does not fight it. Archiving the same row again does
nothing.

An archived schedule queues nothing. A job it already queued runs as usual.
`queue.schedules()` lists every row, archived or not, with its interval, next due
time, when it was last seen, and its last job's state and error.

When a schedule of that name returns to code, the same row is restored, not a new one
made. It keeps its place: `first_at` does not apply again, and the times missed while
it was archived come to one job, or none if its last job has not finished.

## Upgrading

Run `queue::SETUP_STATEMENTS` again in a migration. They add the `priority` and
`timeout_ms` columns, the `axa_schedule` table, and the `axa_job_acts` table and its
triggers, and `Queue::connect_existing` refuses to start without them, or with a
trigger turned off. They also add the `safe_to_repeat` column. `Queue::connect` adds them by itself. They need Postgres 14 or
later.

They also add `axa_queue_running`, an index of the running jobs that stale recovery reads
in place of the whole table. Making it reads the table once, and nothing can be queued or
claimed while it does: a fraction of a second for a million rows. To avoid that on a much
larger table, make it first, outside a transaction, and `SETUP_STATEMENTS` finds it there:

```sql
CREATE INDEX CONCURRENTLY IF NOT EXISTS axa_queue_running
    ON axa_queue (id) WHERE status = 'running';
```

Do not add an index on `updated_at`. Each heartbeat changes that column, and would then
write to every index of the table.

Stop old workers before new ones take over, or drain the queue first. An old worker
does not know `needs_review` or `cancelled`, but it never claims them either, as it
claims only `queued` rows.
