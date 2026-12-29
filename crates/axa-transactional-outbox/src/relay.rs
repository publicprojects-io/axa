//! The relay: claiming, deciding, publishing, and recording.

use std::{
    fmt,
    future::Future,
    sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    },
    time::Duration,
};

use serde_json::Value;
use sqlx::{
    Acquire, PgConnection, PgPool, Postgres, Row, Transaction,
    postgres::{PgPoolOptions, PgRow},
};
use tokio::{
    sync::watch,
    time::{Instant, Interval, MissedTickBehavior},
};
use uuid::Uuid;

use crate::{
    Attempt, Claimed, Decision, Failure, OutboxOptions, Outcome, SETUP_STATEMENTS, Stats, code,
    schema::{INDEXES, TRIGGERS},
};
#[cfg(feature = "encryption")]
use crate::{Keys, seal::Unopened};

/// Advisory lock key for table setup: `axa_o` as bytes.
const SETUP_LOCK: i64 = 0x0061_7861_5F6F;

/// Connections one [`Outbox`] holds: it works in sequence, and a heartbeat can
/// overlap a publish. Each `connect` gets its own, so a relay cannot take connections
/// from requests.
const CONNECTIONS: u32 = 2;

/// The longest wait before an event is tried again.
const MAX_BACKOFF: Duration = Duration::from_hours(1);

/// The longest wait while the broker is down, which is also how long a relay can lag
/// once it is back.
const MAX_PAUSE: Duration = Duration::from_mins(1);

/// Each column a relay reads, so that a table out of date fails at boot.
const PROBES: [&str; 5] = [
    "SELECT id, event_id, topic, kind, key, tenant, fingerprint, created_at
     FROM axa_outbox_events LIMIT 0",
    "SELECT event_id, payload, sealed FROM axa_outbox_payloads LIMIT 0",
    "SELECT id, event_id, outcome, relay, claim, reason, by, retry_at, at
     FROM axa_outbox_attempts LIMIT 0",
    "SELECT event_id, id, topic, key, tenant, state, claim, charges, reason, retry_at,
            held_since, recheck_at, sending_since
     FROM axa_outbox_owed LIMIT 0",
    "SELECT claim, relay, heard_at FROM axa_outbox_leases LIMIT 0",
];

const MISSING_TRIGGERS: &str = "SELECT want.name
    FROM unnest($1::text[], $2::text[], $3::bool[]) AS want(tbl, name, always)
    WHERE NOT EXISTS (
        SELECT 1 FROM pg_trigger t JOIN pg_proc p ON p.oid = t.tgfoid
        WHERE t.tgrelid = to_regclass(want.tbl) AND t.tgname = want.name
          AND (want.name NOT IN ('axa_outbox_events_owe', 'axa_outbox_attempts_follow')
               OR p.prosrc LIKE '%GET DIAGNOSTICS changed = ROW_COUNT;%')
          AND (want.name <> 'axa_outbox_attempts_follow'
               OR p.prosrc LIKE '%OR applied IS NOT TRUE THEN%')
          AND (want.name <> 'axa_outbox_leases_guard'
               OR (p.proname = 'axa_outbox_leases_guard_v2' AND p.prosrc LIKE '%clock_timestamp()%'))
          AND (want.name NOT IN ('axa_outbox_owed_guard', 'axa_outbox_owed_refuse_truncate')
               OR (p.proname = 'axa_outbox_owed_guard_v3'
                   AND p.prosrc LIKE '%NEW.held_since <= statement_timestamp()%'
                   AND p.prosrc LIKE '%NEW.recheck_at <= statement_timestamp() + interval ''24 hours''%'))
          AND (t.tgenabled::text = 'A' OR (NOT want.always AND t.tgenabled::text = 'O'))
    )";
const MISSING_INDEXES: &str =
    "SELECT name FROM unnest($1::text[]) AS name WHERE to_regclass(name) IS NULL";
const MISSING_FINGERPRINT: &str = "SELECT to_regprocedure(
        'axa_outbox_fingerprint(uuid, text, text, text, jsonb, bytea)') IS NULL
    OR to_regprocedure(
        'axa_outbox_fingerprint(uuid, text, text, text, text, jsonb, bytea)') IS NULL";

/// The events a claim may take, oldest first, locked for this claim alone. An earlier
/// event still owed for the same tenant, topic, and key holds one back, unless its topic
/// has no order. `FOR UPDATE SKIP LOCKED` is what stops two relays taking one event, and the
/// state is checked again once the lock is had, because the claim changes the row.
const CANDIDATES: &str = "SELECT o.event_id, o.id, o.charges, e.topic, e.kind, e.key,
        e.tenant, p.payload, p.sealed,
        e.fingerprint IS NOT DISTINCT FROM axa_outbox_fingerprint(
            e.event_id, e.topic, e.kind, e.key, e.tenant, p.payload, p.sealed) AS intact
    FROM axa_outbox_owed o
    JOIN axa_outbox_events e ON e.event_id = o.event_id
    LEFT JOIN axa_outbox_payloads p ON p.event_id = o.event_id
    WHERE o.state = 'pending' AND o.retry_at <= now()
      AND (o.recheck_at IS NULL OR o.recheck_at <= now())
      AND o.id > $3
      AND (o.topic = ANY($2) OR NOT EXISTS (
          SELECT 1 FROM axa_outbox_owed earlier
          WHERE earlier.topic = o.topic AND earlier.key = o.key
            AND coalesce(earlier.tenant, '') = coalesce(o.tenant, '')
            AND earlier.id < o.id AND earlier.state <> 'failed'
      ))
    ORDER BY o.id
    LIMIT $1
    FOR UPDATE OF o SKIP LOCKED";
const CLAIMED: &str = "INSERT INTO axa_outbox_attempts (event_id, outcome, relay, claim)
    SELECT event_id, 'claimed', $2, $3
    FROM unnest($1::uuid[]) WITH ORDINALITY AS taken(event_id, place)
    ORDER BY place";
const LEASE: &str =
    "INSERT INTO axa_outbox_leases (claim, relay, heard_at) VALUES ($1, $2, clock_timestamp())
    RETURNING 1";
/// An outcome reached in the claim itself, on a row the claim has locked.
const DECIDED: &str = "INSERT INTO axa_outbox_attempts (event_id, outcome, relay, claim, reason)
    VALUES ($1, $2, $3, $4, $5)
    RETURNING id";
/// Only a hold or delay with its deadline actually stored may commit.
/// A BEFORE trigger can return OLD and still report a successful update.
/// Use the statement time for both the write and its check. The transaction
/// may have spent the entire interval inside a service callback.
const HOLD: &str = "WITH held AS (
        UPDATE axa_outbox_owed
        SET held_since = coalesce(held_since, statement_timestamp()),
            recheck_at = statement_timestamp() + make_interval(secs => $2)
        WHERE event_id = $1 RETURNING held_since, recheck_at
    )
    SELECT 1 FROM held WHERE held_since IS NOT NULL
        AND recheck_at = statement_timestamp() + make_interval(secs => $2)";
const DEFER: &str = "WITH delayed AS (
        UPDATE axa_outbox_owed
        SET recheck_at = statement_timestamp() + make_interval(secs => $2)
        WHERE event_id = $1 RETURNING recheck_at
    )
    SELECT 1 FROM delayed WHERE recheck_at = statement_timestamp() + make_interval(secs => $2)";
/// Ends a live claim, only if it is still the event's latest: a refusal by the service,
/// or a failure charged an attempt, which is final once none are left.
/// In both ENDED and RETURNED, read the clock in the insert, after
/// FOR UPDATE has acquired the row. Even statement time can predate a long wait.
const ENDED: &str = "WITH current AS (
        SELECT event_id, charges FROM axa_outbox_owed
        WHERE event_id = $1 AND state = 'claimed' AND claim = $3
          AND EXISTS (SELECT 1 FROM axa_outbox_attempts
                      WHERE event_id = $1 AND claim = $3 AND relay = $2 AND outcome = 'claimed')
        FOR UPDATE
    ), kept AS (
        INSERT INTO axa_outbox_attempts (event_id, outcome, relay, claim, reason, retry_at)
        SELECT event_id,
            CASE WHEN $4 THEN 'refused' WHEN charges + 1 >= $5 THEN 'failed' ELSE 'rejected' END,
            $2, $3, $6,
            CASE WHEN NOT $4 AND charges + 1 < $5 THEN clock_timestamp() + make_interval(secs => $7) END
        FROM current
        RETURNING id, outcome
    )
    SELECT kept.id, kept.outcome FROM current LEFT JOIN kept ON true";
