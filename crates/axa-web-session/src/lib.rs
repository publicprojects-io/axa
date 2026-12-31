//! Web sessions for Axum services, over [`axum_session`], with safe defaults.
//!
//! `axum_session` does the work. This crate decides what a service gets if it
//! says nothing, because a session that fails open gives no sign of it:
//!
//! | Setting | `axum_session` alone | [`SessionOptions::production`] |
//! |---|---|---|
//! | Cookie signing | Off until a key is set | Required |
//! | Data in the database | Plain text until a key is set | Encrypted, key required |
//! | `Secure` cookie | Off | On |
//! | `SameSite` | `Lax` | `Lax` |
//! | Session lifetime | 6 hours | 8 hours |
//! | Cookie lifetime | 100 days | 7 days |
//! | Ended a fixed time after sign-in, however busy | No | Yes, 7 days |
//! | Bound to the client's IP | Yes, when signed | No: phones change networks |
//! | Stored for an anonymous visitor | Yes | No, until [`sign_in`] |
//!
//! Unsigned cookies are possible only through [`SessionOptions::development`].
//!
//! ```
//! use axa_web_session::{Session, SessionNullPool, SessionOptions, layer, memory_store};
//! use axum::{Router, routing::get};
//!
//! async fn sign_in(session: Session<SessionNullPool>) -> &'static str {
//!     axa_web_session::sign_in(&session);
//!     session.set("user", "ada");
//!     "signed in"
//! }
//!
//! # async fn run() -> Result<(), axa_web_session::Error> {
//! let options = SessionOptions::development();
//! let store = memory_store(&options).await?;
//! let app: Router = Router::new().route("/", get(sign_in)).layer(layer(store, &options));
//! # Ok(())
//! # }
//! ```
//!
//! # Keys
//!
//! Give a production service two different keys of at least [`MIN_KEY_BYTES`]
//! bytes, from a secret store. They must stay the same across restarts and
//! replicas: a new signing key signs everyone out.
//!
//! # Signing in
//!
//! **Nothing is stored for a visitor until a service says so.** A visitor keeps no
//! new cookie and has no stored session, so bots and
//! health probes cost no row, and nobody is tracked before they have agreed to
//! anything. So `session.set` on an
//! anonymous visitor is forgotten at the end of the request.
//!
//! - Call [`sign_in`] when someone signs in. It starts storing the session and
//!   gives it a new identifier, so one planted beforehand is worthless. Under
//!   [`layer`] that identifier goes to the signing request alone, once its handler has
//!   returned, and a request dropped before then signs nobody in. So call it in the
//!   handler's own task, not in one it spawns.
//! - Call [`sign_out`] when someone signs out. It ends the session on every replica
//!   that shares the database: see [Replicas](#replicas).
//! - A session in use stays alive past its [`SessionOptions::lifetime`], as each
//!   request extends it. [`layer`] ends one at [`SessionOptions::sign_in_lifetime`]
//!   after [`sign_in`], however busy, so a stolen cookie stops working in time. The
//!   next request after that is an anonymous visitor's.
//! - Call [`persist`] (or [`Session::set_store`]) to store a session for any other
//!   reason, such as a basket. [`SessionOptions::store_every_visitor`] stores them all.
//!
//! # Replicas
//!
//! With a database, each request reads its session's row and writes it back, and
//! nothing of a session stays in memory between requests. So a session ended or
//! changed on one replica is ended or changed on all of them, for about five short
//! queries a request that carries a session cookie. [`layer`] also covers what
//! `axum_session` leaves open:
//!
//! - A request dropped part way, as when a client goes away or a timeout ends it, does
//!   not stop a later [`sign_out`] from deleting the session.
//! - Requests sent at once with one cookie, as a page sends them, share the session, and
//!   none ends it for the others. Where the session is signed in, they take turns at
//!   reading it and at writing it, and their handlers run together. Where it is not,
//!   they run one at a time: see [Requests at once](#requests-at-once).
//! - A request still running when its session is signed out elsewhere does not write
//!   the session back. A sign-out also leaves a row named for the session with
//!   `.ended` after it, which a write already on its way cannot take away. It expires
//!   with the sessions, and [`SessionStore::count`] counts it until it is cleared.
//! - A request that changes nothing in its session does not write it back over what
//!   another replica wrote while it ran. Two requests that both change one session on
//!   different replicas do not merge: the later write stands.
//! - If sign-in replaces a stored session during another handler, the older response
//!   leaves the new session cookies alone. This includes a delayed read carrying
//!   the old identifier in opt-in mode, even with in-memory sessions.
//! - A session whose row cannot be read is not replaced with an empty one. The row is
//!   read once more, and if that fails too the answer is `503` and the row is kept.
//!
//! For predictable removal of expired rows, schedule `store.cleanup().await` for
//! each database store and retry failures. The upstream sweeper runs for only one
//! store per process and can stop after an error. Expired sessions remain invalid.
//!
//! # Requests at once
//!
//! Someone who plants a session in another's browser holds its cookie too, and can
//! send it while that person signs in. So a process runs the requests of a stored
//! session that is **not signed in** one at a time, handlers and all, and none of them
//! sees what a sign-in stores. A visitor with no stored session is not held up. Keep
//! such handlers short: one that waits a long time, as a long poll does, holds the
//! others of its session until it answers, and one that calls this service again with
//! the same cookie waits for itself.
//!
//! Where a session is **already signed in**, its handlers run together. If one calls
//! [`sign_in`] again, the others get no new cookie and write nothing while it runs,
//! but one still running can read what it stores. To change who is signed in, call
//! [`sign_out`] in one request and [`sign_in`] in the next.
//!
//! # Forms
//!
//! A browser sends the session cookie with a form posted from another site unless
//! `SameSite` stops it, and `Lax` does not cover every case. So put
//! [`csrf_token`] in each form, and check it with [`csrf_verify`] before acting on
//! the post. Asking for a token stores the session, because the token lives there.
//!
//! Serve the application with connection information, as `axa`'s `server` module
//! does: `into_make_service_with_connect_info`.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    convert::Infallible,
    fmt,
    future::poll_fn,
    marker::PhantomData,
    pin::{Pin, pin},
    sync::{
        Arc, Mutex, PoisonError, Weak,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    task::{Context, Poll},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use axum_session::{DatabaseError, DatabasePool, IdGenerator};
pub use axum_session::{
    Key, ReadOnlySession, SameSite, Session, SessionConfig, SessionError, SessionLayer,
    SessionMode, SessionNullPool, SessionStore,
};
#[cfg(feature = "postgres")]
pub use axum_session_sqlx::{SessionPgPool, SessionPgSession, SessionPgSessionStore};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};
use tower_layer::{Layer, Stack};
use tower_service::Service;
use uuid::Uuid;

/// The fewest bytes a key may have. `axum_session` panics on a shorter one, so
/// this crate refuses it first.
pub const MIN_KEY_BYTES: usize = 64;

/// How long a session lasts without being used, by default.
pub const DEFAULT_LIFETIME: Duration = Duration::from_hours(8);

/// How long a long-term session and its cookie last, by default.
pub const DEFAULT_MAX_LIFETIME: Duration = Duration::from_hours(24 * 7);

/// How long a session lasts after [`sign_in`], however busy, by default.
pub const DEFAULT_SIGN_IN_LIFETIME: Duration = DEFAULT_MAX_LIFETIME;

/// A session failure.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A key is too short.
    #[error("the session {name} key has {length} bytes and needs at least {MIN_KEY_BYTES}")]
    KeyTooShort {
        /// Which key.
        name: &'static str,
        /// How many bytes it has.
        length: usize,
    },
    /// The signing and database keys are the same.
    #[error("the session signing and database keys must differ")]
    SameKey,
    /// A lifetime that does not fit.
    #[error("the session lifetime is too long")]
    LifetimeTooLong,
    /// The store failed.
    #[error(transparent)]
    Store(#[from] SessionError),
}

const MAX_FRESH_IDS: usize = 16_384;

/// Bounded O(1) tracker of unredeemed newly minted session IDs.
#[derive(Default)]
struct FreshIds {
    order: VecDeque<String>,
    present: HashSet<String>,
}

impl FreshIds {
    fn insert(&mut self, id: String) {
        if self.present.contains(&id) {
            return;
        }
        while self.order.len() >= MAX_FRESH_IDS {
            if let Some(evicted) = self.order.pop_front() {
                self.present.remove(&evicted);
            }
        }
        self.present.insert(id.clone());
        self.order.push_back(id);
    }

    fn take(&mut self, id: &str) -> bool {
        self.present.remove(id)
    }
}

#[derive(Clone, Default)]
struct FreshIdGenerator(Arc<Mutex<FreshIds>>);

impl fmt::Debug for FreshIdGenerator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FreshIdGenerator").finish()
    }
}

impl IdGenerator for FreshIdGenerator {
    fn generate(&self) -> String {
        let id = Uuid::new_v4().to_string();
        let mut fresh = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        fresh.insert(id.clone());
        id
    }
}

