# The transactional outbox

A service that commits a change and then tells a broker can crash in between, and the
event is gone. With `axa-transactional-outbox` the event is a row, written in the same transaction as
the change, and a relay publishes it afterwards. This guide is what a service writes.
The crate documentation has the rules, and section 4.17 of the
[spec](../../spec/index.md#417-outbox) has what is proved.

```toml
axa = { version = "0.34", features = ["outbox"] }
# Or, to seal payloads at rest:
axa = { version = "0.34", features = ["outbox-encryption"] }
```

`axa-transactional-outbox` 0.2 keeps a **record**. What a service delivered, what it refused, and what
failed are evidence it may have to answer for, so they are only ever added to. Coming
from 0.1, read [Upgrading axa-transactional-outbox to 0.2](../upgrading-to-0.3/index.md#upgrading-axa-outbox-to-02).

## When a client disconnects during a write

A client can disconnect while a handler is awaiting a database commit. The
handler may stop before it gets the result. A timeout on a write can also
return `504` after the change has committed. Neither tells the client whether
the write succeeded.

For example, if changing a person's name must notify another system, write
the name and the event in the same Postgres transaction as shown below.
If the transaction rolls back, the relay sees no event. If it commits, the
relay can still publish after the handler disappears. For work that belongs
to a local worker, use `axa::queue::enqueue_on` on that same transaction
with the `queue` feature. A detached task alone can lose the work if the
process exits.

Handle retries at both ends. Give the original operation a stable identifier
and enforce its uniqueness in the transaction so a client retry cannot apply
the change twice. A broker can accept an event just before the relay loses
its database connection. Deduplicate deliveries by `event_id` at the consumer.

## Make the tables

`Outbox::connect` creates them at boot. Where a service's role may not change the
schema, run `axa::outbox::SETUP_STATEMENTS` in a migration, in order, and call
`Outbox::connect_existing`, which refuses to start if a table, an index, or a trigger is
missing or turned off. They need Postgres 14 or later.

Stop older relays and rerun the current setup in one transaction to install
the versioned time guards and the checks on working rows, including on
a database set up by 0.6.0. If a trigger skips a required change to
`axa_outbox_owed`, the corresponding event or attempt now fails too.
The attempt trigger verifies the resulting state and claim. Postgres can
count an update even when a trigger keeps the old row. If `connect_existing`
reports `axa_outbox_attempts_follow`, rerun setup before starting the relay.
[Older setup](../upgrading-to-0.31/index.md) then fails before it can replace
either guard. The first lease is dated after
the batch's decisions, and `run` reports in throughout settlement.

| Table | Is | Holds |
|---|---|---|
| `axa_outbox_events` | A record | Each event, without its payload, and its fingerprint |
| `axa_outbox_payloads` | A record | Each payload. The one change allowed is an erasure |
| `axa_outbox_attempts` | A record | Everything that happened to each event, naming the relay and the claim |
| `axa_outbox_owed` | Working state | What is still owed, kept in step with the attempts by a trigger, and holds. It can be made again from the record |
| `axa_outbox_leases` | Working state | When each live claim last reported in |

`axa_outbox_owed` is derived from the record, and its guard refuses any change that
does not come from the record's own triggers, apart from a hold, which it lets move no
more than a day ahead. So deleting a row there cannot quietly stop an event. The guard
tells the record's triggers apart from a plain statement by `pg_trigger_depth()`, so a
write made from inside any other trigger also passes. Making a trigger needs rights over
a table, so keep the service's role from creating triggers, as it should not change the
schema anyway. If it ever
no longer matches the record, as after someone with the schema turned the guard off,
make it again: with the relays stopped, run `axa::outbox::REBUILD_OWED_STATEMENTS` in
one transaction, as the tables' owner. They read the whole record and change nothing
in it, and holds are decided again. `axa_outbox_leases` refuses a lease dated ahead or
moved to another claim. Changing or deleting one can at worst bring its claim's
recovery early, and the recovery is on record.

The records' triggers refuse `UPDATE`, `DELETE`, and `TRUNCATE` from any role, and they
fire even with `session_replication_role` set to `replica`. A role that owns the tables
can still drop them or turn a trigger off, so the service's own role should not own
them. It needs `SELECT` and `INSERT` on the records, `UPDATE` on
`axa_outbox_payloads` if it erases, and all of `SELECT`, `INSERT`, `UPDATE`, and
`DELETE` on the working state, which the guards still hold to the rules above.

## Write the event in the transaction

<!-- listing: postgres-sqlx -->
<!-- listing-setup
let pool: sqlx::PgPool = todo!();
let pid: sqlx::types::Uuid = todo!();
let name = String::new();
let payload = serde_json::json!({});
-->
```rust
use axa::outbox::{Event, write};

let mut transaction = pool.begin().await?;
sqlx::query("UPDATE people SET name = $2 WHERE pid = $1")
    .bind(pid)
    .bind(&name)
    .execute(&mut *transaction)
    .await?;
let event = Event::new("person", "updated", pid.to_string(), payload);
write(&mut transaction, &event).await?;
transaction.commit().await?;
```

With SeaORM, `write_seaorm(&transaction, &event)` takes a `DatabaseTransaction`. Neither
takes a pool, because an event written outside the transaction is the bug this exists
to prevent. Roll back the transaction if the write fails, including when the
database skips the payload insert.

- `topic` is what the event is about, and `kind` is what happened.
- `key` keeps events in order, and is usually the record's public id.
- `Event::new` makes an `event_id`. A service with its own envelope id sets that field.
- Change the record **before** writing the event. Its row lock is what makes two
  transactions on one record write their events in commit order.
- A payload over 64 KiB fails the write, and the caller's transaction with it.

For anything else, build one `Writer` at boot, keep it in the service's state, and call
its `write` or `write_seaorm`:

<!-- listing: postgres-sqlx -->
<!-- listing-setup
let secret: Vec<u8> = todo!();
let event: axa::outbox::Event = todo!();
let mut transaction: sqlx::Transaction<'static, sqlx::Postgres> = todo!();
-->
```rust
use axa::outbox::{Key, Keys, WriteOptions, Writer};

let writer = Writer::new(WriteOptions {
    max_payload_bytes: 16 * 1024,
    deny: vec!["nhs_number".into(), "date_of_birth".into()],
})?
// With `outbox-encryption`. The secret is at least 32 random bytes, from the service's
// own secret store, never from the code.
.sealing(Keys::new(Key::new(1, &secret)?));

writer.write(&mut transaction, &event).await?;
```

A field in `deny` fails the write wherever it is in the payload, as an object key at any
depth. The list is empty unless a service fills it.

### An event for a tenant

Where tenants share the service, name the event's tenant, taken from the verified token:

<!-- listing: postgres-sqlx -->
<!-- listing-setup
use axa::outbox::{self, Event};

struct Invoice {
    id: sqlx::types::Uuid,
}

let invoice: Invoice = todo!();
let tenant = String::new();
let payload = serde_json::json!({});
let mut transaction: sqlx::Transaction<'static, sqlx::Postgres> = todo!();
-->
```rust
let event = Event::new("invoice", "paid", invoice.id.to_string(), payload)
    .for_tenant(tenant.as_str());
outbox::write(&mut transaction, &event).await?;
```

The relay hands it back as `Claimed::tenant`, for routing, such as a topic or partition
per tenant. Events keep their order per tenant, topic, and key, so one tenant's stuck
event never holds back another tenant's on the same key. The fingerprint covers the
tenant, so a changed one is caught as `tampered`. A tenant that is not a tenant id fails
the write with `Refused::NotATenant`.

## Run the relay beside the server

This is ordinary code in `main.rs`, and there is no trait to implement:

<!-- listing: postgres-sqlx -->
<!-- listing-setup
use axa::server;

// The service's own rules, broker, and audit table.
mod consent {
    pub async fn withdrawn(_tx: &mut sqlx::PgConnection, _key: &str) -> Result<bool, sqlx::Error> {
        Ok(false)
    }
}
mod death {
    pub async fn reported(_tx: &mut sqlx::PgConnection, _key: &str) -> Result<bool, sqlx::Error> {
        Ok(false)
    }
}
mod audit {
    pub async fn outbox(
        _tx: &mut sqlx::PgConnection,
        _attempt: &axa::outbox::Attempt,
    ) -> Result<(), sqlx::Error> {
        Ok(())
    }
}
#[derive(Clone)]
struct Producer;
struct Sent;
impl Producer {
    async fn send(&self, _key: String, _bytes: String) -> Result<Sent, ()> {
        Ok(Sent)
    }
}
impl Sent {
    async fn wait(self) -> Result<(), ()> {
        Ok(())
    }
}

let database_url = String::new();
let producer = Producer;
let router: axum::Router = todo!();
let queue: Option<std::sync::Arc<axa::queue::Queue>> = None;
let config: axa::config::Config = todo!();
-->
```rust
use std::time::Duration;
use axa::outbox::{Decision, Failure, Outbox, OutboxOptions};
use tokio::sync::watch;

let outbox = Outbox::connect_existing(&database_url, OutboxOptions::default()).await?;
let (stop, stopped) = watch::channel(false);
let relay = tokio::spawn(outbox.clone().run(
    // Decide, in the claim's transaction, with the claimed rows locked.
    async |event, tx| {
        if consent::withdrawn(tx, &event.key).await? {
            return Ok(Decision::refuse("consent_withdrawn"));
        }
        if death::reported(tx, &event.key).await? {
            return Ok(Decision::Hold);
        }
        Ok(Decision::Deliver)
    },
    // Publish.
    move |event| {
        let producer = producer.clone();
        async move {
            let bytes = event.payload.to_string();
            let sent = producer
                .send(event.key, bytes)
                .await
                .map_err(|_| Failure::unavailable("broker_unreachable"))?;
            // Wait for the broker: this is what makes `Ok` true.
            sent.wait().await.map_err(|_| Failure::rejected("broker_rejected"))?;
            Ok(())
        }
    },
    // Record, in the outcome's transaction, before it commits.
    async |attempt, tx| audit::outbox(tx, attempt).await,
    stopped,
));

let served = server::run(Some(router), queue, &config.server).await;
let _ = stop.send(true);
let _ = tokio::time::timeout(Duration::from_secs(5), relay).await;
served
```

A service with no rule passes `axa::outbox::decide::deliver_all`, and one with nothing to
audit passes `axa::outbox::record::nothing`. Both are required, so that the choice is in
the service's own code and visible in review.

The relay hears last, so that events from requests still in flight go out. A publish in
progress finishes, and the rest of the batch goes back. If shutdown arrives
while the relay waits to mark a publish, the event goes back with the rest
and the publisher never sees it. Giving up after the timeout is safe: a claim left behind is recovered after `stale_minutes`.

### The decision

- **`Deliver`** sends the event.
- **`Refuse(reason)`** never sends it. That is final: nothing puts it back, and
  `release` refuses it. The refusal and its audit row are written in the claim's
  transaction.
- **`Hold`** writes no attempt and charges nothing. The event is decided again after
  `hold_interval`, 10 seconds by default, for as long as the service holds it, and it
  holds back its own key and no other. A hold has no limit: watch `held` and
  `oldest_held` in `stats`.

A decision that fails, with a database error say, leaves its event as it was, to be
decided again after `hold_interval`, and is logged. A hold that the database
skips gets the same treatment. If the delay cannot be saved, the claim
fails and the relay waits before trying again.

The relay counts `hold_interval` from the statement that sets the deadline.
A slow decision or a failed recovery record still gets the full interval.
Renewing a hold preserves the first hold's time in `oldest_held`. For a
rejection or an outage, the relay starts the event's `retry_backoff` when
it writes the outcome, after it acquires the row lock.

Postgres and service callbacks can quote an event in an error message.
Relay logs keep the SQLSTATE or a fixed error category and omit the message.
The debug output of `Attempt` omits the reason. The service can still read
`attempt.reason` in its audit callback.

### The publisher

The Fluvio lines above show the shape, and have not been compiled here, as `axa` does
not depend on a broker client.

1. **Answer `Ok` only once the broker has acknowledged the event.** A send that only
   queues locally, or a publisher that only logs, records deliveries nobody received.
2. **Say which failure it was.** `Failure::unavailable` means the broker is down, so no
   event is charged and the relay waits. `Failure::rejected` means this event was
   refused, so it is retried, and after `max_attempts` left as `failed`. If you cannot
   tell, say `unavailable`: a refusal called an outage holds up its own key until
   someone looks, while an outage called a refusal charges every event it reaches.
3. **Give a code, not the broker's text.** A reason is at most 200 characters with no
   line breaks, and is kept on the attempt. A broker's error can quote what it was sent,
   so log it yourself if you need it, and never with the payload.

### The record

`record` runs after each outcome is written, `delivered`, `refused`, `rejected`,
`failed`, `lost`, or `abandoned`, in the same transaction, before it commits. Write the
service's audit row there. If it fails, the outcome rolls back with it: the event stays
claimed, to be recovered after `stale_minutes`, and the rest of the batch goes back. So
an outcome is never on record without its audit, nor the audit without the outcome.

### Its own loop

A broker client that batches can do better with its own loop: `claim(decide, record)`,
call `publishing` for each event and send those it answers `true` for, flush once, and
then, in one transaction with its audit rows, pass the events to `delivered`, or to
`failed`, `refused`, or `returned`. Without `publishing`, an erasure may report success
while the send is under way. All four outcome methods take the service's transaction.
`delivered` returns the attempts it wrote, including a late success after recovery.
`failed` and `refused` return an attempt only for a live claim. `returned` counts
the claims it gave back. Each claim also recovers work from dead relays. Call
`heartbeat` throughout a batch that could take longer than `stale_minutes`.
It counts distinct leases that received the new time. An empty batch
sends no statement.

Keep the `Outbox` that claimed the batch or pass a clone to another task.
Opening another connection with `Outbox::connect_existing` creates a different
relay. It cannot start a publish, renew the lease or settle the first relay's
claims. `returned` counts a repeated event in a batch only once.

A claim that lacks an attempt or a lease rolls back before it reaches the
publisher. If `publishing` returns an error, leave the event unpublished.
If an outcome method fails, roll back the whole transaction, including any
earlier outcomes and audit rows in the batch. A skipped write for a live claim
is an error. A claim that has already ended can give an empty result.

## What a consumer must do

Delivery is at least once, so **dedupe on `event_id`**. An event caught between the
broker and the ack is published again, and that cannot be closed from this side. The
inbox does it in the consumer's transaction:

<!-- listing: postgres-sqlx -->
<!-- listing-setup
struct Applied;

async fn apply(
    _transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    _event: &Applied,
) -> Result<(), sqlx::Error> {
    Ok(())
}

let pool: sqlx::PgPool = todo!();
let event_id: sqlx::types::Uuid = todo!();
let event = Applied;
-->
```rust
let mut transaction = pool.begin().await?;
if axa::outbox::inbox::seen(&mut transaction, event_id).await? {
    return Ok(()); // Applied before.
}
apply(&mut transaction, &event).await?;
transaction.commit().await?;
```

The consumer's migration runs `axa::outbox::inbox::SETUP_STATEMENTS`. `axa_inbox` is a
record too, and refuses every change. A note rolled back with the transaction is not
seen, so an event whose handling failed is applied when it comes again.
A duplicate waits for an in-progress consumer to finish. If the database
skips an insert, `seen` checks for an existing note before returning `true`.
Give the consumer permission to read `event_id` on `axa_inbox`. On error,
roll back and leave the event unacknowledged for retry.

`id` rises with each event for a key, and survives restarts, unlike a per-process
counter. Send it with the event if a consumer applies state, and refuse anything older
than the last one applied. Order holds for one topic and key, unless an event ended as
`failed`, as the events behind it then go ahead. A topic where one stuck key must not
hold back the rest can be given `Order::None` in `OutboxOptions::topic_order`.

## Watching it

`Outbox::stats` says what is owed. Export `pending`, `held`, `failed`, `tampered`, and
`oldest` as metrics, with `delivered` and `refused` for the last hour. A rising `oldest`
means events are not going out, a rising `oldest_held` is a hold nobody lifted, and any
`failed` or `tampered` needs a person:

```sql
SELECT e.id, e.topic, e.kind, o.charges, o.reason
FROM axa_outbox_owed o JOIN axa_outbox_events e USING (event_id)
WHERE o.state = 'failed';
```

Once the cause is fixed, put one back with `release`, which records who and why in the
caller's transaction, beside the service's own audit row:

<!-- listing: postgres-sqlx -->
<!-- listing-setup
let event_id: sqlx::types::Uuid = todo!();
let mut transaction: sqlx::Transaction<'static, sqlx::Postgres> = todo!();
-->
```rust
axa::outbox::release(&mut transaction, event_id, "ops@example.com", "broker_fixed").await?;
```

It may then arrive after later events for its key. A refused, delivered, or erased event
cannot be released. Do not fail readiness on a backlog: a broker outage should back the
table up, not take the service down.

A `tampered` event no longer matched the fingerprint written with it, so someone changed
it with the triggers off. It is never published. Find out who before releasing it.

## Personal data

A snapshot of a person in a payload is a second copy of them, kept as long as the
record is, which is for good.

- **Prefer an id to a snapshot** where consumers can look the record up. The 64 KiB
  limit is a backstop, not the advice.
- Name the fields that must never leave in `WriteOptions::deny`.
- With `outbox-encryption`, seal payloads at rest. Give each new secret a new key id,
  and keep the old key in `Keys::and_open_with` until no event sealed under it is owed.
  A relay needs the same keys, through `Outbox::opening`. One without them leaves sealed
  events where they are, and logs that it is stuck.
- To erase a person, erase each of their events' payloads with `erase`, which appends an
  `erased` attempt naming who and why, then blanks the payload, in the caller's
  transaction. If a write fails, either payload column stays populated, or
  the operation is dropped between writes, a savepoint rolls the erasure back. An erased event is never published. Its topic, kind, key, and
  fingerprint stay. On a plain payload the fingerprint can confirm a guess of what was
  erased, which a sealed one cannot, as it covers only the ciphertext.
- If the transaction sees a publish in progress, `erase` changes nothing and
  fails with `Refused::InFlight`. Keep the request and retry that event later.
  A publish can start after a `REPEATABLE READ` or `SERIALIZABLE` snapshot.
  If Postgres returns `40001`, roll back and retry the whole transaction
  to get a new snapshot.

  ```rust,ignore
  use axa::outbox::{Refused, erase};

  match erase(&mut transaction, event_id, "dpo@example.com", "erasure_request").await {
      Err(sqlx::Error::Encode(error))
          if error.downcast_ref::<Refused>() == Some(&Refused::InFlight) =>
      {
          retry_later(event_id);
      }
      result => {
          result?;
      }
  }
  ```

  A successful erasure means that no relay will publish the event from then on. It does
  not mean the broker never had it: it may have been delivered, or a failed or timed-out
  publish may have reached the broker, so tell consumers of an erasure too. A relay that
  died mid-publish holds the event until its claim is recovered, which any claim does
  after `stale_minutes`. One that stalled longer than that may still be publishing.
- Never put a secret in a payload.

## Moving from a service's own `event_outbox`

Stop the old relay, run `SETUP_STATEMENTS`, then in a migration:

```sql
WITH moved AS (
    INSERT INTO axa_outbox_events (event_id, topic, kind, key, fingerprint, created_at)
    SELECT event_id, entity, kind, entity_pid::text,
        axa_outbox_fingerprint(event_id, entity, kind, entity_pid::text, payload, NULL),
        occurred_at
    FROM event_outbox
    WHERE published_at IS NULL
    ORDER BY id
    RETURNING event_id
)
INSERT INTO axa_outbox_payloads (event_id, payload)
SELECT moved.event_id, old.payload
FROM moved JOIN event_outbox old ON old.event_id = moved.event_id;
```

Then:

1. Replace `OutboxInsert::insert_on` with `write` or `write_seaorm`. The envelope stays
   the payload, so consumers see no change.
2. Replace `relay.rs` with the closures above, keeping the send from the `EventSink`.
   Say which failure each error is, with a code, and wait for the broker's
   acknowledgement. A policy check the old relay made goes in the decision.
3. Replace `/events/recent`'s read with a query on `axa_outbox_events` and
   `axa_outbox_attempts`. A read must not lock.
4. A second reader of the table, such as a webhook fan-out, moves inside the publisher,
   after the primary send. It runs at least once, so it needs its own unique key, as a
   `webhook_deliveries` row has.
5. Drop `event_outbox` once it has been empty of unpublished rows for a release.