const LOCK_OWED: &str = "SELECT 1 FROM axa_outbox_owed WHERE event_id = $1 FOR UPDATE";
/// Marks a claimed event as being sent, which finds nothing once the claim has ended or
/// the event is erased.
const SENDING: &str = "WITH current AS (
        SELECT event_id FROM axa_outbox_owed
        WHERE event_id = $1 AND state = 'claimed' AND claim = $2
          AND EXISTS (SELECT 1 FROM axa_outbox_attempts
                      WHERE event_id = $1 AND claim = $2 AND relay = $3 AND outcome = 'claimed')
        FOR UPDATE
    ), marked AS (
        UPDATE axa_outbox_owed o SET sending_since = coalesce(sending_since, now())
        FROM current WHERE o.event_id = current.event_id
        RETURNING o.sending_since
    )
    SELECT EXISTS (SELECT FROM marked WHERE sending_since IS NOT NULL) FROM current";
/// Serializes concurrent late `delivered()` calls for one event even after its row in
/// `axa_outbox_owed` has been deleted, preventing duplicate `'delivered'` attempts for
/// the same `(event_id, claim)`. It also puts a publish's start and an erasure in one
/// order.
pub(crate) const LOCK_EVENT: &str =
    "SELECT pg_advisory_xact_lock(hashtextextended(($1::uuid)::text, 0))";
/// A success from a claim of this relay's that has not ended. The claim need not be
/// the latest: a late success is kept as its own attempt, as the broker has the event
/// whoever says so, and believing it spares a duplicate.
const DELIVERED: &str = "WITH eligible AS (
        SELECT 1 WHERE EXISTS (
            SELECT 1 FROM axa_outbox_attempts took
            WHERE took.event_id = $1 AND took.claim = $3 AND took.relay = $2
              AND took.outcome = 'claimed'
        )
        AND NOT EXISTS (
            SELECT 1 FROM axa_outbox_attempts ended
            WHERE ended.event_id = $1 AND ended.claim = $3
              AND ended.outcome NOT IN ('claimed', 'lost', 'abandoned')
        )
    ), kept AS (
        INSERT INTO axa_outbox_attempts (event_id, outcome, relay, claim)
        SELECT $1, 'delivered', $2, $3 FROM eligible
        RETURNING id
    )
    SELECT (SELECT id FROM kept) FROM eligible";
/// Match each live pair once even when the caller repeats it. A missing
/// attempt for a matched pair means the database skipped a write.
const RETURNED: &str = "WITH given AS (
        SELECT DISTINCT * FROM unnest($1::uuid[], $2::uuid[]) AS given(event_id, claim)
    ), current AS (
        SELECT o.event_id, o.claim FROM axa_outbox_owed o
        JOIN given ON given.event_id = o.event_id AND given.claim = o.claim
        WHERE o.state = 'claimed' AND EXISTS (
            SELECT 1 FROM axa_outbox_attempts a
            WHERE a.event_id = o.event_id AND a.claim = o.claim
              AND a.relay = $3 AND a.outcome = 'claimed'
        )
        FOR UPDATE OF o
    ), kept AS (
        INSERT INTO axa_outbox_attempts (event_id, outcome, relay, claim, reason, retry_at)
        SELECT event_id, 'returned', $3, claim, $4, clock_timestamp() + make_interval(secs => $5)
        FROM current RETURNING 1
    )
    SELECT (SELECT count(*) FROM current), (SELECT count(*) FROM kept)";
/// Count leases that took the new time, including each matching claim just once.
const HEARTBEAT: &str = "WITH stamp AS (SELECT clock_timestamp() AS at), renewed AS (
        UPDATE axa_outbox_leases SET heard_at = stamp.at
        FROM stamp WHERE claim = ANY($1) AND relay = $2
        RETURNING heard_at = stamp.at AS saved
    )
    SELECT count(*) FROM renewed WHERE saved";
const END_LEASE: &str = "DELETE FROM axa_outbox_leases WHERE claim = $1";
/// Ends every claim not heard from: `lost` with attempts left, and `abandoned` without.
const STALE: &str = "SELECT o.event_id, o.id FROM axa_outbox_owed o
    WHERE o.state = 'claimed' AND (o.recheck_at IS NULL OR o.recheck_at <= now())
      AND NOT EXISTS (
          SELECT 1 FROM axa_outbox_leases l
          WHERE l.claim = o.claim AND l.heard_at >= now() - make_interval(mins => $1)
      )
    ORDER BY o.id
    FOR UPDATE OF o SKIP LOCKED";
/// End the claim of one event that [`STALE`] found, and holds locked.
const RECOVER: &str = "WITH ended AS (
        INSERT INTO axa_outbox_attempts (event_id, outcome, relay, claim)
        SELECT event_id, CASE WHEN charges + 1 >= $2 THEN 'abandoned' ELSE 'lost' END, $3, claim
        FROM axa_outbox_owed WHERE event_id = $1
        RETURNING id, event_id, outcome, claim
    )
    SELECT ended.id, ended.event_id, ended.outcome, ended.claim, e.topic, e.kind, e.key
    FROM ended JOIN axa_outbox_events e ON e.event_id = ended.event_id";
const DROP_LEASES: &str = "DELETE FROM axa_outbox_leases l
    WHERE l.heard_at < now() - make_interval(mins => $1)
      AND NOT EXISTS (
          SELECT 1 FROM axa_outbox_owed o WHERE o.claim = l.claim AND o.state = 'claimed'
      )";
/// Reads only what is owed, and the last hour of outcomes.
const STATS: &str = "SELECT
        count(*) FILTER (WHERE o.state = 'pending' AND o.held_since IS NULL) AS pending,
        count(*) FILTER (WHERE o.state = 'claimed') AS claimed,
        count(*) FILTER (WHERE o.state = 'pending' AND o.held_since IS NOT NULL) AS held,
        count(*) FILTER (WHERE o.state = 'failed') AS failed,
        count(*) FILTER (WHERE o.state = 'failed' AND o.reason = 'tampered') AS tampered,
        EXTRACT(EPOCH FROM now() - min(e.created_at)
            FILTER (WHERE o.state <> 'failed' AND o.held_since IS NULL))::float8 AS oldest,
        EXTRACT(EPOCH FROM now() - min(o.held_since)
            FILTER (WHERE o.state = 'pending'))::float8 AS oldest_held,
        EXTRACT(EPOCH FROM now() - min(e.created_at)
            FILTER (WHERE o.state = 'failed'))::float8 AS oldest_failed,
        (SELECT count(*) FROM axa_outbox_attempts a
         WHERE a.outcome = 'delivered' AND a.at > now() - interval '1 hour') AS delivered,
        (SELECT count(*) FROM axa_outbox_attempts a
         WHERE a.outcome = 'refused' AND a.at > now() - interval '1 hour') AS refused
    FROM axa_outbox_owed o JOIN axa_outbox_events e ON e.event_id = o.event_id";

/// How long to wait before the try after `attempts`, doubling each time up to `limit`.
/// `None` for fewer than one attempt, which is invalid.
pub(crate) fn backoff(base: Duration, attempts: i32, limit: Duration) -> Option<Duration> {
    let doublings = u32::try_from(attempts.checked_sub(1)?).ok()?;
    if base.is_zero() {
        return Some(Duration::ZERO);
    }
    // Even one nanosecond reaches an hour in 42 steps. Stop at the duration
    // limit rather than an arbitrary number of doublings (ARI-2).
    let mut wait = base.min(limit);
    for _ in 0..doublings {
        if wait == limit {
            break;
        }
        wait = wait.checked_mul(2).unwrap_or(limit).min(limit);
    }
    Some(wait)
}