/// How a service's sessions behave.
#[derive(Clone)]
pub struct SessionOptions {
    cookie_name: String,
    table_name: String,
    lifetime: Duration,
    max_lifetime: Duration,
    sign_in_lifetime: Duration,
    secure: bool,
    store_every_visitor: bool,
    create_table: bool,
    signing_key: Option<Key>,
    database_key: Option<Key>,
    fresh_ids: Arc<Mutex<FreshIds>>,
}

#[expect(
    clippy::missing_fields_in_debug,
    reason = "fresh_ids is internal cookie tracking, not configuration"
)]
impl fmt::Debug for SessionOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Whether the keys are there, and never what they are.
        f.debug_struct("SessionOptions")
            .field("cookie_name", &self.cookie_name)
            .field("table_name", &self.table_name)
            .field("lifetime", &self.lifetime)
            .field("max_lifetime", &self.max_lifetime)
            .field("sign_in_lifetime", &self.sign_in_lifetime)
            .field("secure", &self.secure)
            .field("store_every_visitor", &self.store_every_visitor)
            .field("create_table", &self.create_table)
            .field("signed", &self.signing_key.is_some())
            .field("encrypted", &self.database_key.is_some())
            .finish()
    }
}

fn key(name: &'static str, bytes: &[u8]) -> Result<Key, Error> {
    if bytes.len() < MIN_KEY_BYTES {
        return Err(Error::KeyTooShort {
            name,
            length: bytes.len(),
        });
    }
    Ok(Key::from(bytes))
}

impl SessionOptions {
    /// Signed cookies over HTTPS, with session data encrypted in the database.
    ///
    /// # Errors
    ///
    /// Fails when a key is under [`MIN_KEY_BYTES`], or the two are the same.
    pub fn production(signing_key: &[u8], database_key: &[u8]) -> Result<Self, Error> {
        let signing = key("signing", signing_key)?;
        let database = key("database", database_key)?;
        // The keys, not the bytes given: `Key` keeps the first 64, so longer inputs
        // that differ only after them are one key. `Key` compares in constant time.
        if signing == database {
            return Err(Error::SameKey);
        }
        Ok(Self {
            secure: true,
            signing_key: Some(signing),
            database_key: Some(database),
            ..Self::development()
        })
    }

    /// Unsigned cookies over plain HTTP, for a developer's machine and for tests.
    /// Anyone can forge these, so it does not belong in production.
    #[must_use]
    pub fn development() -> Self {
        Self {
            cookie_name: "session".to_string(),
            table_name: "sessions".to_string(),
            lifetime: DEFAULT_LIFETIME,
            max_lifetime: DEFAULT_MAX_LIFETIME,
            sign_in_lifetime: DEFAULT_SIGN_IN_LIFETIME,
            secure: false,
            store_every_visitor: false,
            create_table: true,
            signing_key: None,
            database_key: None,
            fresh_ids: Arc::default(),
        }
    }

    /// Name the cookie.
    #[must_use]
    pub fn cookie_name(mut self, name: impl Into<String>) -> Self {
        self.cookie_name = name.into();
        self
    }

    /// Name the Postgres table.
    #[must_use]
    pub fn table_name(mut self, name: impl Into<String>) -> Self {
        self.table_name = name.into();
        self
    }

    /// How long a session lasts without being used.
    #[must_use]
    pub fn lifetime(mut self, lifetime: Duration) -> Self {
        self.lifetime = lifetime;
        self
    }

    /// How long a long-term session and its cookie last.
    #[must_use]
    pub fn max_lifetime(mut self, max_lifetime: Duration) -> Self {
        self.max_lifetime = max_lifetime;
        self
    }

    /// How long a session lasts after [`sign_in`], however busy. [`layer`] ends it
    /// then, and the visitor signs in again.
    #[must_use]
    pub fn sign_in_lifetime(mut self, sign_in_lifetime: Duration) -> Self {
        self.sign_in_lifetime = sign_in_lifetime;
        self
    }

    /// Store a session for every visitor, including one who has agreed to
    /// nothing. Each new visitor then costs memory, and a database row, for as
    /// long as the session lasts, so mount the layer only on routes that need it.
    #[must_use]
    pub fn store_every_visitor(mut self) -> Self {
        self.store_every_visitor = true;
        self
    }

    /// Whether starting a store creates its table, if it is not there. It does
    /// unless this says otherwise. Say `false` when the database role may not create
    /// tables, or when every change to the schema goes through the service's own
    /// migrations: make the table there, as [`postgres_table_sql`] gives it.
    #[must_use]
    pub fn create_table(mut self, create: bool) -> Self {
        self.create_table = create;
        self
    }

    /// The `axum_session` settings these options describe.
    ///
    /// # Errors
    ///
    /// Fails when a lifetime does not fit `axum_session`'s duration type.
    pub fn config(&self) -> Result<SessionConfig, Error> {
        let duration =
            |value: Duration| time::Duration::try_from(value).map_err(|_| Error::LifetimeTooLong);
        let max_lifetime = duration(self.max_lifetime)?;
        let mut config = SessionConfig::default()
            .with_session_name(self.cookie_name.clone())
            .with_table_name(self.table_name.clone())
            // `axum_session` 0.23 no longer makes the table unless asked, and this
            // crate's stores do unless a service says otherwise.
            .with_database_initiation(self.create_table)
            .with_lifetime(duration(self.lifetime)?)
            .with_max_lifetime(max_lifetime)
            .with_max_age(Some(max_lifetime))
            .with_secure(self.secure)
            .with_http_only(true)
            .with_cookie_same_site(SameSite::Lax)
            .with_hashed_ip(false)
            .with_ip_and_user_agent(false);
        if !self.store_every_visitor {
            config = config
                .with_mode(SessionMode::OptIn)
                .with_id_generator(FreshIdGenerator(Arc::clone(&self.fresh_ids)));
        }
        if let Some(key) = &self.signing_key {
            config = config.with_key(key.clone());
        }
        if let Some(key) = &self.database_key {
            config = config.with_database_key(key.clone());
        }
        Ok(config)
    }
}

/// Marks sessions explicitly persisted by the application so a subsequent [`Session::renew`]
/// does not cause opt-in mode to discard storage on the next request.
const STORED_KEY: &str = "axa.stored";

/// Set on every session a database keeps. A session that comes back with none of this
/// crate's marks may be one whose row could not be read.
const KEPT_KEY: &str = "axa.kept";

/// Set by [`sign_out`], so [`layer`] deletes the row itself.
const SIGNED_OUT_KEY: &str = "axa.signed_out";

/// Where a form's token lives in the session.
const CSRF_KEY: &str = "axa.csrf";

/// Where the time of sign-in lives in the session, in milliseconds since 1970.
const SIGNED_IN_KEY: &str = "axa.signed_in_at";

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}

/// Start storing `session` for custom state (such as a basket or preference) across
/// requests in opt-in mode, even if the session identifier is later renewed.
pub fn persist<T>(session: &Session<T>)
where
    T: DatabasePool + Clone + fmt::Debug + Sync + Send + 'static,
{
    session.set_store(true);
    session.set(STORED_KEY, true);
}

/// The request whose handler is running, as [`sign_in`] marks it.
struct Signing {
    /// The identifier its session came with.
    id: String,
    /// The lock for that identifier, which counts the sign-ins not yet over.
    turns: Arc<IdTurns>,
    asked: AtomicBool,
}

