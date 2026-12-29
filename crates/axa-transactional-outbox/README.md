# axa-transactional-outbox

A transactional outbox and relay on Postgres for Axum services, from the [axa](https://github.com/publicprojects-io/axa) family.

An event is written in the same transaction as the change it describes, and a relay publishes it afterwards, so a crash between the commit and the publish loses nothing. Delivery is at least once, so a consumer must dedupe on the event's id, which the inbox here does in the consumer's transaction. The broker client stays in the service: the relay takes closures, or the service's own loop can claim and record batches.

The outbox keeps a record. Events and attempts are only ever inserted, and the database refuses every change, so what a service delivered, refused, and failed stays on record, and nothing is swept. A service's decision runs before the publisher, in the claim's transaction, and can deliver, refuse for good, or hold at no cost. Every outcome commits with the service's audit row. A payload is erased only by a recorded act, a changed row is never published, and with the `encryption` feature payloads are sealed at rest.

Use the claiming `Outbox` or its clones for publishing, heartbeats and outcomes.
A partial claim rolls back, and repeated entries in a return count once.
A heartbeat counts only leases that took the new time. Shutdown while
waiting for a publishing mark returns the event without sending it.
Roll back the caller's transaction on any write or outcome error. The inbox
checks for an existing note before reporting a duplicate. On error, leave
the event unacknowledged for retry.

A savepoint keeps an erasure and its audit record together if either write
fails, the payload stays populated or the operation is interrupted between
writes. On `Refused::InFlight`,
retry that event later. On Postgres `40001`, retry the whole transaction.

Rerun `SETUP_STATEMENTS` in one transaction before upgrading a relay that
uses `connect_existing`. It refuses an attempt trigger that checks only a
row count. A trigger returning the previous row can count as an update.
The current setup also checks the resulting state and claim. The hold
guard allows up to 24 hours from the statement that writes the delay.
A slow decision or failed recovery record gets the full `hold_interval`.
For a rejection or outage, the retry delay starts after the relay locks
the event's working row.

Relay logs use a Postgres SQLSTATE or a fixed category for errors. An
error message or an attempt's reason can quote the event, so the relay
omits them from logs and leaves the reason out of `Attempt` debug output.

Version 0.2.0 replaces the 0.1.0 table, and imports its rows: see [Upgrading axa-transactional-outbox to 0.2](https://github.com/publicprojects-io/axa/blob/main/help/upgrading-to-0.3/index.md#upgrading-axa-outbox-to-02).

Enable it through the `outbox` feature of `axa`, or depend on this crate alone. See the crate documentation for usage, and the [guide](https://github.com/publicprojects-io/axa/blob/main/help/transactional-outbox/index.md) for what a service changes.

## License

See [LICENSE.md](https://github.com/publicprojects-io/axa/blob/main/LICENSE.md).