/// One more pause: the count goes up, and the wait is `base` doubled for it, up to
/// [`MAX_PAUSE`]. `None` only for a count below one, which this never makes.
fn pause(base: Duration, pauses: &mut i32) -> Option<Duration> {
    *pauses = pauses.checked_add(1).unwrap_or(i32::MAX); // ARI-2
    backoff(base, *pauses, MAX_PAUSE)
}

/// Whether a relay should stop: it was told to, or no sender is left to tell it (OBX-17).
/// With no sender, nothing could ever stop it, so it stops rather than relay on alone.
fn stopping(shutdown: &watch::Receiver<bool>) -> bool {
    *shutdown.borrow() || shutdown.has_changed().is_err()
}

/// The instant of a relay's first heartbeat, `every` from `now`. `None` when that does
/// not fit an `Instant`, which cannot be waited for (ARI-6).
fn first_beat(now: Instant, every: Duration) -> Option<Instant> {
    now.checked_add(every)
}

/// One more in `figure`, or an error when it does not fit.
fn count(figure: &mut usize, name: &str) -> Result<(), sqlx::Error> {
    *figure = figure.checked_add(1).ok_or_else(|| overflow(name))?;
    Ok(())
}

/// A figure counted from the database that does not fit, as an error naming it.
fn overflow(figure: &str) -> sqlx::Error {
    sqlx::Error::Protocol(format!("the outbox figure `{figure}` does not fit"))
}

/// Postgres can quote a bound value and callbacks can include the event in
/// an error. Keep the SQLSTATE or a fixed category in relay logs (OBX-14).
fn error_label(error: &sqlx::Error) -> &str {
    match error {
        sqlx::Error::Database(cause) => cause
            .try_downcast_ref::<sqlx::postgres::PgDatabaseError>()
            .map_or("database", sqlx::postgres::PgDatabaseError::code),
        sqlx::Error::RowNotFound => "row_not_found",
        sqlx::Error::PoolClosed => "pool_closed",
        sqlx::Error::PoolTimedOut => "pool_timeout",
        sqlx::Error::Io(_) => "io",
        sqlx::Error::Protocol(_) => "protocol",
        _ => "other",
    }
}

/// How one round of a relay ended.
enum Round {
    /// It claimed or decided something.
    Worked,
    /// There was nothing to claim.
    Empty,
    /// The broker is not taking events, or no key here opens what is owed.
    Stalled,
}

/// How one publish ended.
enum Published {
    Sent,
    Failed(Failure),
    TimedOut,
}

/// What one claim took.
#[derive(Default)]
struct Taken {
    batch: Vec<Claimed>,
    /// Events refused, held, or failed in the claim itself.
    decided: usize,
    /// Sealed events no key here opens, left as they were.
    unopened: usize,
    /// Whether this claim stopped after hitting the page scan limit on unopened events.
    exhausted_pages: bool,
}

/// What the claim did with one event.
enum Decided {
    Deliver,
    Refused,
    Held,
}

/// Why a payload could not be read for publishing.
enum Unread {
    /// No key here opens it. Nothing is written, and the event waits.
    NoKey,
    /// It does not match what was written.
    Tampered,
}

/// A connection to the outbox, and the relay that drains it. Clones share a pool and
/// are the same relay.
#[derive(Clone)]
pub struct Outbox {
    pool: PgPool,
    /// Dedicated single-connection pool for background heartbeats so a stalled or timed-out
    /// heartbeat query never starves claim/settlement queries on `pool`.
    heartbeat_pool: PgPool,
    options: OutboxOptions,
    relay: Uuid,
    unordered: Vec<String>,
    /// The id a claim starts after: zero, or where the last one stopped for having read
    /// as many pages of unopened events as one claim may. Shared by clones.
    scan_from: Arc<AtomicI64>,
    #[cfg(feature = "encryption")]
    keys: Option<Keys>,
}

impl fmt::Debug for Outbox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Outbox")
            .field("relay", &self.relay)
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

impl Outbox {
    /// Open the pool, without touching the schema.
    async fn open(uri: &str, options: OutboxOptions) -> Result<Self, sqlx::Error> {
        options.validate()?;
        let pool = PgPoolOptions::new()
            .max_connections(CONNECTIONS)
            .connect(uri)
            .await?;
        let heartbeat_pool = PgPoolOptions::new().max_connections(1).connect_lazy(uri)?;
        Ok(Self {
            pool,
            heartbeat_pool,
            unordered: options.unordered(),
            options,
            relay: Uuid::new_v4(),
            scan_from: Arc::new(AtomicI64::new(0)),
            #[cfg(feature = "encryption")]
            keys: None,
        })
    }

    /// Connect to outbox tables that a migration made, and change no schema, for a
    /// database role that may not. A migration runs [`SETUP_STATEMENTS`].
    ///
    /// # Errors
    ///
    /// Fails on options that cannot work, when the database cannot be reached, or when
    /// a table, index or trigger is missing, a trigger is disabled, or the time
    /// guards or working table triggers need updating. Run [`SETUP_STATEMENTS`]
    /// before upgrading the relay.
    pub async fn connect_existing(uri: &str, options: OutboxOptions) -> Result<Self, sqlx::Error> {
        let outbox = Self::open(uri, options).await?;
        outbox.check_schema().await?;
        Ok(outbox)
    }

    /// Connect and create the outbox tables if needed, which runs DDL at boot. Use
    /// [`Outbox::connect_existing`] where a service's role may not.
    ///
    /// # Errors
    ///
    /// Fails on options that cannot work, when the database cannot be reached, or when
    /// the tables cannot be created.
    pub async fn connect(uri: &str, options: OutboxOptions) -> Result<Self, sqlx::Error> {
        let outbox = Self::open(uri, options).await?;
        // `CREATE ... IF NOT EXISTS` is not safe against itself, so setup runs one at
        // a time. The lock ends with the transaction.
        let mut setup = outbox.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(SETUP_LOCK)
            .execute(&mut *setup)
            .await?;
        for statement in SETUP_STATEMENTS {
            sqlx::query(statement).execute(&mut *setup).await?;
        }
        setup.commit().await?;
        Ok(outbox)
    }

    /// Refuse to run on tables without their triggers, indexes, or fingerprint.
    async fn check_schema(&self) -> Result<(), sqlx::Error> {
        for probe in PROBES {
            sqlx::query(probe).execute(&self.pool).await?;
        }
        let tables: Vec<&str> = TRIGGERS.iter().map(|(table, _, _)| *table).collect();
        let names: Vec<&str> = TRIGGERS.iter().map(|(_, name, _)| *name).collect();
        let always: Vec<bool> = TRIGGERS.iter().map(|(_, _, always)| *always).collect();
        let mut missing: Vec<String> = sqlx::query_scalar(MISSING_TRIGGERS)
            .bind(tables)
            .bind(names)
            .bind(always)
            .fetch_all(&self.pool)
            .await?;
        missing.extend(
            sqlx::query_scalar::<_, String>(MISSING_INDEXES)
                .bind(INDEXES.to_vec())
                .fetch_all(&self.pool)
                .await?,
        );
        if sqlx::query_scalar::<_, bool>(MISSING_FINGERPRINT)
            .fetch_one(&self.pool)
            .await?
        {
            missing.push("axa_outbox_fingerprint".to_string());
        }
        if missing.is_empty() {
            Ok(())
        } else {
            Err(sqlx::Error::Configuration(
                format!(
                    "missing, disabled or outdated outbox objects {}: run SETUP_STATEMENTS",
                    missing.join(", ")
                )
                .into(),
            ))
        }
    }

    /// Open sealed payloads with `keys`, the same keys the service's [`Writer`] seals
    /// with. A sealed payload that no key here opens is left as it was, and the relay
    /// logs that it is stuck.
    ///
    /// [`Writer`]: crate::Writer
    #[cfg(feature = "encryption")]
    #[must_use]
    pub fn opening(mut self, keys: Keys) -> Self {
        self.keys = Some(keys);
        self.scan_from = Arc::new(AtomicI64::new(0));
        self
    }

    /// The id this relay writes on its attempts.
    #[must_use]
    pub fn relay(&self) -> Uuid {
        self.relay
    }