impl Signing {
    fn ask(&self) {
        if !self.asked.swap(true, Ordering::SeqCst) {
            self.turns.signing.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn asked(&self) -> bool {
        self.asked.load(Ordering::SeqCst)
    }
}

tokio::task_local! {
    /// The request whose handler is running in this task, under [`layer`].
    static SIGNING: Arc<Signing>;
}

/// Start storing `session`, and give it a new identifier, so one planted before
/// sign-in is worthless. Any form token from before is dropped too.
///
/// Under [`layer`] the new identifier is made once the handler has returned, and goes
/// to this request alone, so call this in the handler's own task. A request dropped
/// before then signs nobody in.
pub fn sign_in<T>(session: &Session<T>)
where
    T: DatabasePool + Clone + fmt::Debug + Sync + Send + 'static,
{
    persist(session);
    session.remove(CSRF_KEY);
    session.set(SIGNED_IN_KEY, now_ms());
    // `renew` only flags the session, which other requests share, and the first of them to
    // end would take the new identifier. So [`SignInDeadlineService`] sets the flag, for
    // this request.
    let id = session.get_session_id();
    let deferred = SIGNING.try_with(|signing| {
        let own = signing.id == id;
        if own {
            signing.ask();
        }
        own
    });
    if !deferred.is_ok_and(|own| own) {
        session.renew();
    }
}

/// End `session`, here and in the store. Its data is gone at once, and [`layer`]
/// deletes its row before the response is sent. If the database cannot delete it, the
/// response is a `503`, as the session has not ended. End the request here.
/// Destruction takes effect when the handler returns, so call [`sign_in`] only
/// in a subsequent request.
pub fn sign_out<T>(session: &Session<T>)
where
    T: DatabasePool + Clone + fmt::Debug + Sync + Send + 'static,
{
    // `destroy` alone only takes effect once `axum_session` counts no other request,
    // and a dropped request is counted for good.
    session.clear();
    session.set(SIGNED_OUT_KEY, true);
    session.destroy();
}

/// The session's form token, made if it has none. This stores the session.
#[must_use]
pub fn csrf_token<T>(session: &Session<T>) -> String
where
    T: DatabasePool + Clone + fmt::Debug + Sync + Send + 'static,
{
    if let Some(token) = session.get::<String>(CSRF_KEY) {
        return token;
    }
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    persist(session);
    session.set(CSRF_KEY, &token);
    token
}

/// Whether `submitted` is the session's form token. Refuses a session with none.
#[must_use]
pub fn csrf_verify<T>(session: &Session<T>, submitted: &str) -> bool
where
    T: DatabasePool + Clone + fmt::Debug + Sync + Send + 'static,
{
    session
        .get::<String>(CSRF_KEY)
        .is_some_and(|token| same_text(&token, submitted))
}

/// Compare in time that depends only on `a`'s length.
fn same_text(a: &str, b: &str) -> bool {
    same_bytes(a.as_bytes(), b.as_bytes())
}

/// Compare in time that depends only on `expected`'s length.
fn same_bytes(expected: &[u8], sent: &[u8]) -> bool {
    let mut diff = u8::from(expected.len() != sent.len());
    for (index, &byte) in expected.iter().enumerate() {
        let other = sent.get(index).copied().unwrap_or(0_u8);
        diff |= byte ^ other;
    }
    std::hint::black_box(diff) == 0
}

/// A store over `client`.
///
/// # Errors
///
/// Fails when the options do not fit, or the store cannot start.
pub async fn store<T>(client: Option<T>, options: &SessionOptions) -> Result<SessionStore<T>, Error>
where
    T: DatabasePool + Clone + fmt::Debug + Sync + Send + 'static,
{
    let mut config = options.config()?;
    if client.is_some() {
        // The database is the one truth: a session held in memory would outlive its
        // end on another replica.
        config = config.with_memory_lifetime(time::Duration::ZERO);
    }
    Ok(SessionStore::new(client, config).await?)
}

/// A store held in this process. Replicas do not share it, and a restart loses it.
///
/// # Errors
///
/// Fails when the options do not fit.
pub async fn memory_store(
    options: &SessionOptions,
) -> Result<SessionStore<SessionNullPool>, Error> {
    store(None, options).await
}

/// A store in Postgres, creating its table if needed, unless
/// [`SessionOptions::create_table`] says not to.
///
/// # Errors
///
/// Fails when the options do not fit, or the table cannot be created.
#[cfg(feature = "postgres")]
pub async fn postgres_store(
    pool: sqlx::PgPool,
    options: &SessionOptions,
) -> Result<SessionPgSessionStore, Error> {
    store(Some(pool.into()), options).await
}

/// The statement that makes the Postgres table named `table_name`, as the store
/// makes it, for a service's own migration when [`SessionOptions::create_table`] is
/// `false`. It is the table of `axum_session_sqlx` 0.13. The name is written as
/// given, unquoted, so it must be a plain identifier the service chose.
#[cfg(feature = "postgres")]
#[must_use]
pub fn postgres_table_sql(table_name: &str) -> String {
    format!(
        "CREATE TABLE IF NOT EXISTS {table_name} (\n    \"id\" VARCHAR(128) NOT NULL PRIMARY KEY,\n    \"expires\" BIGINT NULL,\n    \"session\" TEXT NOT NULL\n)"
    )
}

/// The layer that gives handlers a [`Session`], ending each at the options'
/// [`SessionOptions::sign_in_lifetime`] after [`sign_in`], and keeping anonymous
/// visitors from persisting a session via unsigned `store` cookies in opt-in mode.
///
/// `options` are those `store` was made with. See [Replicas](crate#replicas) for what
/// it does with a database, and call it inside a Tokio runtime.
#[must_use]
pub fn layer<T>(
    store: SessionStore<T>,
    options: &SessionOptions,
) -> Stack<SignInDeadline<T>, SessionScope<T>>
where
    T: DatabasePool + Clone + fmt::Debug + Sync + Send + 'static,
{
    let deadline = SignInDeadline {
        lifetime_ms: u64::try_from(options.sign_in_lifetime.as_millis()).unwrap_or(u64::MAX),
        store_every_visitor: options.store_every_visitor,
        signed_cookies: options.signing_key.is_some(),
        cookie_name: options.cookie_name.clone(),
        table_name: options.table_name.clone(),
        fresh_ids: Arc::clone(&options.fresh_ids),
        ids: Arc::default(),
        // A row lives for a lifetime from its last write; the day more covers the
        // write itself and replicas whose clocks differ.
        row_lifetime_secs: options
            .lifetime
            .max(options.max_lifetime)
            .as_secs()
            .checked_add(86_400)
            .unwrap_or(u64::MAX),
        pool: PhantomData,
    };
    let scope = SessionScope {
        store,
        cookie_name: options.cookie_name.clone(),
        live: Arc::default(),
    };
    Stack::new(deadline, scope)
}

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// What requests that sent the same session cookie share while any of them runs.
struct Shared<T>
where
    T: DatabasePool + Clone + fmt::Debug + Sync + Send + 'static,
{
    store: SessionStore<T>,
    turns: Arc<AsyncMutex<()>>,
    /// Whether a request has read the session into `store`, so the next may not.
    read: AtomicBool,
}

/// What the requests now running share, by the session cookie they sent.
type Live<T> = Arc<Mutex<HashMap<String, Weak<Shared<T>>>>>;

/// A request's turn at what it shares, taken while `axum_session` reads the session into the
/// store, and again while it writes it back, but not while the handler runs.
///
/// `axum_session` puts a session it has read in the store with a count of one, whatever was
/// there. Two requests that read at once would then count as one, and the first to end would
/// take the session from the other, which ends by deleting its row. The end is the same: a
/// request that comes between the count reaching zero and the session's removal loses it.
#[derive(Clone)]
struct Turn {
    turns: Arc<AsyncMutex<()>>,
    taken: Arc<Mutex<Option<OwnedMutexGuard<()>>>>,
}

impl Turn {
    fn new(turns: &Arc<AsyncMutex<()>>) -> Self {
        Self {
            turns: Arc::clone(turns),
            taken: Arc::default(),
        }
    }

    /// Wait for a turn, and hold it until the request is over and has dropped this, however it
    /// ends.
    async fn take(&self) {
        let turn = Arc::clone(&self.turns).lock_owned().await;
        *self.taken.lock().unwrap_or_else(PoisonError::into_inner) = Some(turn);
    }

    /// Give up the turn while `handler` runs, and wait for another once it has.
    async fn pause<F: Future>(&self, handler: F) -> F::Output {
        drop(
            self.taken
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take(),
        );
        let output = handler.await;
        self.take().await;
        output
    }
}

/// The lock for one session identifier, shared by the requests now using it.
struct IdTurns {
    lock: Arc<AsyncMutex<()>>,
    /// How many requests have signed in and not yet ended.
    signing: AtomicUsize,
    id: String,
    ids: Ids,
}

/// The lock for each session identifier a running request uses.
///
/// The cookie a request sends names its session in more than one way, and requests of
/// a store held in this process do not take turns by cookie, so this is by identifier.
type Ids = Arc<Mutex<HashMap<String, Weak<IdTurns>>>>;

impl Drop for IdTurns {
    fn drop(&mut self) {
        let mut ids = self.ids.lock().unwrap_or_else(PoisonError::into_inner);
        // Another may have taken the identifier up since the last hold on this one went.
        if ids
            .get(&self.id)
            .is_some_and(|held| held.strong_count() == 0)
        {
            ids.remove(&self.id);
        }
    }
}

/// A request's turn at its session's identifier.
struct IdTurn {
    _guard: OwnedMutexGuard<()>,
    turns: Arc<IdTurns>,
}

impl IdTurn {
    async fn take(ids: &Ids, id: String) -> Self {
        let turns = {
            let mut held = ids.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(turns) = held.get(&id).and_then(Weak::upgrade) {
                turns
            } else {
                let turns = Arc::new(IdTurns {
                    lock: Arc::default(),
                    signing: AtomicUsize::new(0),
                    id: id.clone(),
                    ids: Arc::clone(ids),
                });
                held.insert(id, Arc::downgrade(&turns));
                turns
            }
        };
        Self {
            _guard: Arc::clone(&turns.lock).lock_owned().await,
            turns,
        }
    }
}

/// Ends a request's sign-in, however the request ends.
struct Unfinished<T>
where
    T: DatabasePool + Clone + fmt::Debug + Sync + Send + 'static,
{
    session: Session<T>,
    signing: Arc<Signing>,
}

impl<T> Drop for Unfinished<T>
where
    T: DatabasePool + Clone + fmt::Debug + Sync + Send + 'static,
{
    fn drop(&mut self) {
        if self.signing.asked() {
            // Renewal moves the data. What is still here was not given a new identifier,
            // as the request was dropped or failed, and must not be left signed in.
            self.session.clear();
            self.signing.turns.signing.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// Marks a response whose request must not write its session, as another is signing in.
#[derive(Clone, Copy)]
struct Displaced;

/// What a request holds until `axum_session` has finished with it. The fields drop in this
/// order, so a sign-in is ended before the identifier is anyone else's turn.
#[derive(Default)]
struct End {
    sign_in: Option<Box<dyn Send>>,
    by_id: Option<IdTurn>,
}

/// The part of [`layer`] that runs `axum_session`, and decides how long what it holds in
/// memory lasts.
///
/// `axum_session` counts the requests using each session, and deletes one only when the
/// count is zero. A request dropped part way is never taken off the count. So with a
/// database, requests share a store only while they run, and only with those that sent
/// the same cookie, and the count goes with it. They take turns at reading it and writing it.
pub struct SessionScope<T>
where
    T: DatabasePool + Clone + fmt::Debug + Sync + Send + 'static,
{
    store: SessionStore<T>,
    cookie_name: String,
    live: Live<T>,
}

impl<T> Clone for SessionScope<T>
where
    T: DatabasePool + Clone + fmt::Debug + Sync + Send + 'static,
{
    fn clone(&self) -> Self {
        Self {
            store: self.store.clone(),
            cookie_name: self.cookie_name.clone(),
            live: Arc::clone(&self.live),
        }
    }
}

impl<T> fmt::Debug for SessionScope<T>
where
    T: DatabasePool + Clone + fmt::Debug + Sync + Send + 'static,
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never the live stores, which hold sessions by their cookies.
        f.debug_struct("SessionScope").finish_non_exhaustive()
    }
}

/// A running request's hold on its store. The last to go takes the store with it.
struct Hold<T>
where
    T: DatabasePool + Clone + fmt::Debug + Sync + Send + 'static,
{
    shared: Arc<Shared<T>>,
    listed: Option<(String, Live<T>)>,
}

impl<T> Drop for Hold<T>
where
    T: DatabasePool + Clone + fmt::Debug + Sync + Send + 'static,
{
    fn drop(&mut self) {
        if let Some((cookie, live)) = &self.listed {
            let mut live = live.lock().unwrap_or_else(PoisonError::into_inner);
            // A store is only ever taken up under this lock, so one hold is this one.
            if Arc::strong_count(&self.shared) == 1 {
                live.remove(cookie);
            }
        }
    }
}

impl<T> SessionScope<T>
where
    T: DatabasePool + Clone + fmt::Debug + Sync + Send + 'static,
{
    /// The store for a request that sent `cookie`, shared with those now running that
    /// sent the same, or one of its own if it sent none.
    async fn hold(&self, cookie: Option<String>) -> Result<Hold<T>, SessionError> {
        if !self.store.is_persistent() {
            return Ok(Hold {
                shared: Arc::new(Shared {
                    store: self.store.clone(),
                    turns: Arc::default(),
                    read: AtomicBool::new(false),
                }),
                listed: None,
            });
        }
        let config = self
            .store
            .config
            .clone()
            .with_database_initiation(false)
            .with_memory_lifetime(time::Duration::ZERO)
            // A session just read has no expiry of its own yet, so this check would empty
            // it, for every request using it, when another request joins them. The database
            // answers no expired row, and this store does not outlive its requests.
            .with_clear_check_on_load(false);
        let own = Arc::new(Shared {
            store: SessionStore::new(self.store.client.clone(), config).await?,
            turns: Arc::default(),
            read: AtomicBool::new(false),
        });
        let Some(cookie) = cookie else {
            return Ok(Hold {
                shared: own,
                listed: None,
            });
        };
        let mut live = self.live.lock().unwrap_or_else(PoisonError::into_inner);
        let shared = if let Some(held) = live.get(&cookie).and_then(Weak::upgrade) {
            held
        } else {
            live.insert(cookie.clone(), Arc::downgrade(&own));
            own
        };
        drop(live);
        Ok(Hold {
            shared,
            listed: Some((cookie, Arc::clone(&self.live))),
        })
    }
}

impl<S, T> Layer<S> for SessionScope<T>
where
    T: DatabasePool + Clone + fmt::Debug + Sync + Send + 'static,
{
    type Service = SessionScopeService<S, T>;

    fn layer(&self, inner: S) -> Self::Service {
        // Making a service starts `axum_session`'s sweep of expired sessions, once in a
        // process, and it must be over the store that lasts.
        drop(SessionLayer::new(self.store.clone()).layer(()));
        SessionScopeService {
            inner,
            scope: self.clone(),
        }
    }
}

/// The service [`SessionScope`] makes.
pub struct SessionScopeService<S, T>
where
    T: DatabasePool + Clone + fmt::Debug + Sync + Send + 'static,
{
    inner: S,
    scope: SessionScope<T>,
}

impl<S: Clone, T> Clone for SessionScopeService<S, T>
where
    T: DatabasePool + Clone + fmt::Debug + Sync + Send + 'static,
{
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            scope: self.scope.clone(),
        }
    }
}

impl<S, T> fmt::Debug for SessionScopeService<S, T>
where
    T: DatabasePool + Clone + fmt::Debug + Sync + Send + 'static,
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionScopeService")
            .finish_non_exhaustive()
    }
}