    /// Check the database connection.
    ///
    /// # Errors
    ///
    /// Fails when the database does not answer.
    pub async fn ping(&self) -> Result<(), sqlx::Error> {
        sqlx::query("SELECT 1").execute(&self.pool).await?;
        Ok(())
    }

    /// Take up to [`OutboxOptions::batch_size`] events, oldest first, for this caller
    /// alone, having first recovered what a dead relay left. Each is decided with
    /// `decide`, in the claim's transaction. A refusal is recorded there with
    /// `record`. A hold sets a recheck time and writes no attempt. Each event
    /// returned is to be delivered and then passed to
    /// [`Outbox::delivered`], [`Outbox::failed`],
    /// [`Outbox::refused`], or [`Outbox::returned`], within
    /// [`OutboxOptions::stale_minutes`], or with [`Outbox::heartbeat`] along the way.
    ///
    /// # Errors
    ///
    /// Fails on a database error. A decision or record that fails for one event, one
    /// being recovered included, leaves that event as it was, to be tried again after
    /// [`OutboxOptions::hold_interval`], and is logged. The whole claim fails if
    /// the database skips a claimed attempt, the lease or a required retry delay.
    pub async fn claim<D, R>(&self, decide: D, record: R) -> Result<Vec<Claimed>, sqlx::Error>
    where
        D: AsyncFn(&Claimed, &mut PgConnection) -> Result<Decision, sqlx::Error>,
        R: AsyncFn(&Attempt, &mut PgConnection) -> Result<(), sqlx::Error>,
    {
        Ok(self.take(&decide, &record).await?.batch)
    }

    async fn take<D, R>(&self, decide: &D, record: &R) -> Result<Taken, sqlx::Error>
    where
        D: AsyncFn(&Claimed, &mut PgConnection) -> Result<Decision, sqlx::Error>,
        R: AsyncFn(&Attempt, &mut PgConnection) -> Result<(), sqlx::Error>,
    {
        const MAX_UNOPENED_PAGES: usize = 8;
        self.recover_with(record).await?;
        let claim = Uuid::new_v4();
        let mut transaction = self.pool.begin().await?;
        let mut taken = Taken::default();
        let mut after_id = self.scan_from.load(Ordering::Relaxed);
        let mut resume = 0_i64;
        let batch_limit = usize::try_from(self.options.batch_size).unwrap_or(0);
        // Step past unopened sealed events in pages so a full batch of rows lacking a
        // decryption key cannot starve newer events behind them, while still writing
        // nothing to the unopened rows (OBX-34). A claim that reads all the pages it may
        // leaves its place for the next, which would otherwise read the same ones for
        // ever; one that does not starts the next from the oldest again.
        for page in 1..=MAX_UNOPENED_PAGES {
            let remaining = batch_limit
                .checked_sub(taken.batch.len())
                .and_then(|left| i64::try_from(left).ok())
                .unwrap_or(0);
            if remaining <= 0 {
                break;
            }
            let rows = sqlx::query(CANDIDATES)
                .bind(remaining)
                .bind(&self.unordered)
                .bind(after_id)
                .fetch_all(&mut *transaction)
                .await?;
            let fetched = rows.len();
            let mut page_unopened = 0_usize;
            for row in &rows {
                let id: i64 = row.try_get("id")?;
                after_id = id;
                if self
                    .take_row(decide, record, &mut transaction, claim, row, &mut taken)
                    .await?
                {
                    count(&mut page_unopened, "unopened")?;
                }
            }
            if page_unopened == 0 || i64::try_from(fetched).ok() != Some(remaining) {
                break;
            }
            if page == MAX_UNOPENED_PAGES {
                resume = after_id;
                taken.exhausted_pages = true;
            }
        }
        if !taken.batch.is_empty() {
            let event_ids: Vec<Uuid> = taken.batch.iter().map(|event| event.event_id).collect();
            // A BEFORE trigger can skip individual inserts without an error.
            // No part of a batch may escape without its claim and lease.
            let claimed = sqlx::query(CLAIMED)
                .bind(event_ids)
                .bind(self.relay)
                .bind(claim)
                .execute(&mut *transaction)
                .await?;
            if usize::try_from(claimed.rows_affected()).ok() != Some(taken.batch.len()) {
                return Err(sqlx::Error::RowNotFound);
            }
            // Date the lease after decisions and attempts, while the batch is
            // still invisible. A post-commit refresh races another relay.
            sqlx::query(LEASE)
                .bind(claim)
                .bind(self.relay)
                .fetch_one(&mut *transaction)
                .await?;
        }
        transaction.commit().await?;
        self.scan_from.store(resume, Ordering::Relaxed);
        Ok(taken)
    }

    /// Process one candidate row in `take()`, returning `true` when it was sealed with a
    /// key this relay does not hold.
    async fn take_row<D, R>(
        &self,
        decide: &D,
        record: &R,
        transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        claim: Uuid,
        row: &PgRow,
        taken: &mut Taken,
    ) -> Result<bool, sqlx::Error>
    where
        D: AsyncFn(&Claimed, &mut PgConnection) -> Result<Decision, sqlx::Error>,
        R: AsyncFn(&Attempt, &mut PgConnection) -> Result<(), sqlx::Error>,
    {
        let charges: i32 = row.try_get("charges")?;
        let mut event = Claimed {
            id: row.try_get("id")?,
            attempts: charges.checked_add(1).ok_or_else(|| overflow("attempts"))?,
            event_id: row.try_get("event_id")?,
            topic: row.try_get("topic")?,
            kind: row.try_get("kind")?,
            key: row.try_get("key")?,
            tenant: row.try_get("tenant")?,
            payload: Value::Null,
            relay: self.relay,
            claim,
        };
        match self.payload_of(&event, row)? {
            Ok(payload) => event.payload = payload,
            Err(Unread::NoKey) => {
                count(&mut taken.unopened, "unopened")?;
                return Ok(true);
            }
            Err(Unread::Tampered) => {
                count(&mut taken.decided, "decided")?;
                let mut point = (&mut *transaction).begin().await?;
                match self.tampered(record, &event, &mut point).await {
                    Ok(()) => {
                        point.commit().await?;
                        tracing::error!(
                            id = event.id,
                            topic = event.topic,
                            kind = event.kind,
                            "outbox event no longer matches what was written, and is not published"
                        );
                    }
                    Err(error) => {
                        point.rollback().await?;
                        self.defer(transaction, &event, &error).await?;
                    }
                }
                return Ok(false);
            }
        }
        let mut point = (&mut *transaction).begin().await?;
        match self.decide_one(decide, record, &event, &mut point).await {
            Ok(Decided::Deliver) => {
                point.commit().await?;
                taken.batch.push(event);
            }
            Ok(decided) => {
                point.commit().await?;
                count(&mut taken.decided, "decided")?;
                if matches!(decided, Decided::Refused) {
                    tracing::info!(
                        id = event.id,
                        topic = event.topic,
                        kind = event.kind,
                        "outbox event refused by the service's decision"
                    );
                }
            }
            Err(error) => {
                point.rollback().await?;
                count(&mut taken.decided, "decided")?;
                self.defer(transaction, &event, &error).await?;
            }
        }
        Ok(false)
    }

    /// The payload of a candidate row, opened if it was sealed.
    fn payload_of(
        &self,
        event: &Claimed,
        row: &PgRow,
    ) -> Result<Result<Value, Unread>, sqlx::Error> {
        if !row.try_get::<bool, _>("intact")? {
            return Ok(Err(Unread::Tampered));
        }
        if let Some(payload) = row.try_get::<Option<Value>, _>("payload")? {
            return Ok(Ok(payload));
        }
        let Some(sealed) = row.try_get::<Option<Vec<u8>>, _>("sealed")? else {
            return Ok(Err(Unread::Tampered));
        };
        Ok(self.open_sealed(event.event_id, &sealed))
    }

    #[cfg(feature = "encryption")]
    fn open_sealed(&self, event_id: Uuid, sealed: &[u8]) -> Result<Value, Unread> {
        let Some(keys) = &self.keys else {
            return Err(Unread::NoKey);
        };
        match keys.open(event_id, sealed) {
            Ok(plain) => serde_json::from_slice(&plain).map_err(|_| Unread::Tampered),
            Err(Unopened::NoKey) => Err(Unread::NoKey),
            Err(Unopened::Tampered) => Err(Unread::Tampered),
        }
    }

    #[cfg(not(feature = "encryption"))]
    #[expect(clippy::unused_self, reason = "the same call as with the feature")]
    fn open_sealed(&self, _event_id: Uuid, _sealed: &[u8]) -> Result<Value, Unread> {
        Err(Unread::NoKey)
    }

    /// Fail a changed event for good, and record it, in the claim's transaction.
    async fn tampered<R>(
        &self,
        record: &R,
        event: &Claimed,
        point: &mut Transaction<'_, Postgres>,
    ) -> Result<(), sqlx::Error>
    where
        R: AsyncFn(&Attempt, &mut PgConnection) -> Result<(), sqlx::Error>,
    {
        let attempt = self
            .decided(point, event, Outcome::Failed, "tampered")
            .await?;
        record(&attempt, &mut **point).await
    }

    /// Ask the service about one event, and act on its answer, in a savepoint of the
    /// claim's transaction.
    async fn decide_one<D, R>(
        &self,
        decide: &D,
        record: &R,
        event: &Claimed,
        point: &mut Transaction<'_, Postgres>,
    ) -> Result<Decided, sqlx::Error>
    where
        D: AsyncFn(&Claimed, &mut PgConnection) -> Result<Decision, sqlx::Error>,
        R: AsyncFn(&Attempt, &mut PgConnection) -> Result<(), sqlx::Error>,
    {
        match decide(event, &mut **point).await? {
            Decision::Deliver => Ok(Decided::Deliver),
            Decision::Refuse(reason) => {
                let attempt = self
                    .decided(point, event, Outcome::Refused, &code(&reason))
                    .await?;
                record(&attempt, &mut **point).await?;
                Ok(Decided::Refused)
            }
            Decision::Hold => {
                sqlx::query(HOLD)
                    .bind(event.event_id)
                    .bind(self.options.hold_interval.as_secs_f64())
                    .fetch_one(&mut **point)
                    .await?;
                Ok(Decided::Held)
            }
        }
    }

    /// Write an outcome reached in the claim, on a row the claim holds.
    async fn decided(
        &self,
        point: &mut Transaction<'_, Postgres>,
        event: &Claimed,
        outcome: Outcome,
        reason: &str,
    ) -> Result<Attempt, sqlx::Error> {
        let id: i64 = sqlx::query_scalar(DECIDED)
            .bind(event.event_id)
            .bind(outcome.as_str())
            .bind(self.relay)
            .bind(event.claim)
            .bind(reason)
            .fetch_one(&mut **point)
            .await?;
        Ok(attempt_of(event, id, outcome, Some(reason.to_string())))
    }

    /// Leave an event whose decision or record failed as it was, to be decided again
    /// after a hold's wait rather than at once.
    async fn defer(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        event: &Claimed,
        error: &sqlx::Error,
    ) -> Result<(), sqlx::Error> {
        tracing::error!(
            id = event.id,
            topic = event.topic,
            kind = event.kind,
            error = error_label(error),
            "outbox decision or record failed, and the event waits"
        );
        sqlx::query(DEFER)
            .bind(event.event_id)
            .bind(self.options.hold_interval.as_secs_f64())
            .fetch_one(&mut **transaction)
            .await?;
        Ok(())
    }

    /// Say that publishing `event` is about to start, and answer whether to publish it:
    /// `false` once it is erased, its claim has ended or another relay owns it.
    /// This commits on the outbox's own connection. Until the next attempt,
    /// [`erase()`](crate::erase) answers [`Refused::InFlight`](crate::Refused::InFlight).
    /// [`Outbox::run`] does this by itself. A service's own loop calls it right before
    /// each publish, or an erasure may report success while the publisher still holds
    /// the payload.
    ///
    /// # Errors
    ///
    /// Fails on a database error, and then the event must not be published.
    pub async fn publishing(&self, event: &Claimed) -> Result<bool, sqlx::Error> {
        if event.relay != self.relay {
            return Ok(false);
        }
        let mut transaction = self.pool.begin().await?;
        sqlx::query(LOCK_EVENT)
            .bind(event.event_id)
            .execute(&mut *transaction)
            .await?;
        let marked = sqlx::query_scalar(SENDING)
            .bind(event.event_id)
            .bind(event.claim)
            .bind(self.relay)
            .fetch_optional(&mut *transaction)
            .await?;
        let publish = crate::applied(marked)?;
        transaction.commit().await?;
        Ok(publish)
    }

    /// Say, in the caller's `transaction`, that the broker has `events`, returning the
    /// attempts written, for the caller's audit. Call this only once the broker has
    /// acknowledged them. A claim given up on still counts, as an attempt of its own,
    /// because the broker has the event whoever says so. A claim already ended, or not
    /// this relay's, writes nothing.
    ///
    /// # Errors
    ///
    /// Fails on a database error, including a skipped delivery record. Roll back
    /// the transaction on error. Lost claims can lead to another delivery.
    pub async fn delivered(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        events: &[Claimed],
    ) -> Result<Vec<Attempt>, sqlx::Error> {
        let mut written = Vec::new();
        for event in events.iter().filter(|e| e.relay == self.relay) {
            sqlx::query(LOCK_EVENT)
                .bind(event.event_id)
                .execute(&mut **transaction)
                .await?;
            sqlx::query(LOCK_OWED)
                .bind(event.event_id)
                .execute(&mut **transaction)
                .await?;
            let id = sqlx::query_scalar::<_, Option<i64>>(DELIVERED)
                .bind(event.event_id)
                .bind(event.relay)
                .bind(event.claim)
                .fetch_optional(&mut **transaction)
                .await?;
            if let Some(id) = id {
                let id = id.ok_or(sqlx::Error::RowNotFound)?;
                written.push(attempt_of(event, id, Outcome::Delivered, None));
            }
        }
        Ok(written)
    }