/// Why a request was stopped before `axum_session` could write its session.
enum Stopped<B, A> {
    /// Its session is not as its row is: the row is there and was not read, or is gone and
    /// the session was in memory. Run it again.
    Again(http::Request<B>),
    /// The handler ran but another request retired its session. Return the handler's
    /// response before the session layer can add cookies for the old identifier.
    Replaced(A),
    /// The database failed.
    Unavailable,
}

/// How [`SignInDeadlineService`], inside `axum_session`, stops a request that
/// `axum_session` would otherwise finish by writing or deleting the session. It fills the
/// slot and waits, and [`SessionScopeService`] drops the request.
struct Stop<B, A> {
    /// Whether the request may still be run again.
    may_repeat: bool,
    /// Whether the session may have been in memory already, for a request still running.
    joined: bool,
    // Before `turn`, so that it is dropped while the turn is still held.
    end: Arc<Mutex<End>>,
    turn: Turn,
    slot: Arc<Mutex<Option<Stopped<B, A>>>>,
}

impl<B, A> Clone for Stop<B, A> {
    fn clone(&self) -> Self {
        Self {
            may_repeat: self.may_repeat,
            joined: self.joined,
            end: Arc::clone(&self.end),
            turn: self.turn.clone(),
            slot: Arc::clone(&self.slot),
        }
    }
}

impl<B, A> Stop<B, A> {
    /// Keep `by_id` until the request is over, or give up the one kept.
    fn keep(&self, by_id: Option<IdTurn>) {
        let given_up = {
            let mut end = self.end.lock().unwrap_or_else(PoisonError::into_inner);
            std::mem::replace(&mut end.by_id, by_id)
        };
        drop(given_up);
    }

    fn keep_sign_in(&self, sign_in: Box<dyn Send>) {
        self.end
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .sign_in = Some(sign_in);
    }

    async fn stop<R>(&self, why: Stopped<B, A>) -> R {
        *self.slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(why);
        std::future::pending().await
    }

    async fn unavailable<R>(&self, error: &DatabaseError) -> R {
        tracing::error!(%error, "session_store_unavailable");
        self.stop(Stopped::Unavailable).await
    }

    fn stopped(&self) -> Option<Stopped<B, A>> {
        self.slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

fn unavailable<R: Default>() -> http::Response<R> {
    let mut response = http::Response::new(R::default());
    *response.status_mut() = http::StatusCode::SERVICE_UNAVAILABLE;
    response.headers_mut().insert(
        http::header::RETRY_AFTER,
        http::HeaderValue::from_static("1"),
    );
    response
}

/// Number of cookies returned by the handler before the session layer
/// appended its own. An old identifier can arrive after a different request
/// has replaced it, so deleting its cookies could clear the replacement.
#[derive(Clone, Copy)]
struct OldCookie(usize);

fn keep_replacement<R>(response: &mut http::Response<R>) {
    use http::header::SET_COOKIE;

    let Some(OldCookie(count)) = response.extensions_mut().remove::<OldCookie>() else {
        return;
    };
    let headers = response.headers_mut();
    let cookies = headers.get_all(SET_COOKIE);
    // Keep explicit persistence (including sign-in) and every handler cookie.
    let retained: Vec<_> = cookies
        .iter()
        .enumerate()
        .filter_map(|(index, value)| {
            let deletion = index >= count
                && value
                    .to_str()
                    .is_ok_and(|cookie| cookie.split(';').any(|part| part.trim() == "Max-Age=0"));
            (!deletion).then(|| value.clone())
        })
        .collect();
    headers.remove(SET_COOKIE);
    for cookie in retained {
        headers.append(SET_COOKIE, cookie);
    }
}

impl<S, T, B, R> Service<http::Request<B>> for SessionScopeService<S, T>
where
    S: Clone + Send + Sync + 'static,
    T: DatabasePool + Clone + fmt::Debug + Sync + Send + 'static,
    SessionLayer<T>: Layer<S>,
    <SessionLayer<T> as Layer<S>>::Service:
        Service<http::Request<B>, Response = http::Response<R>, Error = Infallible> + Send,
    <<SessionLayer<T> as Layer<S>>::Service as Service<http::Request<B>>>::Future: Send,
    B: Send + 'static,
    R: Default + Send + 'static,
{
    type Response = http::Response<R>;
    type Error = Infallible;
    type Future = BoxFuture<Result<Self::Response, Self::Error>>;

    /// Always ready: the service inside is waited for in [`Service::call`].
    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, mut request: http::Request<B>) -> Self::Future {
        let inner = self.inner.clone();
        let scope = self.scope.clone();
        Box::pin(async move {
            for may_repeat in [true, false] {
                // The second time it runs alone, as those it ran with may hold the
                // session as it was not read.
                let cookie = may_repeat
                    .then(|| named_cookies(request.headers(), &scope.cookie_name))
                    .flatten();
                let hold = match scope.hold(cookie).await {
                    Ok(hold) => hold,
                    Err(error) => {
                        tracing::error!(%error, "session_store_unavailable");
                        return Ok(unavailable());
                    }
                };
                // Taken for the reading. [`SignInDeadlineService`] gives it up while the handler
                // runs, and takes another for the writing.
                let turn = Turn::new(&hold.shared.turns);
                turn.take().await;
                let stop = Stop::<B, Self::Response> {
                    may_repeat,
                    joined: hold.shared.read.swap(true, Ordering::SeqCst),
                    end: Arc::default(),
                    turn,
                    slot: Arc::default(),
                };
                request.extensions_mut().insert(stop.clone());
                let mut service = SessionLayer::new(hold.shared.store.clone()).layer(inner.clone());
                poll_fn(|cx| service.poll_ready(cx)).await?;
                let mut answer = pin!(service.call(request));
                let ended = poll_fn(|cx| {
                    if let Poll::Ready(response) = answer.as_mut().poll(cx) {
                        return Poll::Ready(Ok(response));
                    }
                    // Filled only while the line above ran, so nothing needs waking.
                    stop.stopped()
                        .map_or(Poll::Pending, |why| Poll::Ready(Err(why)))
                })
                .await;
                match ended {
                    Ok(response) => {
                        let mut response = response?;
                        keep_replacement(&mut response);
                        return Ok(response);
                    }
                    Err(Stopped::Again(same)) => request = same,
                    Err(Stopped::Replaced(response)) => return Ok(response),
                    Err(Stopped::Unavailable) => return Ok(unavailable()),
                }
            }
            Ok(unavailable())
        })
    }
}

/// The part of [`layer`] that ends a session at its time after sign-in. It runs
/// inside the session layer, before the handler.
pub struct SignInDeadline<T> {
    lifetime_ms: u64,
    store_every_visitor: bool,
    signed_cookies: bool,
    cookie_name: String,
    table_name: String,
    fresh_ids: Arc<Mutex<FreshIds>>,
    ids: Ids,
    /// The longest a session's row can last after it is written, in seconds.
    row_lifetime_secs: u64,
    pool: PhantomData<fn() -> T>,
}

impl<T> Clone for SignInDeadline<T> {
    fn clone(&self) -> Self {
        Self {
            lifetime_ms: self.lifetime_ms,
            store_every_visitor: self.store_every_visitor,
            signed_cookies: self.signed_cookies,
            cookie_name: self.cookie_name.clone(),
            table_name: self.table_name.clone(),
            fresh_ids: Arc::clone(&self.fresh_ids),
            ids: Arc::clone(&self.ids),
            row_lifetime_secs: self.row_lifetime_secs,
            pool: PhantomData,
        }
    }
}

#[expect(
    clippy::missing_fields_in_debug,
    reason = "SES-13: show the lifetime and nothing else"
)]
impl<T> fmt::Debug for SignInDeadline<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignInDeadline")
            .field("lifetime_ms", &self.lifetime_ms)
            .finish()
    }
}

impl<S, T> Layer<S> for SignInDeadline<T> {
    type Service = SignInDeadlineService<S, T>;

    fn layer(&self, inner: S) -> Self::Service {
        SignInDeadlineService {
            inner,
            deadline: self.clone(),
        }
    }
}

/// The service [`SignInDeadline`] makes.
pub struct SignInDeadlineService<S, T> {
    inner: S,
    deadline: SignInDeadline<T>,
}

impl<S: Clone, T> Clone for SignInDeadlineService<S, T> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            deadline: self.deadline.clone(),
        }
    }
}

impl<S, T> fmt::Debug for SignInDeadlineService<S, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignInDeadlineService")
            .field("deadline", &self.deadline)
            .finish_non_exhaustive()
    }
}

/// Every value sent for the cookie `name`, as sent, or `None` if none was.
fn named_cookies(headers: &http::HeaderMap, name: &str) -> Option<String> {
    let values: Vec<&str> = headers
        .get_all(http::header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|header| header.split(';'))
        .filter_map(|pair| pair.trim_start().split_once('='))
        .filter(|(cookie, _)| cookie.trim_end() == name)
        .map(|(_, value)| value)
        .collect();
    (!values.is_empty()).then(|| values.join(";"))
}

/// Whether `session` holds any of this crate's marks, and so was read from its row, or
/// was made in this process.
fn is_marked<T>(session: &Session<T>) -> bool
where
    T: DatabasePool + Clone + fmt::Debug + Sync + Send + 'static,
{
    [KEPT_KEY, STORED_KEY, SIGNED_OUT_KEY]
        .into_iter()
        .any(|key| session.get::<bool>(key).is_some())
        || session.get::<u64>(SIGNED_IN_KEY).is_some()
        || session.get::<String>(CSRF_KEY).is_some()
}

enum Settlement {
    WriteBack,
    Replaced,
}

/// What a request can change of a session that a database keeps: its data, and whether
/// it is to be kept long, renewed or destroyed. `axum_session` gives no way to ask but
/// its `Debug` text, so this is `None` if that is not as expected, and the session is
/// then taken to have changed.
fn snapshot<T>(session: &Session<T>) -> Option<String>
where
    T: DatabasePool + Clone + fmt::Debug + Sync + Send + 'static,
{
    let text = format!("{session:?}");
    let start = format!(
        "SessionData {{ id: {:?}, data: {{",
        session.get_session_id()
    );
    let (_, rest) = text.split_once(&start)?;
    let (data, rest) = rest.split_at_checked(closing_brace(rest)?)?;
    let (_, rest) = rest.split_once(", destroy: ")?;
    let (flags, _) = rest.split_once(", store: ")?;
    Some(format!("{data}|{flags}"))
}

/// Where the map that `text` is inside of closes, passing over quoted strings.
fn closing_brace(text: &str) -> Option<usize> {
    let mut quoted = false;
    let mut escaped = false;
    for (at, byte) in text.bytes().enumerate() {
        if escaped {
            escaped = false;
        } else if quoted {
            escaped = byte == b'\\';
            quoted = byte != b'"';
        } else if byte == b'"' {
            quoted = true;
        } else if byte == b'}' {
            return Some(at);
        }
    }
    None
}

/// The row that says the session `id` has ended. A request that was writing the session
/// as it ended can put its row back, but not take this one away.
fn ended_id(id: &str) -> String {
    format!("{id}.ended")
}

/// What a request found before its handler ran.
struct Before {
    /// Whether the session was in the database.
    kept: bool,
    /// When it had been signed in, if it had.
    signed_in: Option<u64>,
    /// Its row, and what could be changed of it.
    row: Option<String>,
    snapshot: Option<String>,
    /// Whether it was read for an earlier request, which this one joined.
    joined: bool,
}