    /// Charge `event` an attempt, for the broker's `reason`, in the caller's
    /// `transaction`. It is tried again after a wait, as `rejected`, or with no
    /// attempts left is `failed`. Answers the attempt written, or `None` when the claim
    /// was given up on, already ended or belongs to another relay.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn failed(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        event: &Claimed,
        reason: &str,
    ) -> Result<Option<Attempt>, sqlx::Error> {
        let wait = backoff(self.options.retry_backoff, event.attempts, MAX_BACKOFF)
            .ok_or_else(|| overflow("attempts"))?;
        self.ended(transaction, event, false, &code(reason), wait)
            .await
    }

    /// Refuse `event` for good, for `reason`, in the caller's `transaction`, as a
    /// decision made after the claim. Nothing puts it back. Answers the attempt
    /// written, or `None` when the claim was given up on, already ended or
    /// belongs to another relay.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn refused(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        event: &Claimed,
        reason: &str,
    ) -> Result<Option<Attempt>, sqlx::Error> {
        self.ended(transaction, event, true, &code(reason), Duration::ZERO)
            .await
    }

    async fn ended(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        event: &Claimed,
        refuse: bool,
        reason: &str,
        wait: Duration,
    ) -> Result<Option<Attempt>, sqlx::Error> {
        if event.relay != self.relay {
            return Ok(None);
        }
        let row = sqlx::query(ENDED)
            .bind(event.event_id)
            .bind(self.relay)
            .bind(event.claim)
            .bind(refuse)
            .bind(self.options.max_attempts)
            .bind(reason)
            .bind(wait.as_secs_f64())
            .fetch_optional(&mut **transaction)
            .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let id = row
            .try_get::<Option<i64>, _>("id")?
            .ok_or(sqlx::Error::RowNotFound)?;
        let outcome: String = row.try_get("outcome")?;
        let outcome = Outcome::parse(&outcome).unwrap_or(Outcome::Failed);
        Ok(Some(attempt_of(
            event,
            id,
            outcome,
            Some(reason.to_string()),
        )))
    }

    /// Give `events` back untouched, in the caller's `transaction`, charging nothing,
    /// for events not published. Counts each live event and claim pair once.
    /// Ignores expired claims and claims belonging to another relay.
    ///
    /// # Errors
    ///
    /// Fails on a database error, including a skipped return. Roll back the
    /// transaction on error so a partial batch cannot commit.
    pub async fn returned(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        events: &[Claimed],
    ) -> Result<u64, sqlx::Error> {
        self.give_back(transaction, events, None, Duration::ZERO)
            .await
    }

    async fn give_back(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        events: &[Claimed],
        reason: Option<&str>,
        wait: Duration,
    ) -> Result<u64, sqlx::Error> {
        let (event_ids, claims): (Vec<_>, Vec<_>) = events
            .iter()
            .filter(|event| event.relay == self.relay)
            .map(|event| (event.event_id, event.claim))
            .unzip();
        if event_ids.is_empty() {
            return Ok(0);
        }
        let (current, kept): (i64, i64) = sqlx::query_as(RETURNED)
            .bind(event_ids)
            .bind(claims)
            .bind(self.relay)
            .bind(reason.map(code))
            .bind(wait.as_secs_f64())
            .fetch_one(&mut **transaction)
            .await?;
        if kept != current {
            return Err(sqlx::Error::RowNotFound);
        }
        u64::try_from(kept).map_err(|_| overflow("returned"))
    }

    /// Report in for the claims of `events`, so a batch can take longer than
    /// [`OutboxOptions::stale_minutes`]. [`Outbox::run`] does this by itself. Answers
    /// how many distinct claims of this relay received the new time. An empty
    /// batch, or one with no claims of this relay, sends no statement.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn heartbeat(&self, events: &[Claimed]) -> Result<u64, sqlx::Error> {
        let mut claims: Vec<Uuid> = events
            .iter()
            .filter(|e| e.relay == self.relay)
            .map(|event| event.claim)
            .collect();
        claims.sort_unstable();
        claims.dedup();
        if claims.is_empty() {
            return Ok(0);
        }
        self.renew(&self.pool, &claims).await
    }

    async fn renew(&self, pool: &PgPool, claims: &[Uuid]) -> Result<u64, sqlx::Error> {
        let renewed: i64 = sqlx::query_scalar(HEARTBEAT)
            .bind(claims)
            .bind(self.relay)
            .fetch_one(pool)
            .await?;
        u64::try_from(renewed).map_err(|_| overflow("leases renewed"))
    }

    /// End every claim not heard from for [`OutboxOptions::stale_minutes`], with a
    /// `lost` attempt if the event has attempts left and an `abandoned` one if not,
    /// recording each with `record`, and editing nothing. Answers how many went back.
    /// [`Outbox::claim`] does this first. An event whose `record` fails stays claimed, is
    /// logged, and is tried again after [`OutboxOptions::hold_interval`], while the others
    /// go back.
    ///
    /// # Errors
    ///
    /// Fails on a database error, and then nothing is ended.
    pub async fn recover<R>(&self, record: R) -> Result<u64, sqlx::Error>
    where
        R: AsyncFn(&Attempt, &mut PgConnection) -> Result<(), sqlx::Error>,
    {
        self.recover_with(&record).await
    }

    async fn recover_with<R>(&self, record: &R) -> Result<u64, sqlx::Error>
    where
        R: AsyncFn(&Attempt, &mut PgConnection) -> Result<(), sqlx::Error>,
    {
        let mut transaction = self.pool.begin().await?;
        let stale = sqlx::query(STALE)
            .bind(self.options.stale_minutes)
            .fetch_all(&mut *transaction)
            .await?;
        let (mut lost, mut abandoned) = (0_u64, 0_u64);
        for row in &stale {
            let event_id: Uuid = row.try_get("event_id")?;
            // A savepoint for each, so that one the service cannot record holds up
            // neither the others nor the claim after this.
            let mut point = (&mut *transaction).begin().await?;
            match self.recover_one(record, event_id, &mut point).await {
                Ok(outcome) => {
                    point.commit().await?;
                    if outcome == Outcome::Abandoned {
                        abandoned = abandoned
                            .checked_add(1)
                            .ok_or_else(|| overflow("abandoned"))?;
                    } else {
                        lost = lost.checked_add(1).ok_or_else(|| overflow("lost"))?;
                    }
                }
                Err(error) => {
                    point.rollback().await?;
                    tracing::error!(
                        id = row.try_get::<i64, _>("id")?,
                        error = error_label(&error),
                        "outbox recovery or its record failed, and the event waits"
                    );
                    sqlx::query(DEFER)
                        .bind(event_id)
                        .bind(self.options.hold_interval.as_secs_f64())
                        .fetch_one(&mut *transaction)
                        .await?;
                }
            }
        }
        sqlx::query(DROP_LEASES)
            .bind(self.options.stale_minutes)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        if abandoned > 0 {
            tracing::error!(
                abandoned,
                "outbox events failed for good, abandoned by relays"
            );
        }
        if lost > 0 {
            tracing::warn!(lost, "outbox events recovered from a lost relay");
        }
        Ok(lost)
    }

    /// End one stale claim, and record it, in a savepoint of the recovery's transaction.
    async fn recover_one<R>(
        &self,
        record: &R,
        event_id: Uuid,
        point: &mut Transaction<'_, Postgres>,
    ) -> Result<Outcome, sqlx::Error>
    where
        R: AsyncFn(&Attempt, &mut PgConnection) -> Result<(), sqlx::Error>,
    {
        let row = sqlx::query(RECOVER)
            .bind(event_id)
            .bind(self.options.max_attempts)
            .bind(self.relay)
            .fetch_one(&mut **point)
            .await?;
        let outcome: String = row.try_get("outcome")?;
        let outcome = Outcome::parse(&outcome).unwrap_or(Outcome::Lost);
        let attempt = Attempt {
            id: row.try_get("id")?,
            event_id,
            topic: row.try_get("topic")?,
            kind: row.try_get("kind")?,
            key: row.try_get("key")?,
            outcome,
            reason: None,
            relay: self.relay,
            claim: row.try_get("claim")?,
        };
        record(&attempt, &mut **point).await?;
        Ok(outcome)
    }

    /// Say what is owed, and what went out or was refused in the last hour. This reads
    /// only what is owed, and the last hour's outcomes.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn stats(&self) -> Result<Stats, sqlx::Error> {
        let row = sqlx::query(STATS).fetch_one(&self.pool).await?;
        let age = |column: &str| -> Result<Option<Duration>, sqlx::Error> {
            let seconds: Option<f64> = row.try_get(column)?;
            // An age below zero, from a clock set back, is unknown.
            Ok(seconds.and_then(|seconds| Duration::try_from_secs_f64(seconds).ok()))
        };
        Ok(Stats {
            pending: row.try_get("pending")?,
            claimed: row.try_get("claimed")?,
            held: row.try_get("held")?,
            failed: row.try_get("failed")?,
            tampered: row.try_get("tampered")?,
            delivered: row.try_get("delivered")?,
            refused: row.try_get("refused")?,
            oldest: age("oldest")?,
            oldest_held: age("oldest_held")?,
            oldest_failed: age("oldest_failed")?,
        })
    }

    /// Relay until `shutdown` changes to `true`.
    ///
    /// Each event is first decided with `decide`, in the claim's transaction. Those
    /// to deliver are published with `publish`, which answers `Ok` only once the broker
    /// has acknowledged the event, and a [`Failure`] otherwise. A publisher that says
    /// `Ok` without doing that, as one that only logs does, records deliveries nobody
    /// received. It runs in its own task, so a panic stops only that publish. Each
    /// outcome is then written, and `record` runs in its transaction before it commits.
    /// If `record` fails, the outcome rolls back, the event stays claimed to be
    /// recovered, and the rest of the batch goes back.
    ///
    /// On shutdown a publish in progress finishes, within
    /// [`OutboxOptions::publish_timeout`], and the rest of the batch goes back. Dropping
    /// every sender of `shutdown` counts as shutdown, before each event as well as
    /// between rounds. If shutdown arrives while the relay waits to mark
    /// a publish, that event goes back too. Run more than one relay by
    /// connecting more than once, or from more than one process.
    ///
    /// The decision and the record are required, as there is no form of `run` without
    /// them. A service with no rule and no audit says so with [`decide::deliver_all`] and
    /// [`record::nothing`]. This does not compile:
    ///
    /// ```compile_fail,E0061
    /// # async fn example(outbox: axa_transactional_outbox::Outbox, stopped: tokio::sync::watch::Receiver<bool>) {
    /// outbox
    ///     .run(|_event| async { Ok::<(), axa_transactional_outbox::Failure>(()) }, stopped)
    ///     .await;
    /// # }
    /// ```
    ///
    /// [`decide::deliver_all`]: crate::decide::deliver_all
    /// [`record::nothing`]: crate::record::nothing
    pub async fn run<D, P, F, R>(
        self,
        decide: D,
        publish: P,
        record: R,
        mut shutdown: watch::Receiver<bool>,
    ) where
        D: AsyncFn(&Claimed, &mut PgConnection) -> Result<Decision, sqlx::Error> + Send + Sync,
        P: Fn(Claimed) -> F + Send + Sync + 'static,
        F: Future<Output = Result<(), Failure>> + Send + 'static,
        R: AsyncFn(&Attempt, &mut PgConnection) -> Result<(), sqlx::Error> + Send + Sync,
    {
        let publish = Arc::new(publish);
        let mut pauses: i32 = 0;
        while !stopping(&shutdown) {
            let wait = match self.round(&decide, &publish, &record, &shutdown).await {
                Ok(Round::Worked) => {
                    pauses = 0_i32;
                    continue;
                }
                Ok(Round::Empty) => {
                    pauses = 0_i32;
                    Some(self.options.poll_interval)
                }
                Ok(Round::Stalled) => pause(self.options.poll_interval, &mut pauses),
                Err(error) => {
                    tracing::error!(error = error_label(&error), "outbox relay error");
                    pause(self.options.poll_interval, &mut pauses)
                }
            };
            let Some(wait) = wait else {
                tracing::error!(pauses, "outbox relay stopped: its pause count is invalid");
                return;
            };
            tokio::select! {
                () = tokio::time::sleep(wait) => {},
                changed = shutdown.changed() => {
                    // With no sender left, nothing could ever stop this loop.
                    if changed.is_err() {
                        break;
                    }
                },
            }
        }
    }

    /// Claim a batch and publish it in turn, recording each event as it goes, so that a
    /// crash repeats as few as it can.
    async fn round<D, P, F, R>(
        &self,
        decide: &D,
        publish: &Arc<P>,
        record: &R,
        shutdown: &watch::Receiver<bool>,
    ) -> Result<Round, sqlx::Error>
    where
        D: AsyncFn(&Claimed, &mut PgConnection) -> Result<Decision, sqlx::Error>,
        P: Fn(Claimed) -> F + Send + Sync + 'static,
        F: Future<Output = Result<(), Failure>> + Send + 'static,
        R: AsyncFn(&Attempt, &mut PgConnection) -> Result<(), sqlx::Error>,
    {
        let taken = self.take(decide, record).await?;
        if taken.unopened > 0 {
            tracing::error!(
                unopened = taken.unopened,
                "outbox holds sealed payloads that no key here opens"
            );
        }
        let batch = taken.batch;
        let Some(claim) = batch.first().map(|event| event.claim) else {
            return Ok(if taken.decided > 0 {
                Round::Worked
            } else if taken.exhausted_pages {
                // More pages follow after unopened sealed rows: yield and continue scanning.
                tokio::task::yield_now().await;
                Round::Worked
            } else if taken.unopened > 0 {
                Round::Stalled
            } else {
                Round::Empty
            });
        };
        let every = self.options.heartbeat_interval;
        // ARI-6: a heartbeat that does not fit in an instant cannot be waited for.
        let Some(first) = first_beat(Instant::now(), every) else {
            return Err(sqlx::Error::Protocol(
                "heartbeat_interval is too large to wait for".to_string(),
            ));
        };
        let mut beat = tokio::time::interval_at(first, every);
        beat.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let work = self.publish_batch(&batch, publish, record, shutdown);
        let round = with_heartbeat(work, beat, || async {
            match self.renew(&self.heartbeat_pool, &[claim]).await {
                Ok(0) => tracing::warn!("outbox heartbeat did not renew the lease"),
                Ok(_) => (),
                Err(error) => {
                    tracing::warn!(error = error_label(&error), "outbox heartbeat failed");
                }
            }
        })
        .await?;
        sqlx::query(END_LEASE)
            .bind(claim)
            .execute(&self.pool)
            .await?;
        Ok(round)
    }

    async fn publish_batch<P, F, R>(
        &self,
        batch: &[Claimed],
        publish: &Arc<P>,
        record: &R,
        shutdown: &watch::Receiver<bool>,
    ) -> Result<Round, sqlx::Error>
    where
        P: Fn(Claimed) -> F + Send + Sync + 'static,
        F: Future<Output = Result<(), Failure>> + Send + 'static,
        R: AsyncFn(&Attempt, &mut PgConnection) -> Result<(), sqlx::Error>,
    {
        let mut round = Round::Worked;
        for (place, event) in batch.iter().enumerate() {
            let Some(held) = batch.get(place..) else {
                break;
            };
            let Some((_, rest)) = held.split_first() else {
                break;
            };
            if stopping(shutdown) {
                self.hand_back(held, None, Duration::ZERO).await?;
                break;
            }
            let publishing = match self.publishing(event).await {
                Ok(publishing) => publishing,
                Err(error) => {
                    // None of these was published, so all go back, charged nothing.
                    // This one waits, so that it holds up no other key if it fails again.
                    if let Err(also) = self.hold_back(held, "not_started").await {
                        tracing::error!(
                            error = error_label(&also),
                            "outbox could not give back a batch"
                        );
                    }
                    return Err(error);
                }
            };
            if !publishing {
                tracing::info!(
                    id = event.id,
                    "outbox event was erased or its claim ended; skipping publish"
                );
                continue;
            }
            // The mark can wait behind an erasure. If shutdown arrived
            // meanwhile, return this event too and clear its sending mark.
            if stopping(shutdown) {
                self.hand_back(held, None, Duration::ZERO).await?;
                break;
            }
            let publish = Arc::clone(publish);
            let event_for_work = event.clone();
            let work = async move { publish(event_for_work).await };
            let outcome = match attend(work, self.options.publish_timeout).await {
                Published::Sent => self.settle(record, event, None).await,
                Published::Failed(Failure::Rejected(reason)) => {
                    self.settle(record, event, Some(&reason)).await
                }
                Published::Failed(Failure::Unavailable(reason)) => {
                    tracing::warn!(id = event.id, "outbox publisher is unavailable");
                    self.hold_back(held, &reason).await?;
                    round = Round::Stalled;
                    break;
                }
                Published::TimedOut => {
                    tracing::warn!(id = event.id, "outbox publish timed out");
                    round = Round::Stalled;
                    self.settle(record, event, Some("timed_out")).await
                }
            };
            if let Err(error) = outcome {
                // The event stays claimed, to be recovered. The rest go back now.
                if let Err(also) = self.hand_back(rest, None, Duration::ZERO).await {
                    tracing::error!(
                        error = error_label(&also),
                        "outbox could not give back a batch"
                    );
                }
                return Err(error);
            }
            if matches!(round, Round::Stalled) {
                self.hand_back(rest, None, Duration::ZERO).await?;
                break;
            }
        }
        Ok(round)
    }

    /// Write one event's outcome, delivered or charged for `failure`, and record it, in
    /// one transaction.
    async fn settle<R>(
        &self,
        record: &R,
        event: &Claimed,
        failure: Option<&str>,
    ) -> Result<(), sqlx::Error>
    where
        R: AsyncFn(&Attempt, &mut PgConnection) -> Result<(), sqlx::Error>,
    {
        let mut transaction = self.pool.begin().await?;
        let attempt = match failure {
            None => self
                .delivered(&mut transaction, std::slice::from_ref(event))
                .await?
                .pop(),
            Some(reason) => self.failed(&mut transaction, event, reason).await?,
        };
        if let Some(attempt) = &attempt {
            record(attempt, &mut *transaction).await?;
        }
        transaction.commit().await?;
        let (id, topic, kind, attempts) = (event.id, &event.topic, &event.kind, event.attempts);
        match attempt.map(|attempt| attempt.outcome) {
            Some(Outcome::Failed) => {
                tracing::error!(id, topic, kind, attempts, "outbox event failed for good");
            }
            Some(Outcome::Rejected) => {
                tracing::warn!(id, topic, kind, attempts, "outbox event will be retried");
            }
            Some(_) => {}
            None => tracing::warn!(id, topic, kind, attempts, "outbox claim was given up on"),
        }
        Ok(())
    }

    /// Give `events` back in a transaction of the relay's own.
    async fn hand_back(
        &self,
        events: &[Claimed],
        reason: Option<&str>,
        wait: Duration,
    ) -> Result<(), sqlx::Error> {
        if events.is_empty() {
            return Ok(());
        }
        let mut transaction = self.pool.begin().await?;
        self.give_back(&mut transaction, events, reason, wait)
            .await?;
        transaction.commit().await
    }

    /// Give `held` back after an outage, charging nothing. The first keeps the reason,
    /// and waits [`OutboxOptions::retry_backoff`], so that one event a publisher wrongly
    /// calls an outage holds up its own key and no other.
    async fn hold_back(&self, held: &[Claimed], reason: &str) -> Result<(), sqlx::Error> {
        let Some((first, rest)) = held.split_at_checked(1) else {
            return Ok(());
        };
        let mut transaction = self.pool.begin().await?;
        self.give_back(
            &mut transaction,
            first,
            Some(reason),
            self.options.retry_backoff,
        )
        .await?;
        self.give_back(&mut transaction, rest, None, Duration::ZERO)
            .await?;
        transaction.commit().await
    }
}