impl<T> SignInDeadline<T>
where
    T: DatabasePool + Clone + fmt::Debug + Sync + Send + 'static,
{
    /// Keep an anonymous visitor from storing a session, and end one past its time
    /// after sign-in.
    fn apply(&self, session: &Session<T>, sent_cookie: bool) {
        // Allow small multi-replica clock skew (30s) without invalidating freshly
        // signed-in sessions, while still rejecting timestamps far in the future.
        const CLOCK_SKEW_TOLERANCE_MS: u64 = 30_000;
        if !self.store_every_visitor {
            let was_fresh = self
                .fresh_ids
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take(&session.get_session_id());
            let unsigned_cookie = !self.signed_cookies && sent_cookie;
            if was_fresh
                && !unsigned_cookie
                && session.get::<u64>(SIGNED_IN_KEY).is_none()
                && session.get::<String>(CSRF_KEY).is_none()
                && !session.get::<bool>(STORED_KEY).unwrap_or(false)
            {
                session.set_store(false);
            }
        }
        let Some(at) = session.get::<u64>(SIGNED_IN_KEY) else {
            return;
        };
        let now = now_ms();
        let expired = match now.checked_sub(at) {
            Some(age) => age >= self.lifetime_ms,
            None => at
                .checked_sub(now)
                .is_none_or(|ahead| ahead > CLOCK_SKEW_TOLERANCE_MS),
        };
        if expired {
            // Wipe data and stop persisting the expired session without setting
            // `destroy`, so a `POST /login` handler arriving with an expired cookie
            // can call `sign_in(&session)` and establish a fresh one. Skip
            // `renew()` in opt-in mode so expired requests do not leak unused
            // IDs into `fresh_ids`.
            session.clear();
            session.set_store(false);
            if self.store_every_visitor {
                session.renew();
            }
        }
    }

    /// Ready `session` for its handler: end one marked as ended or past its time, and
    /// note how it is, for [`Self::settle`].
    async fn ready(
        &self,
        client: Option<&T>,
        session: &Session<T>,
        sent_cookie: bool,
        joined: bool,
    ) -> Result<Before, DatabaseError> {
        if let Some(client) = client
            && is_marked(session)
        {
            let id = session.get_session_id();
            // Ended, and its row put back by a request that was writing it.
            if client.exists(&ended_id(&id), &self.table_name).await? {
                client.delete_one_by_id(&id, &self.table_name).await?;
                self.forget(session);
            }
        }
        self.apply(session, sent_cookie);
        let mut before = Before {
            kept: is_marked(session),
            signed_in: session.get::<u64>(SIGNED_IN_KEY),
            row: None,
            snapshot: None,
            joined,
        };
        if let Some(client) = client
            && before.kept
        {
            before.snapshot = snapshot(session);
            // One that joins an earlier request is answered from what that one read, so
            // the row now says nothing about what it holds.
            if !joined {
                let id = session.get_session_id();
                before.row = client.load(&id, &self.table_name).await?;
            }
        }
        Ok(before)
    }

    /// Run the handler, and ask for the new identifier if it signed in. The response is
    /// marked [`Displaced`] if another request's sign-in keeps this one from writing.
    async fn handle<S, B, R>(
        &self,
        mut inner: S,
        request: http::Request<B>,
        session: &Session<T>,
        turns: Arc<IdTurns>,
        stop: &Stop<B, S::Response>,
    ) -> Result<S::Response, S::Error>
    where
        S: Service<http::Request<B>, Response = http::Response<R>>,
        S::Future: Send,
    {
        let together = session.get::<u64>(SIGNED_IN_KEY).is_some();
        let signing = Arc::new(Signing {
            id: session.get_session_id(),
            turns: Arc::clone(&turns),
            asked: AtomicBool::new(false),
        });
        stop.keep_sign_in(Box::new(Unfinished {
            session: session.clone(),
            signing: Arc::clone(&signing),
        }));
        let handler = SIGNING.scope(
            Arc::clone(&signing),
            async move { inner.call(request).await },
        );
        let mut response = if together {
            stop.keep(None);
            let response = stop.turn.pause(handler).await?;
            stop.keep(Some(IdTurn::take(&self.ids, signing.id.clone()).await));
            response
        } else {
            // A visitor's session may have been planted by someone who holds its cookie
            // too. Nothing else sees it until this request has ended, so a sign-in made
            // now is seen by this request alone.
            handler.await?
        };
        if signing.asked() {
            session.renew();
        } else if turns.signing.load(Ordering::SeqCst) > 0
            && session.get::<bool>(SIGNED_OUT_KEY).is_none()
        {
            response.extensions_mut().insert(Displaced);
        }
        Ok(response)
    }

    /// Say in the database that the session `id` has ended.
    async fn mark_ended(&self, client: &T, id: &str) -> Result<(), DatabaseError> {
        // No row of the session can outlast this: none is written once it is marked,
        // bar by a request already writing it.
        let expires = now_ms()
            .checked_div(1000)
            .and_then(|now| now.checked_add(self.row_lifetime_secs))
            .and_then(|expires| i64::try_from(expires).ok())
            .unwrap_or(i64::MAX);
        client
            .store(&ended_id(id), "{}", expires, &self.table_name)
            .await
    }

    /// End a session found to have ended already, as an expired one is ended.
    fn forget(&self, session: &Session<T>) {
        session.clear();
        session.set_store(false);
        if self.store_every_visitor {
            session.renew();
        }
    }

    /// Settle `session` with the database once the handler has run, before
    /// `axum_session` writes it.
    async fn settle(
        &self,
        client: &T,
        session: &Session<T>,
        before: &Before,
    ) -> Result<Settlement, DatabaseError> {
        let id = session.get_session_id();
        if session.get::<bool>(SIGNED_OUT_KEY).is_some() {
            // The row first: should that fail, the session has not ended.
            client.delete_one_by_id(&id, &self.table_name).await?;
            self.mark_ended(client, &id).await?;
            return Ok(Settlement::WriteBack);
        }
        let signed_in = session.get::<u64>(SIGNED_IN_KEY);
        if before.kept && before.signed_in == signed_in {
            if !client.exists(&id, &self.table_name).await? {
                // It ended elsewhere while the handler ran. Writing it would bring it
                // back.
                session.clear();
                session.destroy();
                return Ok(Settlement::Replaced);
            }
            // A request that changed nothing has nothing to write, and what it holds is
            // out of date if the row has been written since it was read.
            if before.snapshot.is_some()
                && before.snapshot == snapshot(session)
                && (before.joined || client.load(&id, &self.table_name).await? != before.row)
            {
                return Ok(Settlement::Replaced);
            }
        } else if before.signed_in.is_some() && signed_in.is_some() {
            // Signed in again: the identifier it is leaving is over.
            self.mark_ended(client, &id).await?;
        }
        if session.get::<bool>(KEPT_KEY).is_none() {
            session.set(KEPT_KEY, true);
        }
        Ok(Settlement::WriteBack)
    }
}

impl<S, T, B, R> Service<http::Request<B>> for SignInDeadlineService<S, T>
where
    S: Service<http::Request<B>, Response = http::Response<R>> + Clone + Send + 'static,
    R: Send + 'static,
    S::Error: Send,
    S::Future: Send,
    T: DatabasePool + Clone + fmt::Debug + Sync + Send + 'static,
    B: Send + 'static,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = BoxFuture<Result<S::Response, S::Error>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, mut request: http::Request<B>) -> Self::Future {
        // Taken out, so that a request handed back does not hold itself.
        let stop = request.extensions_mut().remove::<Stop<B, S::Response>>();
        let session = request.extensions().get::<Session<T>>().cloned();
        let sent_cookie = named_cookies(request.headers(), &self.deadline.cookie_name).is_some();
        let deadline = self.deadline.clone();
        // The clone may not be ready, and the one polled is.
        let clone = self.inner.clone();
        let mut inner = std::mem::replace(&mut self.inner, clone);
        Box::pin(async move {
            let (session, stop) = match (session, stop) {
                (Some(session), Some(stop)) => (session, stop),
                (_, Some(stop)) => return stop.turn.pause(inner.call(request)).await,
                (_, None) => return inner.call(request).await,
            };
            let client = session.get_store().client.clone();
            let by_id = IdTurn::take(&deadline.ids, session.get_session_id()).await;
            let turns = Arc::clone(&by_id.turns);
            stop.keep(Some(by_id));
            // Another request renewed the session while this one waited for it.
            if !session.data_exists() && stop.may_repeat {
                return stop.stop(Stopped::Again(request)).await;
            }
            let mut old_cookie = sent_cookie && !is_marked(&session);
            if let Some(client) = &client
                && old_cookie
            {
                // `axum_session` makes an empty session when a row is not there and when
                // it cannot be read, and only the first may be written.
                let id = session.get_session_id();
                match client.load(&id, &deadline.table_name).await {
                    Ok(Some(_)) if stop.may_repeat => {
                        return stop.stop(Stopped::Again(request)).await;
                    }
                    // Signed out, or expired: an anonymous visitor with an old cookie.
                    Ok(None) => {}
                    // Read twice now: a row with no mark, from an earlier version, or one
                    // the database key does not open.
                    Ok(Some(_)) => old_cookie = false,
                    Err(error) => return stop.unavailable(&error).await,
                }
            }
            if old_cookie && !deadline.store_every_visitor {
                session.set_store(false);
            }
            if let Some(client) = &client
                && stop.joined
                && stop.may_repeat
                && is_marked(&session)
            {
                // Not read for this request, so it may have ended on another replica since.
                let id = session.get_session_id();
                match client.exists(&id, &deadline.table_name).await {
                    Ok(true) => {}
                    Ok(false) => return stop.stop(Stopped::Again(request)).await,
                    Err(error) => return stop.unavailable(&error).await,
                }
            }
            let readied = deadline.ready(client.as_ref(), &session, sent_cookie, stop.joined);
            let before = match readied.await {
                Ok(before) => before,
                Err(error) => return stop.unavailable(&error).await,
            };
            let handled = deadline.handle(inner, request, &session, turns, &stop);
            let mut response = handled.await?;
            // Writing now would keep what another request's sign-in stored under the
            // identifier it is leaving. Signing out still ends the session.
            if response.extensions_mut().remove::<Displaced>().is_some() {
                return stop.stop(Stopped::Replaced(response)).await;
            }
            // Renewal moves the data to a new id in this store. On another
            // replica only the missing database row tells us the old id is gone.
            if !session.data_exists() {
                return stop.stop(Stopped::Replaced(response)).await;
            }
            if let Some(client) = &client {
                match deadline.settle(client, &session, &before).await {
                    Ok(Settlement::WriteBack) => {}
                    Ok(Settlement::Replaced) => {
                        return stop.stop(Stopped::Replaced(response)).await;
                    }
                    Err(error) => return stop.unavailable(&error).await,
                }
            } else if !is_marked(&session) {
                // Recognise sessions persisted directly with set_store(true).
                session.set(KEPT_KEY, true);
            }
            if old_cookie {
                let count = response
                    .headers()
                    .get_all(http::header::SET_COOKIE)
                    .iter()
                    .count();
                response.extensions_mut().insert(OldCookie(count));
            }
            Ok(response)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_snapshot_tells_whether_a_session_was_changed() {
        use tower::{Layer as _, ServiceExt as _};

        let store = memory_store(&SessionOptions::development()).await.unwrap();
        let service = SessionLayer::new(store).layer(tower::service_fn(
            |request: http::Request<()>| async move {
                let session = request
                    .extensions()
                    .get::<Session<SessionNullPool>>()
                    .unwrap();
                session.set("a", "one } , destroy: \" two");
                let first = snapshot(session).expect("the Debug text of a session has changed");
                let _ = session.get::<String>("a");
                session.set("a", "one } , destroy: \" two");
                assert_eq!(snapshot(session).unwrap(), first);
                session.set("a", "three");
                assert_ne!(snapshot(session).unwrap(), first);
                session.set("a", "one } , destroy: \" two");
                assert_eq!(snapshot(session).unwrap(), first);
                session.set_longterm(true);
                assert_ne!(snapshot(session).unwrap(), first);
                session.set_longterm(false);
                session.renew();
                assert_ne!(snapshot(session).unwrap(), first);
                Ok::<_, Infallible>(http::Response::new(String::new()))
            },
        ));
        service.oneshot(http::Request::new(())).await.unwrap();
    }

    #[test]
    fn fresh_ids_deduplicates_and_evicts_oldest_at_capacity() {
        let mut fresh = FreshIds::default();
        fresh.insert("dup".to_string());
        fresh.insert("dup".to_string());
        assert_eq!(fresh.order.len(), 1);
        assert!(fresh.take("dup"));
        assert!(!fresh.take("dup"));

        let mut bounded = FreshIds::default();
        for n in 0_usize..=MAX_FRESH_IDS {
            bounded.insert(format!("id-{n}"));
        }
        assert_eq!(bounded.order.len(), MAX_FRESH_IDS);
        assert!(!bounded.take("id-0"));
        assert!(bounded.take(&format!("id-{MAX_FRESH_IDS}")));

        let generator = FreshIdGenerator::default();
        assert_eq!(format!("{generator:?}"), "FreshIdGenerator");
    }

    #[tokio::test]
    async fn scope_service_clone_debug_and_deadline_passthrough_without_session() {
        use tower::{Layer as _, Service as _};

        let options = SessionOptions::development();
        let scope = SessionScope {
            store: store(Some(Nothing), &options).await.expect("a store"),
            cookie_name: options.cookie_name.clone(),
            live: Live::default(),
        };
        let scoped = scope.layer("inner");
        let cloned = scoped.clone();
        assert!(format!("{cloned:?}").contains("SessionScopeService"));

        let deadline = super::SignInDeadline::<super::SessionNullPool> {
            lifetime_ms: 90_000,
            store_every_visitor: false,
            signed_cookies: false,
            cookie_name: "session".to_string(),
            table_name: "sessions".to_string(),
            fresh_ids: std::sync::Arc::default(),
            ids: Arc::default(),
            row_lifetime_secs: 60,
            pool: std::marker::PhantomData,
        };
        let mut service = deadline.layer(tower::service_fn(|_req: http::Request<()>| async {
            Ok::<_, std::convert::Infallible>(http::Response::new(()))
        }));
        let response = service
            .call(http::Request::new(()))
            .await
            .expect("infallible");
        assert_eq!(response.status(), http::StatusCode::OK);

        // Also cover the branch where `Stop` is attached without a `Session<T>` extension.
        let turns = Arc::new(AsyncMutex::new(()));
        let turn = Turn::new(&turns);
        turn.take().await;
        let stop = Stop::<(), http::Response<()>> {
            may_repeat: false,
            joined: false,
            end: Arc::default(),
            turn,
            slot: Arc::default(),
        };
        let mut req_with_stop = http::Request::new(());
        req_with_stop.extensions_mut().insert(stop);
        let response = service.call(req_with_stop).await.expect("infallible");
        assert_eq!(response.status(), http::StatusCode::OK);
    }

    #[test]
    fn only_the_same_text_is_the_same() {
        assert!(same_text("abc", "abc"));
        assert!(!same_text("abc", "abd"));
        assert!(!same_text("abc", "ab"));
        assert!(!same_text("", "a"));
    }

    #[test]
    fn the_deadline_and_its_service_show_the_lifetime_and_nothing_else() {
        use tower::Layer as _;
        let deadline = super::SignInDeadline::<super::SessionNullPool> {
            lifetime_ms: 90_000,
            store_every_visitor: false,
            signed_cookies: false,
            cookie_name: "session".to_string(),
            table_name: "sessions".to_string(),
            fresh_ids: std::sync::Arc::default(),
            ids: Arc::default(),
            row_lifetime_secs: 60,
            pool: std::marker::PhantomData,
        };
        assert_eq!(
            format!("{deadline:?}"),
            "SignInDeadline { lifetime_ms: 90000 }"
        );
        let service = deadline.layer("the inner service");
        assert_eq!(
            format!("{:?}", service.clone()),
            "SignInDeadlineService { deadline: SignInDeadline { lifetime_ms: 90000 }, .. }"
        );
    }

    /// A session database that keeps nothing.
    #[derive(Debug, Clone)]
    struct Nothing;

    #[async_trait::async_trait]
    impl DatabasePool for Nothing {
        async fn initiate(&self, _: &str) -> Result<(), DatabaseError> {
            Ok(())
        }
        async fn count(&self, _: &str) -> Result<i64, DatabaseError> {
            Ok(0)
        }
        async fn store(&self, _: &str, _: &str, _: i64, _: &str) -> Result<(), DatabaseError> {
            Ok(())
        }
        async fn load(&self, _: &str, _: &str) -> Result<Option<String>, DatabaseError> {
            Ok(None)
        }
        async fn delete_one_by_id(&self, _: &str, _: &str) -> Result<(), DatabaseError> {
            Ok(())
        }
        async fn exists(&self, _: &str, _: &str) -> Result<bool, DatabaseError> {
            Ok(false)
        }
        async fn delete_by_expiry(&self, _: &str) -> Result<Vec<String>, DatabaseError> {
            Ok(Vec::new())
        }
        async fn delete_all(&self, _: &str) -> Result<(), DatabaseError> {
            Ok(())
        }
        async fn get_ids(&self, _: &str) -> Result<Vec<String>, DatabaseError> {
            Ok(Vec::new())
        }
        fn auto_handles_expiry(&self) -> bool {
            false
        }
    }

    /// SES-14: anyone may send any cookie, so one kept after its request would let a
    /// stranger fill the memory of the service.
    #[tokio::test]
    async fn a_cookie_is_forgotten_when_the_last_request_that_sent_it_ends() {
        let options = SessionOptions::development();
        let scope = SessionScope {
            store: store(Some(Nothing), &options).await.expect("a store"),
            cookie_name: options.cookie_name.clone(),
            live: Live::default(),
        };
        let kept = || scope.live.lock().expect("no panic").len();
        let hold = async |cookie: Option<String>| scope.hold(cookie).await.expect("a hold");

        let first = hold(Some("one".to_string())).await;
        let second = hold(Some("one".to_string())).await;
        let other = hold(Some("two".to_string())).await;
        let none = hold(None).await;
        assert!(Arc::ptr_eq(&first.shared, &second.shared));
        assert!(!Arc::ptr_eq(&first.shared, &other.shared));
        assert!(!Arc::ptr_eq(&first.shared, &none.shared));
        assert_eq!(kept(), 2);
        drop(first);
        assert_eq!(kept(), 2, "a request that sent it is still running");
        drop((second, other, none));
        assert_eq!(kept(), 0);
        for number in 0..100_u8 {
            drop(hold(Some(number.to_string())).await);
        }
        assert_eq!(kept(), 0);
    }

    #[test]
    fn named_cookies_and_postgres_table_sql_match_exact_names() {
        let mut headers = http::HeaderMap::new();
        assert_eq!(named_cookies(&headers, "sid"), None);

        headers.append(
            http::header::COOKIE,
            http::HeaderValue::from_static("other=1; sid=first"),
        );
        headers.append(
            http::header::COOKIE,
            http::HeaderValue::from_static("sid =second; extra=3"),
        );
        assert_eq!(
            named_cookies(&headers, "sid"),
            Some("first;second".to_string())
        );
        assert_eq!(named_cookies(&headers, "missing"), None);

        #[cfg(feature = "postgres")]
        {
            let ddl = postgres_table_sql("sessions");
            assert!(ddl.contains("CREATE TABLE IF NOT EXISTS sessions"), "{ddl}");
        }
    }

    #[test]
    fn deadline_service_poll_ready_delegates_to_inner_service() {
        use std::task::{Context, Poll, Waker};
        use tower::{Layer as _, Service as _};

        #[derive(Clone)]
        struct PendingService;
        impl Service<http::Request<()>> for PendingService {
            type Response = http::Response<()>;
            type Error = Infallible;
            type Future = std::future::Pending<Result<Self::Response, Self::Error>>;

            fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
                Poll::Pending
            }

            fn call(&mut self, _: http::Request<()>) -> Self::Future {
                std::future::pending()
            }
        }

        let deadline = SignInDeadline::<SessionNullPool> {
            lifetime_ms: 90_000,
            store_every_visitor: false,
            signed_cookies: false,
            cookie_name: "session".to_string(),
            table_name: "sessions".to_string(),
            fresh_ids: Arc::default(),
            ids: Arc::default(),
            row_lifetime_secs: 60,
            pool: PhantomData,
        };
        let mut service = deadline.layer(PendingService);
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        assert!(matches!(service.poll_ready(&mut cx), Poll::Pending));
    }

    #[derive(Debug, Clone)]
    struct CountingPool(Arc<std::sync::atomic::AtomicUsize>);

    #[async_trait::async_trait]
    impl DatabasePool for CountingPool {
        async fn initiate(&self, _: &str) -> Result<(), DatabaseError> {
            Ok(())
        }
        async fn count(&self, _: &str) -> Result<i64, DatabaseError> {
            Ok(0)
        }
        async fn store(&self, _: &str, _: &str, _: i64, _: &str) -> Result<(), DatabaseError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        async fn load(&self, _: &str, _: &str) -> Result<Option<String>, DatabaseError> {
            Ok(None)
        }
        async fn delete_one_by_id(&self, _: &str, _: &str) -> Result<(), DatabaseError> {
            Ok(())
        }
        async fn exists(&self, _: &str, _: &str) -> Result<bool, DatabaseError> {
            Ok(false)
        }
        async fn delete_by_expiry(&self, _: &str) -> Result<Vec<String>, DatabaseError> {
            Ok(Vec::new())
        }
        async fn delete_all(&self, _: &str) -> Result<(), DatabaseError> {
            Ok(())
        }
        async fn get_ids(&self, _: &str) -> Result<Vec<String>, DatabaseError> {
            Ok(Vec::new())
        }
        fn auto_handles_expiry(&self) -> bool {
            false
        }
    }

    #[tokio::test]
    async fn is_marked_and_clock_skew_boundary_enforce_exact_predicates() {
        use tower::{Layer as _, ServiceExt as _};

        let mem_store = store::<SessionNullPool>(None, &SessionOptions::development())
            .await
            .expect("memory store");
        let boundary_deadline = SignInDeadline::<SessionNullPool> {
            lifetime_ms: 90_000,
            store_every_visitor: false,
            signed_cookies: false,
            cookie_name: "session".to_string(),
            table_name: "sessions".to_string(),
            fresh_ids: Arc::default(),
            ids: Arc::default(),
            row_lifetime_secs: 60,
            pool: PhantomData,
        };
        let check_service = SessionLayer::new(mem_store).layer(tower::service_fn(
            move |req: http::Request<axum::body::Body>| {
                let deadline = boundary_deadline.clone();
                async move {
                    let session = req
                        .extensions()
                        .get::<Session<SessionNullPool>>()
                        .cloned()
                        .expect("session");
                    assert!(!is_marked(&session));
                    session.set(KEPT_KEY, true);
                    assert!(is_marked(&session));
                    session.remove(KEPT_KEY);
                    session.set(SIGNED_IN_KEY, 1_u64);
                    assert!(is_marked(&session));
                    session.remove(SIGNED_IN_KEY);
                    session.set(CSRF_KEY, "tok");
                    assert!(is_marked(&session));
                    session.remove(CSRF_KEY);
                    assert!(!is_marked(&session));

                    // Exact 30_000 ms future clock-skew boundary must NOT expire.
                    let mut verified_boundary = false;
                    for _ in 0_i32..10_i32 {
                        let start = now_ms();
                        let mut tick = start;
                        while tick == start {
                            tick = now_ms();
                        }
                        let Some(future_ts) = tick.checked_add(30_000) else {
                            panic!("timestamp overflow");
                        };
                        session.set(SIGNED_IN_KEY, future_ts);
                        session.set("keep", "yes");
                        deadline.apply(&session, true);
                        if now_ms() == tick {
                            assert_eq!(
                                session.get::<String>("keep").as_deref(),
                                Some("yes"),
                                "exact 30_000 ms skew boundary must stay valid"
                            );
                            verified_boundary = true;
                            break;
                        }
                    }
                    assert!(verified_boundary, "did not observe same-ms boundary");
                    Ok::<_, Infallible>(http::Response::new(axum::body::Body::empty()))
                }
            },
        ));
        check_service
            .oneshot(http::Request::new(axum::body::Body::empty()))
            .await
            .expect("infallible");
    }

    #[tokio::test]
    async fn apply_unsigned_cookie_and_memory_kept_mark_enforce_storage() {
        use std::sync::atomic::AtomicUsize;
        use tower::{Layer as _, ServiceExt as _};

        let run_apply = |signed_cookies: bool| async move {
            let writes = Arc::new(AtomicUsize::new(0));
            let db_store = store(
                Some(CountingPool(Arc::clone(&writes))),
                &SessionOptions::development(),
            )
            .await
            .expect("counting store");
            let fresh_ids: Arc<Mutex<FreshIds>> = Arc::default();
            let deadline = SignInDeadline::<CountingPool> {
                lifetime_ms: 90_000,
                store_every_visitor: false,
                signed_cookies,
                cookie_name: "session".to_string(),
                table_name: "sessions".to_string(),
                fresh_ids: Arc::clone(&fresh_ids),
                ids: Arc::default(),
                row_lifetime_secs: 60,
                pool: PhantomData,
            };
            let service = SessionLayer::new(db_store).layer(tower::service_fn(
                move |req: http::Request<axum::body::Body>| {
                    let deadline = deadline.clone();
                    let fresh_ids = Arc::clone(&fresh_ids);
                    async move {
                        let session = req
                            .extensions()
                            .get::<Session<CountingPool>>()
                            .cloned()
                            .expect("session");
                        fresh_ids
                            .lock()
                            .expect("lock")
                            .insert(session.get_session_id());
                        session.set_store(true);
                        deadline.apply(&session, true);
                        Ok::<_, Infallible>(http::Response::new(axum::body::Body::empty()))
                    }
                },
            ));
            let _ = service
                .oneshot(http::Request::new(axum::body::Body::empty()))
                .await
                .expect("infallible");
            writes.load(Ordering::SeqCst)
        };
        assert_eq!(
            run_apply(true).await,
            0,
            "signed fresh session with sent cookie must not write to store"
        );
        assert_eq!(
            run_apply(false).await,
            1,
            "unsigned fresh session with sent cookie keeps storage enabled"
        );
    }

    #[tokio::test]
    async fn memory_direct_set_store_marks_session_as_kept() {
        use tower::{Layer as _, ServiceExt as _};

        let options = SessionOptions::development();
        let mem_store = store::<SessionNullPool>(None, &options)
            .await
            .expect("memory store");
        let app = layer(mem_store, &options).layer(tower::service_fn(
            |req: http::Request<axum::body::Body>| async move {
                let session = req
                    .extensions()
                    .get::<Session<SessionNullPool>>()
                    .cloned()
                    .expect("session");
                let already_kept = session.get::<bool>(KEPT_KEY).unwrap_or(false);
                if !already_kept {
                    session.set_store(true);
                    session.set("direct", 1_i32);
                }
                let mut res = http::Response::new(axum::body::Body::empty());
                res.headers_mut().insert(
                    http::header::HeaderName::from_static("x-kept"),
                    http::HeaderValue::from_static(if already_kept { "yes" } else { "no" }),
                );
                Ok::<_, Infallible>(res)
            },
        ));
        let first = app
            .clone()
            .oneshot(http::Request::new(axum::body::Body::empty()))
            .await
            .expect("first");
        assert_eq!(first.headers().get("x-kept").expect("x-kept"), "no");
        let cookie = first
            .headers()
            .get_all(http::header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok()?.split(';').next())
            .collect::<Vec<_>>()
            .join("; ");
        assert!(!cookie.is_empty(), "expected set-cookie headers");
        let mut second_req = http::Request::new(axum::body::Body::empty());
        second_req.headers_mut().insert(
            http::header::COOKIE,
            http::HeaderValue::from_str(&cookie).expect("header"),
        );
        let second = app.oneshot(second_req).await.expect("second");
        assert_eq!(second.headers().get("x-kept").expect("x-kept"), "yes");
    }
}