/// Aborts the spawned publisher task if [`attend`] returns early or is dropped.
struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A single heartbeat future lives across the whole batch, including the
/// publishing mark, audit callback, settlement and any hand-back. Dropping
/// the batch cancels it, and a stalled heartbeat never delays the work.
async fn with_heartbeat<F, B, BeatFut>(work: F, mut beat: Interval, mut send: B) -> F::Output
where
    F: Future,
    B: FnMut() -> BeatFut,
    BeatFut: Future<Output = ()>,
{
    let report = async {
        loop {
            beat.tick().await;
            send().await;
        }
    };
    tokio::select! {
        result = work => result,
        never = report => never,
    }
}

/// Run the publisher in its own task to contain a panic or timeout.
async fn attend<F>(work: F, publish_timeout: Duration) -> Published
where
    F: Future<Output = Result<(), Failure>> + Send + 'static,
{
    let mut job = AbortOnDrop(tokio::spawn(work));
    tokio::select! {
        biased;
        () = tokio::time::sleep(publish_timeout) => Published::TimedOut,
        finished = &mut job.0 => match finished {
            Ok(Ok(())) => Published::Sent,
            Ok(Err(failure)) => Published::Failed(failure),
            Err(_) => Published::Failed(Failure::rejected("publisher_panicked")),
        },
    }
}

/// The attempt an outcome for `event` wrote.
fn attempt_of(event: &Claimed, id: i64, outcome: Outcome, reason: Option<String>) -> Attempt {
    Attempt {
        id,
        event_id: event.event_id,
        topic: event.topic.clone(),
        kind: event.kind.clone(),
        key: event.key.clone(),
        outcome,
        reason,
        relay: event.relay,
        claim: event.claim,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_error_labels_never_include_the_message() {
        use sqlx::Error;

        for (error, label) in [
            (Error::RowNotFound, "row_not_found"),
            (Error::PoolClosed, "pool_closed"),
            (Error::PoolTimedOut, "pool_timeout"),
            (Error::Io(std::io::Error::other("private key value")), "io"),
            (
                Error::Protocol("private callback detail".into()),
                "protocol",
            ),
            (
                Error::Configuration("private connection detail".into()),
                "other",
            ),
        ] {
            assert_eq!(error_label(&error), label);
        }
    }

    #[test]
    fn each_retry_waits_twice_as_long_up_to_a_limit() {
        let short = Duration::from_millis(1);
        assert_eq!(
            backoff(short, 18, MAX_BACKOFF),
            Some(Duration::from_millis(131_072))
        );
        assert_eq!(backoff(short, 23, MAX_BACKOFF), Some(MAX_BACKOFF));
        assert_eq!(
            backoff(Duration::ZERO, i32::MAX, MAX_BACKOFF),
            Some(Duration::ZERO)
        );
        let base = Duration::from_secs(5);
        assert_eq!(backoff(base, 1, MAX_BACKOFF), Some(base));
        assert_eq!(backoff(base, 2, MAX_BACKOFF), Some(base * 2));
        assert_eq!(backoff(base, 3, MAX_BACKOFF), Some(base * 4));
        assert_eq!(backoff(base, 1_000, MAX_BACKOFF), Some(MAX_BACKOFF));
        assert_eq!(backoff(base, 0, MAX_BACKOFF), None);
        assert_eq!(backoff(base, i32::MIN, MAX_BACKOFF), None);
    }

    #[test]
    fn an_outage_waits_longer_each_time_up_to_a_minute() {
        let base = Duration::from_secs(1);
        assert_eq!(backoff(base, 1, MAX_PAUSE), Some(base));
        assert_eq!(backoff(base, 3, MAX_PAUSE), Some(base * 4));
        assert_eq!(backoff(base, 1_000, MAX_PAUSE), Some(MAX_PAUSE));
    }

    #[test]
    fn a_count_that_does_not_fit_is_an_error_naming_it() {
        let mut figure = 1_usize;
        count(&mut figure, "attempts").unwrap();
        assert_eq!(figure, 2);
        figure = usize::MAX;
        let error = count(&mut figure, "attempts").unwrap_err();
        assert_eq!(figure, usize::MAX);
        assert!(error.to_string().contains("attempts"));
    }

    #[test]
    fn a_pause_doubles_to_a_minute_and_a_count_past_the_type_stays_at_its_maximum() {
        let base = Duration::from_secs(1);
        let mut pauses = 0_i32;
        assert_eq!(pause(base, &mut pauses), Some(base));
        assert_eq!(pause(base, &mut pauses), Some(base * 2));
        assert_eq!(pauses, 2_i32);
        pauses = i32::MAX - 1_i32;
        assert_eq!(pause(base, &mut pauses), Some(MAX_PAUSE));
        assert_eq!(pause(base, &mut pauses), Some(MAX_PAUSE));
        assert_eq!(pauses, i32::MAX);
    }

    #[test]
    fn a_first_beat_that_does_not_fit_an_instant_has_no_time() {
        let now = Instant::now();
        assert_eq!(
            first_beat(now, Duration::from_secs(30)),
            Some(now + Duration::from_secs(30))
        );
        assert_eq!(first_beat(now, Duration::MAX), None);
    }

    #[tokio::test]
    async fn sync_publisher_panic_inside_work_is_caught_by_attend() {
        let outcome = attend(
            async {
                fn panics() -> std::future::Ready<Result<(), Failure>> {
                    panic!("sync publisher panic")
                }
                panics().await
            },
            Duration::from_secs(5),
        )
        .await;
        assert!(matches!(
            outcome,
            Published::Failed(Failure::Rejected(ref reason)) if reason == "publisher_panicked"
        ));
    }

    #[tokio::test]
    async fn stalled_heartbeat_does_not_block_publish_timeout() {
        struct Guard(Arc<std::sync::atomic::AtomicBool>);
        impl Drop for Guard {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let beat = tokio::time::interval(Duration::from_millis(5));
        let started = Instant::now();
        let aborted = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let aborted_guard = aborted.clone();
        let outcome = with_heartbeat(
            attend(
                async move {
                    let _guard = Guard(aborted_guard);
                    std::future::pending::<Result<(), Failure>>().await
                },
                Duration::from_millis(40),
            ),
            beat,
            std::future::pending::<()>,
        )
        .await;
        assert!(matches!(outcome, Published::TimedOut));
        assert!(started.elapsed() < Duration::from_millis(500));
        tokio::task::yield_now().await;
        assert!(aborted.load(Ordering::SeqCst));
    }
}
