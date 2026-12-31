//! Serving a router until the process is asked to stop.

#[cfg(feature = "queue")]
use std::sync::OnceLock;
use std::{
    convert::Infallible,
    future::Future,
    io,
    net::SocketAddr,
    pin::{Pin, pin},
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};

use axum::{
    Router,
    body::Body,
    extract::{ConnectInfo, FromRequestParts},
    http::{Request, request::Parts},
    middleware::{self, Next},
};
use hyper::{
    body::{Body as HttpBody, Bytes, Frame, Incoming, SizeHint},
    server::conn::http1,
    service::{Service, service_fn},
};
use hyper_util::{rt::TokioIo, service::TowerToHyperService};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpListener, TcpStream},
    sync::{Notify, OwnedSemaphorePermit, Semaphore, watch},
    time::Instant,
};

#[cfg(feature = "queue")]
use crate::{Error, queue::Queue};
use crate::{
    Result,
    client::ProxyNet,
    config::{
        DEFAULT_HEADER_READ_TIMEOUT_SECONDS, DEFAULT_KEEP_ALIVE_TIMEOUT_SECONDS,
        DEFAULT_SEND_STALL_TIMEOUT_SECONDS, Server,
    },
};

/// The most connections a server holds open at once unless `MAX_CONNECTIONS` says
/// otherwise. More wait to be accepted.
pub const MAX_CONNECTIONS: usize = 10_000;

/// Process-wide HTTP connection gauges for saturation observability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectionStats {
    /// Connections currently open on this process's [`serve`] / [`serve_until`] loops,
    /// upgraded ones, such as `WebSockets`, included.
    pub open: usize,
    /// Cumulative number of times the accept loop hit its `max_connections` limit and
    /// had to wait for an existing connection to close before accepting the next one.
    pub limit_waits: u64,
}

static OPEN_CONNECTIONS: AtomicUsize = AtomicUsize::new(0);
static CONNECTION_LIMIT_WAITS: AtomicU64 = AtomicU64::new(0);

/// Snapshot of live HTTP connections and connection-limit saturation waits in this
/// process, suitable for exporting to Prometheus, OpenTelemetry, or diagnostics.
#[must_use]
pub fn connection_stats() -> ConnectionStats {
    ConnectionStats {
        open: OPEN_CONNECTIONS.load(Ordering::Relaxed),
        limit_waits: CONNECTION_LIMIT_WAITS.load(Ordering::Relaxed),
    }
}

/// Register [`connection_stats`] on a Prometheus [`axa_prometheus_metrics::Registry`] as
/// `axa_http_connections_open` and `axa_http_connection_limit_waits_total`, sampled live
/// on every scrape without background polling.
///
/// # Errors
///
/// Fails when `registry` already holds a metric of one of those names.
#[cfg(feature = "prometheus")]
pub fn register_prometheus_metrics(
    registry: &axa_prometheus_metrics::Registry,
) -> Result<axa_prometheus_metrics::ConnectionMetrics> {
    axa_prometheus_metrics::ConnectionMetrics::register(registry, || {
        let stats = connection_stats();
        axa_prometheus_metrics::ConnectionSnapshot {
            open: stats.open,
            limit_waits: stats.limit_waits,
        }
    })
    .map_err(crate::Error::wrap)
}

/// RAII counter for one open connection.
struct ConnectionGuard;

impl ConnectionGuard {
    fn enter() -> Self {
        OPEN_CONNECTIONS.fetch_add(1, Ordering::Relaxed);
        Self
    }
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        OPEN_CONNECTIONS.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Whether the server serving this request has begun to shut down, for a handler to
/// take as an extractor. A long-lived response, such as a WebSocket or a stream of
/// server-sent events, waits on [`Shutdown::begun`] and ends itself, rather than being
/// cut off at the shutdown time limit. The server waits for an upgraded socket to be
/// dropped as it waits for a request, up to the same limit, so one that never ends
/// itself and whose client stays holds the shutdown for all of it, and under
/// [`serve_until`], which has no limit, for as long as it is open. A request served
/// other than by this module's server, as in a test, gets one that never begins.
///
/// ```
/// use axa::server::Shutdown;
///
/// async fn events(shutdown: Shutdown) -> &'static str {
///     tokio::select! {
///         () = shutdown.begun() => "shutting down",
///         () = std::future::pending::<()>() => unreachable!(),
///     }
/// }
/// # let _ = events;
/// ```
#[derive(Clone, Debug)]
pub struct Shutdown(watch::Receiver<bool>);

impl Shutdown {
    /// One that never begins. Every one shares a single sender that lives as long
    /// as the process, so calling this for each request costs no memory that stays.
    #[must_use]
    pub fn never() -> Self {
        static NEVER: std::sync::OnceLock<watch::Sender<bool>> = std::sync::OnceLock::new();
        Self(NEVER.get_or_init(|| watch::channel(false).0).subscribe())
    }

    /// One that begins when `begun` turns `true`, for a test.
    #[cfg(all(test, axa_db = "none"))]
    pub(crate) const fn from_receiver(begun: watch::Receiver<bool>) -> Self {
        Self(begun)
    }

    /// Whether shutdown has begun.
    #[must_use]
    pub fn has_begun(&self) -> bool {
        *self.0.borrow()
    }

    /// Wait until shutdown begins.
    pub async fn begun(&self) {
        let mut begun = self.0.clone();
        // A sender dropped is a server gone, which is a shutdown too.
        let _ = begun.wait_for(|begun| *begun).await;
    }
}

impl<S: Send + Sync> FromRequestParts<S> for Shutdown {
    type Rejection = Infallible;

    fn from_request_parts(
        parts: &mut Parts,
        _state: &S,
    ) -> impl Future<Output = Result<Self, Self::Rejection>> + Send {
        let shutdown = parts
            .extensions
            .get::<Self>()
            .cloned()
            .unwrap_or_else(Self::never);
        std::future::ready(Ok(shutdown))
    }
}

/// Resolve when the process receives `SIGTERM` or Ctrl-C.
///
/// A handler that cannot be installed is logged and then never fires, so the signal
/// keeps its default action, which ends the process at once.
pub async fn shutdown_signal() {
    let ctrl_c = async {
        survive("Ctrl-C", tokio::signal::ctrl_c().await).await;
    };
    #[cfg(unix)]
    let terminate = async {
        let installed = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate());
        match installed {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(error) => survive("SIGTERM", Err(error)).await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
}

/// Return when `outcome` is `Ok`. On an error, log it and wait forever, so one signal
/// that cannot be handled does not end the wait for the other.
async fn survive(signal: &str, outcome: std::io::Result<()>) {
    if let Err(error) = outcome {
        tracing::error!(%error, "could not install the {signal} handler, so it will not stop the service gracefully");
        std::future::pending::<()>().await;
    }
}

/// Serve `router` until [`shutdown_signal`], letting in-flight requests
/// finish.
///
/// # Errors
///
/// Fails when the address cannot be bound.
pub async fn serve(router: Router, config: &Server) -> Result<()> {
    bind_and_serve(router, config, shutdown_signal()).await
}

/// Serve `router` on `listener` until `shutdown` resolves, letting in-flight
/// requests finish and upgraded sockets close. The limits on connections are the defaults: see [`Server`].
///
/// # Errors
///
/// Fails when the server fails.
pub async fn serve_until(
    router: Router,
    listener: TcpListener,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<()> {
    let limits = Limits::new(
        DEFAULT_HEADER_READ_TIMEOUT_SECONDS,
        DEFAULT_KEEP_ALIVE_TIMEOUT_SECONDS,
        DEFAULT_SEND_STALL_TIMEOUT_SECONDS,
        MAX_CONNECTIONS,
    );
    accept_until(router, listener, limits, shutdown).await
}

/// What one connection is allowed.
#[derive(Clone, Copy)]
struct Limits {
    /// From the start of a connection or a request, to the end of its headers.
    header_read: Option<Duration>,
    /// From the end of a response, to the start of the next request.
    keep_alive: Option<Duration>,
    /// From a write the client's socket cannot take, to the next that it can.
    send_stall: Option<Duration>,
    /// Connections open at once.
    max_connections: usize,
    /// How long to keep accepting once told to stop.
    drain: Duration,
}

impl Limits {
    /// Limits from settings, where a time of `0` means no limit. There is always a
    /// connection limit, as `Semaphore` with no places would never accept one.
    fn new(
        header_read_seconds: u64,
        keep_alive_seconds: u64,
        send_stall_seconds: u64,
        max_connections: usize,
    ) -> Self {
        let seconds = |seconds| (seconds > 0).then(|| Duration::from_secs(seconds));
        Self {
            header_read: seconds(header_read_seconds),
            keep_alive: seconds(keep_alive_seconds),
            send_stall: seconds(send_stall_seconds),
            max_connections: match max_connections {
                0 => 1, // SRV-10: zero is not a limit
                over if over > Semaphore::MAX_PERMITS => Semaphore::MAX_PERMITS,
                held => held,
            },
            drain: Duration::ZERO,
        }
    }
}

impl From<&Server> for Limits {
    fn from(config: &Server) -> Self {
        Self {
            drain: Duration::from_secs(config.shutdown_drain_seconds),
            ..Self::new(
                config.header_read_timeout_seconds,
                config.keep_alive_timeout_seconds,
                config.send_stall_timeout_seconds,
                config.max_connections,
            )
        }
    }
}

/// What a connection is waiting for, and until when.
#[derive(Clone, Copy)]
enum Phase {
    /// The rest of a request's headers.
    Head(Option<Instant>),
    /// A next request. A client or a load balancer may keep this connection for one.
    Idle(Option<Instant>),
    /// The service, which has its own limits, so this one is set only while a client
    /// that has stopped reading holds up the response.
    Serving(Option<Instant>),
}

/// Moves a connection between its phases. `hyper` has one timer, which runs across
/// both a request's headers and the wait between requests, and these need different
/// limits: a short one for a client that stalls, and for an idle connection one longer
/// than the load balancer in front, which would otherwise reuse a connection as it
/// closes. So `hyper`'s timer stays off and this does both.
#[derive(Clone)]
struct Tracker {
    phase: watch::Sender<Phase>,
    limits: Limits,
}

impl Tracker {
    fn new(limits: Limits) -> Self {
        let deadline = limits.header_read.and_then(from_now);
        Self {
            phase: watch::Sender::new(Phase::Head(deadline)),
            limits,
        }
    }

    /// The first bytes of the next request started its header limit.
    fn received(&self) {
        self.phase.send_if_modified(|phase| {
            let idle = matches!(phase, Phase::Idle(_));
            if idle {
                *phase = Phase::Head(self.limits.header_read.and_then(from_now));
            }
            idle
        });
    }

    fn serving(&self) {
        self.phase.send_replace(Phase::Serving(None));
    }

    fn finished(&self) {
        let deadline = self.limits.keep_alive.and_then(from_now);
        self.phase.send_replace(Phase::Idle(deadline));
    }

    /// Bytes reached the socket, so a response is still going out, and the connection
    /// is not yet idle. A client that stops reading stops this, and is dropped.
    fn sent(&self) {
        self.phase.send_if_modified(|phase| match phase {
            Phase::Idle(deadline) => {
                *deadline = self.limits.keep_alive.and_then(from_now);
                true
            }
            Phase::Serving(deadline) => deadline.take().is_some(),
            Phase::Head(_) => false,
        });
    }

    /// What a write to the socket came to.
    fn wrote(&self, polled: &Poll<io::Result<usize>>) {
        match polled {
            Poll::Ready(Ok(written)) if *written > 0 => self.sent(),
            Poll::Pending => self.blocked(),
            Poll::Ready(_) => {}
        }
    }

    /// The socket can take no more, which is the only sign of a client that has stopped
    /// reading. A handler with nothing to send never gets here. Waiting does not move a
    /// deadline already set, so only a write that goes through buys more time.
    fn blocked(&self) {
        let Some(limit) = self.limits.send_stall.and_then(from_now) else {
            return;
        };
        self.phase.send_if_modified(|phase| match phase {
            Phase::Serving(deadline) | Phase::Idle(deadline) => {
                let earliest = deadline.map_or(limit, |deadline| deadline.min(limit));
                deadline.replace(earliest) != Some(earliest)
            }
            Phase::Head(_) => false,
        });
    }
}

/// When a limit ends, or `None` for one too long for the clock to hold, which is no
/// limit: `Instant` panics on adding it, and any such limit is meant as for ever.
fn from_now(limit: Duration) -> Option<Instant> {
    Instant::now().checked_add(limit)
}

/// Resolve once a connection is past its deadline.
async fn overdue(mut phase: watch::Receiver<Phase>) {
    loop {
        let deadline = match *phase.borrow_and_update() {
            Phase::Head(deadline) | Phase::Idle(deadline) | Phase::Serving(deadline) => deadline,
        };
        let expires = async {
            match deadline {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = expires => return,
            changed = phase.changed() => {
                if changed.is_err() {
                    return std::future::pending().await;
                }
            }
        }
    }
}

/// A connection that tells its [`Tracker`] when bytes move. It holds the connection's
/// slot, its place in the count, and what shutdown waits for, because an upgrade outlives the task that serves
/// the connection, and only the stream lasts as long as the socket.
struct Tracked {
    stream: TcpStream,
    tracker: Tracker,
    _slot: OwnedSemaphorePermit,
    /// The server waits for every one of these to be dropped before it returns.
    _serving: watch::Receiver<bool>,
    _open: ConnectionGuard,
}

impl AsyncRead for Tracked {
    fn poll_read(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let before = buffer.filled().len();
        let polled = Pin::new(&mut this.stream).poll_read(context, buffer);
        if buffer.filled().len() > before {
            this.tracker.received();
        }
        polled
    }
}

impl AsyncWrite for Tracked {
    fn poll_write(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let polled = Pin::new(&mut this.stream).poll_write(context, bytes);
        this.tracker.wrote(&polled);
        polled
    }

    fn poll_flush(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_flush(context)
    }

    fn poll_shutdown(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_shutdown(context)
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffers: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let polled = Pin::new(&mut this.stream).poll_write_vectored(context, buffers);
        this.tracker.wrote(&polled);
        polled
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }
}

/// Tells a [`Tracker`] the service has finished its response. `hyper` drops the body
/// when it holds the last of it, which can be long before that reaches the client, so
/// [`Tracker::sent`] keeps the connection from being taken for idle until then.
struct Finished(Tracker);

impl Drop for Finished {
    fn drop(&mut self) {
        self.0.finished();
    }
}

/// A response body that reports its end.
struct TrackedBody {
    body: Body,
    _finished: Finished,
}

impl HttpBody for TrackedBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<std::result::Result<Frame<Bytes>, axum::Error>>> {
        Pin::new(&mut self.get_mut().body).poll_frame(context)
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

/// Whether a failure to accept is of the one connection, and not of the listener.
fn is_the_clients(error: &std::io::Error) -> bool {
    use std::io::ErrorKind::{ConnectionAborted, ConnectionRefused, ConnectionReset};
    matches!(
        error.kind(),
        ConnectionAborted | ConnectionRefused | ConnectionReset
    )
}

/// Take a slot, then the next connection. Each is safe to cancel, so shutdown can
/// interrupt this at any point.
///
/// `accept` is the listener's, taken as a function so that a test can make it fail.
async fn next_connection<F>(
    accept: impl Fn() -> F,
    slots: &Arc<Semaphore>,
) -> (TcpStream, SocketAddr, OwnedSemaphorePermit)
where
    F: Future<Output = std::io::Result<(TcpStream, SocketAddr)>>,
{
    let slot = if let Ok(slot) = slots.clone().try_acquire_owned() {
        slot
    } else {
        CONNECTION_LIMIT_WAITS.fetch_add(1, Ordering::Relaxed);
        tracing::warn!("at the connection limit, so new connections wait");
        match slots.clone().acquire_owned().await {
            Ok(slot) => slot,
            // Only closing the semaphore ends the wait with an error, and nothing
            // closes it. Were it closed, no slot would ever come, so wait for shutdown.
            Err(_) => std::future::pending().await,
        }
    };
    loop {
        match accept().await {
            Ok((stream, address)) => return (stream, address, slot),
            // The client went away before it was accepted, and the next one is waiting.
            // Resting here would let clients that do so hold everyone else up.
            Err(error) if is_the_clients(&error) => {
                tracing::debug!(%error, "a connection ended before it was accepted");
            }
            // Running out of file descriptors, say. It passes, and a tight loop would
            // not help it to.
            Err(error) => {
                tracing::warn!(%error, "could not accept a connection");
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
    }
}

/// The connection loop. This is `axum::serve` plus the limits in [`Limits`], which
/// `axum::serve` cannot set: without them, a client that sends nothing, or trickles out
/// its headers, holds a connection and a task for as long as it likes, and enough of
/// them use up the process's file descriptors.
///
/// It speaks HTTP/1 only, as this crate has always been built to. The limits count a
/// connection as one request at a time, and detecting the protocol first would wait,
/// with no limit, for a client's first bytes. A proxy in front can offer HTTP/2.
///
/// Past its limit it stops accepting, so a connection waits in the listen queue for a
/// place rather than being refused.
async fn accept_until(
    router: Router,
    listener: TcpListener,
    limits: Limits,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<()> {
    accept_with(router, listener, limits, Arc::from([]), shutdown).await
}

/// [`accept_until`], reading a PROXY protocol header first from each connection that
/// comes from `proxy_from`.
async fn accept_with(
    router: Router,
    listener: TcpListener,
    limits: Limits,
    proxy_from: Arc<[ProxyNet]>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<()> {
    let mut builder = http1::Builder::new();
    // `Tracker` enforces `header_read` from the first byte of each request and `keep_alive`
    // while idle (hyper's `header_read_timeout` counts idle keep-alive time too and panics on
    // durations that overflow `Instant`).
    builder.header_read_timeout(None);
    let slots = Arc::new(Semaphore::new(limits.max_connections));
    // Each connection, and each socket it upgrades to, holds a receiver, so the sender
    // sees when the last has gone.
    let (stop, stopping) = watch::channel(false);
    // Every request holds one, so a handler and readiness can see shutdown begin.
    let (announce, announced) = watch::channel(false);
    let accept = |(stream, address, slot)| {
        spawn_connection(
            &builder,
            &router,
            limits,
            Shutdown(announced.clone()),
            stopping.clone(),
            &proxy_from,
            (stream, address, slot),
        );
    };
    let mut shutdown = pin!(shutdown);
    loop {
        tokio::select! {
            next = next_connection(|| listener.accept(), &slots) => accept(next),
            () = &mut shutdown => break,
        }
    }
    // Readiness answers `503` from here, while the drain keeps accepting, so that an
    // orchestrator takes the service out of rotation before it stops listening.
    let _ = announce.send(true);
    let drain = tokio::time::sleep(limits.drain);
    let mut drain = pin!(drain);
    loop {
        tokio::select! {
            next = next_connection(|| listener.accept(), &slots) => accept(next),
            () = &mut drain => break,
        }
    }
    drop(listener);
    drop(stopping);
    let _ = stop.send(true);
    stop.closed().await;
    Ok(())
}

/// Serve one connection in a task of its own, until it ends, goes quiet past its
/// limits, or is told to stop and finishes what it is doing. A connection from
/// `proxy_from` first sends a PROXY header, within the header limit, and the client it
/// names is the address a handler sees. Without one, the connection is closed.
fn spawn_connection(
    builder: &http1::Builder,
    router: &Router,
    limits: Limits,
    shutdown: Shutdown,
    mut stopping: watch::Receiver<bool>,
    proxy_from: &[ProxyNet],
    (mut stream, mut address, slot): (TcpStream, SocketAddr, OwnedSemaphorePermit),
) {
    let builder = builder.clone();
    let router = TowerToHyperService::new(router.clone());
    let proxied = proxy_from.iter().any(|net| net.contains(address.ip()));
    tokio::spawn(async move {
        let open = ConnectionGuard::enter();
        if proxied {
            let read = crate::proxy_protocol::read_header(&mut stream, address);
            let read = async {
                match limits.header_read {
                    Some(limit) => tokio::time::timeout(limit, read)
                        .await
                        .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into())),
                    None => read.await,
                }
            };
            tokio::select! {
                read = read => match read {
                    Ok(client) => address = client,
                    Err(error) => {
                        tracing::debug!(%error, "closed a connection with no PROXY header");
                        return;
                    }
                },
                _ = stopping.wait_for(|stop| *stop) => return,
            }
        }
        let tracker = Tracker::new(limits);
        let phase = tracker.phase.subscribe();
        let serving = tracker.clone();
        let service = service_fn(move |mut request: Request<Incoming>| {
            request
                .extensions_mut()
                .insert(ConnectInfo::<SocketAddr>(address));
            request.extensions_mut().insert(shutdown.clone());
            serving.serving();
            let tracker = serving.clone();
            let response = router.call(request);
            async move {
                let response = response.await?;
                Ok::<_, Infallible>(response.map(|body| TrackedBody {
                    body,
                    _finished: Finished(tracker),
                }))
            }
        });
        let stream = TokioIo::new(Tracked {
            stream,
            tracker,
            _slot: slot,
            _serving: stopping.clone(),
            _open: open,
        });
        let connection = builder.serve_connection(stream, service).with_upgrades();
        let mut connection = pin!(connection);
        let stop = async {
            // A sender dropped is a server gone, and it is told first.
            let _ = stopping.wait_for(|stop| *stop).await;
        };
        tokio::select! {
            ended = connection.as_mut() => log_end(ended),
            () = overdue(phase.clone()) => {
                tracing::debug!("dropped a quiet connection");
            }
            () = stop => {
                connection.as_mut().graceful_shutdown();
                tokio::select! {
                    ended = connection => log_end(ended),
                    () = overdue(phase) => {}
                }
            }
        }
    });
}

/// A connection ending badly is the client's business, so it is only worth a trace.
fn log_end(ended: std::result::Result<(), hyper::Error>) {
    if let Err(error) = ended {
        tracing::trace!(%error, "connection ended");
    }
}

/// Wait until the shutdown time limit has passed since `told`, or for ever when
/// it is zero.
async fn grace(config: &Server, told: Instant) {
    if config.shutdown_timeout_seconds == 0 {
        std::future::pending::<()>().await;
    }
    match told.checked_add(Duration::from_secs(config.shutdown_timeout_seconds)) {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

/// The metrics route the internal port serves, `axa-prometheus-metrics`' default.
pub const METRICS_PATH: &str = "/metrics.prom";

/// Whether `path` is one the internal port serves: a health route or the metrics.
#[must_use]
pub fn is_internal_path(path: &str) -> bool {
    let trimmed = path.trim_end_matches('/');
    trimmed == "/_health" || trimmed.starts_with("/_health/") || trimmed == METRICS_PATH
}

/// The `404` the main port gives an internal path, and the internal port any other.
fn only(router: Router, internal: bool) -> Router {
    let refused = crate::middleware::wrong_port();
    router.layer(middleware::from_fn(
        move |request: Request<Body>, next: Next| {
            let mut refused = refused.clone();
            async move {
                if is_internal_path(request.uri().path()) == internal {
                    next.run(request).await
                } else {
                    let Ok(response) = tower_service::Service::call(&mut refused, request).await;
                    response
                }
            }
        },
    ))
}

/// A task aborted when dropped, so a server that ends does not leave its stop waiting.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn bind_and_serve(
    router: Router,
    config: &Server,
    stop: impl Future<Output = ()> + Send + 'static,
) -> Result<()> {
    if config.internal_port == Some(config.port) {
        return Err(crate::Error::string(
            "PORT and INTERNAL_PORT must be different",
        ));
    }
    let listener = TcpListener::bind((config.binding.as_str(), config.port)).await?;
    let address = listener.local_addr()?.to_string();
    tracing::info!(address, "listening");
    let internal = match config.internal_port {
        Some(port) => {
            let internal = TcpListener::bind((config.binding.as_str(), port)).await?;
            let address = internal.local_addr()?.to_string();
            tracing::info!(address, "listening for health and metrics");
            Some(internal)
        }
        None => None,
    };
    let stopping = Arc::new(Notify::new());
    let told = stopping.clone();
    let (tell, stop_told) = watch::channel(false);
    let signal = AbortOnDrop(tokio::spawn(async move {
        stop.await;
        let _ = tell.send(true);
        told.notify_one();
    }));
    let told = |mut told: watch::Receiver<bool>| async move {
        let _ = told.wait_for(|told| *told).await;
    };
    let limits = Limits::from(config);
    let proxy_from: Arc<[ProxyNet]> = Arc::from(config.proxy_protocol_from.as_slice());
    let served = async {
        match internal {
            None => accept_with(router, listener, limits, proxy_from, told(stop_told)).await,
            Some(internal) => {
                let main = only(router.clone(), false);
                let health = only(router, true);
                tokio::try_join!(
                    accept_with(
                        main,
                        listener,
                        limits,
                        proxy_from.clone(),
                        told(stop_told.clone())
                    ),
                    // Probes and scrapes reach the internal port directly, never through
                    // the balancer, so it takes no PROXY header from anyone.
                    accept_with(health, internal, limits, Arc::from([]), told(stop_told)),
                )
                .map(|_| ())
            }
        }
    };
    let _signal = signal;
    tokio::select! {
        served = served => served,
        () = async {
            stopping.notified().await;
            // A drain too long to add to now is one for ever, not a panic.
            match Instant::now().checked_add(Duration::from_secs(config.shutdown_drain_seconds)) {
                Some(drained) => grace(config, drained).await,
                None => std::future::pending().await,
            }
        } => {
            tracing::warn!("requests were still running at the shutdown time limit");
            Ok(())
        }
    }
}

/// Serve `router`, run `queue`, or both, until [`shutdown_signal`]: what `start`, `start --worker`,
/// and `start --all` do. Requests in flight and jobs in progress finish first.
///
/// # Errors
///
/// Fails when there is nothing to run, when the address cannot be bound, or when the job loops
/// panicked. The job loops are stopped either way.
#[cfg(feature = "queue")]
pub async fn run(router: Option<Router>, queue: Option<Arc<Queue>>, config: &Server) -> Result<()> {
    run_until(router, queue, config, shutdown_signal()).await
}

/// [`run`], with the job loops held back until no migration is pending, as
/// [`crate::health::Checks::migrations`] says. The server answers at once, so its probes
/// can say it is not ready yet, and shutdown while waiting stops the wait.
///
/// ```ignore
/// server::run_once_migrated(router, queue, &config.server, &ctx.health_checks).await
/// ```
///
/// # Errors
///
/// As [`run`].
#[cfg(feature = "queue")]
pub async fn run_once_migrated(
    router: Option<Router>,
    queue: Option<Arc<Queue>>,
    config: &Server,
    checks: &crate::health::Checks,
) -> Result<()> {
    let checks = checks.clone();
    run_after(router, queue, config, shutdown_signal(), async move {
        checks.migrated().await;
    })
    .await
}

/// Serve `router`, run `queue`, or both, until `stop` resolves.
///
/// Hidden test hook for [`run`].
///
/// # Errors
///
/// As [`run`].
#[doc(hidden)]
#[cfg(feature = "queue")]
pub async fn run_until(
    router: Option<Router>,
    queue: Option<Arc<Queue>>,
    config: &Server,
    stop: impl Future<Output = ()> + Send + 'static,
) -> Result<()> {
    run_after(router, queue, config, stop, std::future::ready(())).await
}

/// [`run_until`], with the job loops started only once `start_jobs` resolves, or not at
/// all if the stop comes first.
///
/// Hidden test hook for [`run_once_migrated`].
///
/// # Errors
///
/// As [`run`].
#[doc(hidden)]
#[cfg(feature = "queue")]
pub async fn run_after(
    router: Option<Router>,
    queue: Option<Arc<Queue>>,
    config: &Server,
    stop: impl Future<Output = ()> + Send + 'static,
    start_jobs: impl Future<Output = ()> + Send + 'static,
) -> Result<()> {
    let modes = match (&router, &queue) {
        (Some(_), Some(_)) => "server, worker",
        (Some(_), None) => "server",
        (None, Some(_)) => "worker",
        (None, None) => return Err(Error::string("neither a server nor a worker to run")),
    };
    tracing::info!("modes: {modes}");
    let (stop_jobs, stopped) = watch::channel(false);
    let mut stopping = stopped.clone();
    let jobs = queue.map(|queue| {
        let mut waiting = stopped.clone();
        tokio::spawn(async move {
            tokio::select! {
                () = start_jobs => queue.run(stopped).await,
                // Stopped before the jobs could start: nothing was claimed.
                () = async {
                    // The guard it gives back is dropped here, before anything awaits.
                    let _ = waiting.wait_for(|stop| *stop).await;
                } => {}
            }
        })
    });
    // Both the signal and a bind failure stop the queue. Record the first
    // instant so the HTTP drain cannot extend the job deadline.
    let told = Arc::new(OnceLock::new());
    let stop_jobs = {
        let told = told.clone();
        move || {
            told.get_or_init(Instant::now);
            stop_jobs.send_replace(true);
        }
    };
    let stop = {
        let stop_jobs = stop_jobs.clone();
        async move {
            stop.await;
            stop_jobs();
        }
    };
    let serve = async {
        let result = if let Some(router) = router {
            bind_and_serve(router, config, stop).await
        } else {
            stop.await;
            Ok(())
        };
        stop_jobs();
        result
    };
    let Some(jobs) = jobs else {
        return serve.await;
    };
    let mut jobs = AbortOnDrop(jobs);
    let finish_jobs = async {
        let deadline = async {
            let _ = stopping.wait_for(|stop| *stop).await;
            grace(config, *told.get_or_init(Instant::now)).await;
        };
        tokio::select! {
            finished = &mut jobs.0 => {
                finished.map_err(|error| Error::string(&format!("job loops failed: {error}")))
            }
            // A job cut off is recovered as lost by the next worker.
            () = deadline => {
                tracing::warn!("jobs were still running at the shutdown time limit");
                jobs.0.abort();
                let _ = (&mut jobs.0).await;
                Ok(())
            }
        }
    };
    // An unexpected loop failure ends the service promptly. A bind error
    // still signals the workers and waits for them to finish.
    let (served, ()) = tokio::try_join!(async { Ok(serve.await) }, finish_jobs)?;
    served
}

#[expect(
    clippy::arithmetic_side_effects,
    reason = "RCA-SCOPE-4: tests may use plain operators"
)]
#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;
    use std::time::Duration;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpStream,
        sync::oneshot,
    };

    #[tokio::test(start_paused = true)]
    async fn closed_slots_never_yield_a_connection_and_wait_for_shutdown() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let slots = Arc::new(Semaphore::new(0));
        slots.close();
        let waited = tokio::time::timeout(
            Duration::from_hours(1),
            next_connection(|| listener.accept(), &slots),
        )
        .await;
        assert!(waited.is_err(), "it kept waiting");
    }

    #[tokio::test(start_paused = true)]
    async fn a_signal_that_cannot_be_handled_is_logged_and_never_fires() {
        survive("SIGTERM", Ok(())).await;
        let waited = tokio::time::timeout(
            Duration::from_hours(1),
            survive("SIGTERM", Err(std::io::Error::other("no signals here"))),
        )
        .await;
        assert!(waited.is_err(), "it kept waiting");
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_accept_waits_a_second_and_tries_again() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let client = tokio::spawn(TcpStream::connect(address));
        let tries = std::sync::atomic::AtomicUsize::new(0);
        let slots = Arc::new(Semaphore::new(1));
        let started = tokio::time::Instant::now();
        let (_stream, _from, _slot) = next_connection(
            || {
                let first = tries.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
                let listener = &listener;
                async move {
                    if first {
                        // As when the process is out of file descriptors.
                        Err(std::io::Error::other("too many open files"))
                    } else {
                        listener.accept().await
                    }
                }
            },
            &slots,
        )
        .await;
        assert_eq!(tries.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(started.elapsed() >= Duration::from_secs(1));
        client.await.unwrap().unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_that_leaves_before_it_is_accepted_holds_nobody_up() {
        use std::io::ErrorKind;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let client = tokio::spawn(TcpStream::connect(address));
        let left = std::sync::Mutex::new(vec![
            ErrorKind::ConnectionAborted,
            ErrorKind::ConnectionReset,
            ErrorKind::ConnectionRefused,
        ]);
        let slots = Arc::new(Semaphore::new(1));
        let started = tokio::time::Instant::now();
        let (_stream, _from, _slot) = next_connection(
            || {
                let gone = left.lock().unwrap().pop();
                let listener = &listener;
                async move {
                    match gone {
                        Some(kind) => Err(std::io::Error::from(kind)),
                        None => listener.accept().await,
                    }
                }
            },
            &slots,
        )
        .await;
        assert!(left.lock().unwrap().is_empty());
        assert!(started.elapsed() < Duration::from_secs(1));
        client.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn shutdown_lets_a_request_in_flight_finish() {
        let (started_tx, mut started_rx) = watch::channel(false);
        let app = Router::new().route(
            "/slow",
            get(move || {
                let _ = started_tx.send(true);
                async move {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    "finished"
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let server = tokio::spawn(serve_until(app, listener, async {
            let _ = stop_rx.await;
        }));

        let mut stream = TcpStream::connect(address).await.unwrap();
        stream
            .write_all(b"GET /slow HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        // Ask the server to stop only once the handler is really running.
        started_rx.wait_for(|v| *v).await.unwrap();
        stop_tx.send(()).unwrap();

        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        assert!(response.contains("200 OK"), "{response}");
        assert!(response.ends_with("finished"), "{response}");
        server.await.unwrap().unwrap();
    }

    /// One request on a new connection, and the response, or `None` when nothing
    /// accepts the connection.
    async fn ask(address: SocketAddr, path: &str) -> Option<String> {
        let mut stream = TcpStream::connect(address).await.ok()?;
        let request = format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).await.ok()?;
        let mut response = String::new();
        stream.read_to_string(&mut response).await.ok()?;
        Some(response)
    }

    /// A router that says whether shutdown has begun.
    fn begun() -> Router {
        Router::new().route(
            "/begun",
            get(|shutdown: Shutdown| async move { shutdown.has_begun().to_string() }),
        )
    }

    #[tokio::test]
    async fn the_drain_keeps_accepting_and_tells_handlers_shutdown_has_begun() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let limits = Limits {
            drain: Duration::from_millis(400),
            ..Limits::new(0, 0, 0, 16)
        };
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let server = tokio::spawn(accept_until(begun(), listener, limits, async {
            let _ = stop_rx.await;
        }));
        assert!(ask(address, "/begun").await.unwrap().ends_with("false"));
        stop_tx.send(()).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        // Still accepting, and a handler sees shutdown has begun.
        let during = ask(address, "/begun")
            .await
            .expect("accepted during the drain");
        assert!(during.ends_with("true"), "{during}");
        server.await.unwrap().unwrap();
        // Once drained, nothing listens.
        assert!(ask(address, "/begun").await.is_none());
    }

    #[tokio::test]
    async fn with_no_drain_the_listener_closes_at_once() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let server = tokio::spawn(serve_until(begun(), listener, async {
            let _ = stop_rx.await;
        }));
        stop_tx.send(()).unwrap();
        server.await.unwrap().unwrap();
        assert!(ask(address, "/begun").await.is_none());
    }

    #[tokio::test]
    async fn a_stream_waiting_on_shutdown_ends_itself() {
        let app = Router::new().route(
            "/events",
            get(|shutdown: Shutdown| async move {
                shutdown.begun().await;
                "stream ended"
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let server = tokio::spawn(serve_until(app, listener, async {
            let _ = stop_rx.await;
        }));
        let response = tokio::spawn(ask(address, "/events"));
        tokio::time::sleep(Duration::from_millis(100)).await;
        stop_tx.send(()).unwrap();
        let response = tokio::time::timeout(Duration::from_secs(5), response)
            .await
            .expect("the stream ended at shutdown")
            .unwrap()
            .unwrap();
        assert!(response.ends_with("stream ended"), "{response}");
        server.await.unwrap().unwrap();
    }

    /// A route that upgrades, and hands the socket to `socket`, in a task of its own as a
    /// WebSocket handler's is.
    fn upgrading<F>(
        socket: impl Fn(TokioIo<hyper::upgrade::Upgraded>, Shutdown) -> F
        + Clone
        + Send
        + Sync
        + 'static,
    ) -> Router
    where
        F: Future<Output = ()> + Send + 'static,
    {
        Router::new().route(
            "/",
            get(
                move |shutdown: Shutdown, request: axum::extract::Request| async move {
                    let upgrade = hyper::upgrade::on(request);
                    tokio::spawn(async move {
                        let upgraded = upgrade.await.unwrap();
                        socket(TokioIo::new(upgraded), shutdown).await;
                    });
                    axum::http::Response::builder()
                        .status(axum::http::StatusCode::SWITCHING_PROTOCOLS)
                        .header("connection", "upgrade")
                        .header("upgrade", "test")
                        .body(Body::empty())
                        .unwrap()
                },
            ),
        )
    }

    /// A client whose connection has been upgraded.
    async fn upgraded_client(address: SocketAddr) -> TcpStream {
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: upgrade\r\nUpgrade: test\r\n\r\n")
            .await
            .unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(stream.read_u8().await.unwrap());
        }
        assert!(head.starts_with(b"HTTP/1.1 101"));
        stream
    }

    #[tokio::test]
    async fn shutdown_waits_for_an_upgraded_connection_that_is_ending_itself() {
        let said = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let app = upgrading({
            let said = said.clone();
            move |mut socket, shutdown: Shutdown| {
                let said = said.clone();
                async move {
                    shutdown.begun().await;
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    socket.write_all(b"goodbye").await.unwrap();
                    said.store(true, Ordering::SeqCst);
                }
            }
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let server = tokio::spawn(serve_until(app, listener, async {
            let _ = stop_rx.await;
        }));
        let mut client = upgraded_client(address).await;
        stop_tx.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .expect("the server ended once the socket had")
            .unwrap()
            .unwrap();
        assert!(
            said.load(Ordering::SeqCst),
            "the server returned before the socket had said goodbye"
        );
        let mut received = Vec::new();
        client.read_to_end(&mut received).await.unwrap();
        assert_eq!(received, b"goodbye");
    }

    #[tokio::test]
    async fn an_upgraded_connection_that_ignores_shutdown_is_held_to_the_time_limit() {
        let app = upgrading(|socket, _| async move {
            let _socket = socket;
            std::future::pending::<()>().await;
        });
        let (port, config) = {
            let port = free_port().await;
            (
                port,
                Server {
                    port,
                    shutdown_timeout_seconds: 1,
                    max_connections: 4,
                    ..local()
                },
            )
        };
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            bind_and_serve(app, &config, async {
                let _ = stop_rx.await;
            })
            .await
        });
        let address = SocketAddr::from(([127, 0, 0, 1], port));
        while TcpStream::connect(address).await.is_err() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let _client = upgraded_client(address).await;
        let told = Instant::now();
        stop_tx.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .expect("the time limit ended the wait")
            .unwrap()
            .unwrap();
        assert!(told.elapsed() >= Duration::from_secs(1));
    }

    #[tokio::test]
    async fn a_request_outside_this_server_never_sees_shutdown() {
        use tower::ServiceExt;
        let response = begun()
            .oneshot(Request::get("/begun").body(Body::empty()).unwrap())
            .await
            .unwrap();
        let body = axum::body::to_bytes(response.into_body(), 64)
            .await
            .unwrap();
        assert_eq!(&body[..], b"false");
    }

    #[tokio::test]
    async fn every_never_shares_one_sender_and_none_begins() {
        let (first, second) = (Shutdown::never(), Shutdown::never());
        assert!(first.0.same_channel(&second.0));
        assert!(!first.has_begun());
        let waited = tokio::time::timeout(Duration::from_millis(20), first.begun()).await;
        assert!(
            waited.is_err(),
            "a shutdown that never begins was seen to begin"
        );
    }

    /// Whether a server closes on a client that starts its headers and stalls.
    async fn drops_a_stalled_client(header_read_timeout_seconds: u64) -> bool {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(accept_until(
            Router::new(),
            listener,
            Limits::new(header_read_timeout_seconds, 0, 0, 0),
            std::future::pending(),
        ));
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream.write_all(b"GET / HTTP/1.1\r\nHost:").await.unwrap();
        let mut response = Vec::new();
        tokio::time::timeout(Duration::from_secs(3), stream.read_to_end(&mut response))
            .await
            .is_ok()
    }

    #[tokio::test]
    async fn a_client_that_stalls_in_its_headers_is_dropped() {
        assert!(drops_a_stalled_client(1).await);
    }

    /// Whether a server closes on a client that sends only `opening`.
    async fn drops_a_client_sending(opening: &[u8]) -> bool {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(accept_until(
            Router::new(),
            listener,
            Limits::new(1, 0, 0, 0),
            std::future::pending(),
        ));
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream.write_all(opening).await.unwrap();
        let mut response = Vec::new();
        tokio::time::timeout(Duration::from_secs(3), stream.read_to_end(&mut response))
            .await
            .is_ok()
    }

    #[tokio::test]
    async fn a_client_that_sends_nothing_is_dropped() {
        assert!(drops_a_client_sending(b"").await);
    }

    #[tokio::test]
    async fn an_http2_client_that_goes_silent_is_dropped() {
        assert!(drops_a_client_sending(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n").await);
    }

    #[tokio::test]
    async fn a_connection_can_be_upgraded() {
        async fn upgrade(request: axum::extract::Request) -> axum::response::Response {
            tokio::spawn(async move {
                let upgraded = hyper::upgrade::on(request).await.unwrap();
                let mut upgraded = TokioIo::new(upgraded);
                upgraded.write_all(b"upgraded").await.unwrap();
            });
            axum::response::Response::builder()
                .status(axum::http::StatusCode::SWITCHING_PROTOCOLS)
                .header("connection", "upgrade")
                .header("upgrade", "test")
                .body(axum::body::Body::empty())
                .unwrap()
        }
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(accept_until(
            Router::new().route("/", get(upgrade)),
            listener,
            Limits::new(0, 0, 0, 0),
            std::future::pending(),
        ));
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: upgrade\r\nUpgrade: test\r\n\r\n")
            .await
            .unwrap();
        let mut received = Vec::new();
        let read = tokio::time::timeout(Duration::from_secs(3), stream.read_to_end(&mut received));
        let _ = read.await;
        let received = String::from_utf8_lossy(&received);
        assert!(received.starts_with("HTTP/1.1 101"), "{received}");
        assert!(received.ends_with("upgraded"), "{received}");
    }

    /// Read `size` bytes in small steps, and give back how many arrived.
    async fn read_slowly(stream: &mut TcpStream, size: usize) -> usize {
        let mut buffer = vec![0; 256 * 1024];
        let mut total = 0;
        while total < size {
            tokio::time::sleep(Duration::from_millis(20)).await;
            match stream.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(read) => total += read,
            }
        }
        total
    }

    const LONG_BODY: usize = 16 * 1024 * 1024;

    fn long_body() -> Router {
        Router::new().route("/", get(|| async { vec![b'x'; LONG_BODY] }))
    }

    #[tokio::test]
    async fn a_long_response_outlasts_the_keep_alive_limit() {
        let address = limited(long_body(), millis(60_000, 200, 0)).await;
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        assert!(read_slowly(&mut stream, LONG_BODY).await >= LONG_BODY);
    }

    #[tokio::test]
    async fn a_response_going_out_at_shutdown_is_not_cut_off() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, stopped) = oneshot::channel::<()>();
        let shutdown = async {
            let _ = stopped.await;
        };
        tokio::spawn(accept_until(
            long_body(),
            listener,
            millis(60_000, 200, 0),
            shutdown,
        ));
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n")
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        stop.send(()).unwrap();
        assert!(read_slowly(&mut stream, LONG_BODY).await >= LONG_BODY);
    }

    #[tokio::test]
    async fn a_client_that_stops_reading_a_finished_response_is_dropped() {
        let address = limited(long_body(), millis(60_000, 200, 0)).await;
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n")
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(600)).await;
        let read =
            tokio::time::timeout(Duration::from_secs(5), read_slowly(&mut stream, usize::MAX))
                .await;
        assert!(read.unwrap() < LONG_BODY);
    }

    /// Limits where only the send stall can end a connection a client has stopped
    /// reading from.
    fn stall(limit: u64, max_connections: usize) -> Limits {
        Limits {
            send_stall: Some(Duration::from_millis(limit)),
            ..millis(60_000, 60_000, max_connections)
        }
    }

    /// A body that sends for as long as anyone takes it.
    struct Endless;

    impl HttpBody for Endless {
        type Data = Bytes;
        type Error = Infallible;

        fn poll_frame(
            self: Pin<&mut Self>,
            _context: &mut Context<'_>,
        ) -> Poll<Option<std::result::Result<Frame<Bytes>, Infallible>>> {
            Poll::Ready(Some(Ok(Frame::data(Bytes::from(vec![b'x'; 65_536])))))
        }
    }

    /// A route that never ends, beside one that answers.
    fn endless() -> Router {
        Router::new()
            .route("/", get(|| async { "hello" }))
            .route("/stream", get(|| async { Body::new(Endless) }))
    }

    const STREAM: &[u8] = b"GET /stream HTTP/1.1\r\nHost: x\r\n\r\n";

    #[tokio::test]
    async fn a_client_that_stops_reading_a_stream_loses_its_slot() {
        let address = limited(endless(), stall(200, 1)).await;
        let mut stuck = TcpStream::connect(address).await.unwrap();
        stuck.write_all(STREAM).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        let mut next = TcpStream::connect(address).await.unwrap();
        next.write_all(REQUEST).await.unwrap();
        assert!(response(&mut next).await.contains("hello"));
    }

    #[tokio::test]
    async fn a_stream_with_no_send_stall_limit_keeps_its_slot() {
        let limits = Limits {
            send_stall: None,
            ..stall(200, 1)
        };
        let address = limited(endless(), limits).await;
        let mut stuck = TcpStream::connect(address).await.unwrap();
        stuck.write_all(STREAM).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        let mut next = TcpStream::connect(address).await.unwrap();
        next.write_all(REQUEST).await.unwrap();
        let mut answer = [0; 16];
        let waited = tokio::time::timeout(Duration::from_millis(600), next.read(&mut answer));
        assert!(waited.await.is_err());
    }

    #[tokio::test]
    async fn a_reader_that_keeps_up_outlasts_the_send_stall_limit() {
        let address = limited(long_body(), stall(200, 0)).await;
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        assert!(read_slowly(&mut stream, LONG_BODY).await >= LONG_BODY);
    }

    #[tokio::test]
    async fn a_reader_that_keeps_up_with_a_stream_outlasts_the_send_stall_limit() {
        let address = limited(endless(), stall(200, 0)).await;
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream.write_all(STREAM).await.unwrap();
        assert!(read_slowly(&mut stream, LONG_BODY).await >= LONG_BODY);
    }

    #[tokio::test]
    async fn waiting_on_a_blocked_write_does_not_move_its_deadline() {
        let tracker = Tracker::new(stall(10_000, 0));
        let deadline = |tracker: &Tracker| match *tracker.phase.borrow() {
            Phase::Serving(deadline) => deadline,
            Phase::Head(_) | Phase::Idle(_) => None,
        };
        assert_eq!(deadline(&tracker), None);
        // `blocked` in `Phase::Head` and a zero-byte `wrote` are harmless no-ops.
        tracker.blocked();
        tracker.wrote(&Poll::Ready(Ok(0)));
        tracker.serving();
        tracker.blocked();
        let first = deadline(&tracker);
        assert!(first.is_some());
        tokio::time::sleep(Duration::from_millis(5)).await;
        tracker.blocked();
        assert_eq!(deadline(&tracker), first);

        // Dropping the phase sender leaves `overdue` pending forever.
        let (tx, rx) = watch::channel(Phase::Serving(None));
        drop(tx);
        let overdue_task = tokio::spawn(overdue(rx));
        tokio::task::yield_now().await;
        assert!(!overdue_task.is_finished());
        overdue_task.abort();

        // A shutdown timeout that overflows `Instant` waits forever rather than panicking.
        let overflow = Server {
            shutdown_timeout_seconds: u64::MAX,
            ..local()
        };
        assert!(
            tokio::time::timeout(Duration::from_millis(5), grace(&overflow, Instant::now()))
                .await
                .is_err()
        );
        // `MAX_CONNECTIONS` above `Semaphore::MAX_PERMITS` is clamped cleanly.
        let clamped = Limits::from(&Server {
            max_connections: usize::MAX,
            ..local()
        });
        assert_eq!(clamped.max_connections, Semaphore::MAX_PERMITS);
    }

    #[tokio::test]
    async fn a_stalled_response_is_dropped_with_no_keep_alive_limit() {
        let limits = Limits {
            keep_alive: None,
            ..stall(200, 0)
        };
        let address = limited(long_body(), limits).await;
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream.write_all(REQUEST).await.unwrap();
        tokio::time::sleep(Duration::from_millis(600)).await;
        let read =
            tokio::time::timeout(Duration::from_secs(5), read_slowly(&mut stream, usize::MAX))
                .await;
        assert!(read.unwrap() < LONG_BODY);
    }

    #[tokio::test]
    async fn a_stalled_client_cannot_hold_shutdown() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, stopped) = oneshot::channel::<()>();
        let shutdown = async {
            let _ = stopped.await;
        };
        let server = tokio::spawn(accept_until(endless(), listener, stall(200, 0), shutdown));
        let mut stuck = TcpStream::connect(address).await.unwrap();
        stuck.write_all(STREAM).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        stop.send(()).unwrap();
        let ended = tokio::time::timeout(Duration::from_secs(5), server).await;
        assert!(ended.is_ok());
    }

    #[tokio::test]
    async fn an_upgraded_connection_keeps_its_slot() {
        let app = Router::new().route(
            "/",
            get(|request: axum::extract::Request| async move {
                let upgrade = hyper::upgrade::on(request);
                tokio::spawn(async move {
                    let mut upgraded = TokioIo::new(upgrade.await.unwrap());
                    let mut byte = [0; 1];
                    while upgraded.read_exact(&mut byte).await.is_ok() {}
                });
                axum::http::Response::builder()
                    .status(axum::http::StatusCode::SWITCHING_PROTOCOLS)
                    .header("connection", "upgrade")
                    .header("upgrade", "echo")
                    .body(Body::empty())
                    .unwrap()
            })
            .post(|| async { "answered" }),
        );
        let address = limited(app, millis(60_000, 60_000, 1)).await;
        let mut first = TcpStream::connect(address).await.unwrap();
        first
            .write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: upgrade\r\nUpgrade: echo\r\n\r\n")
            .await
            .unwrap();
        let mut buffer = vec![0; 1024];
        let read = first.read(&mut buffer).await.unwrap();
        assert!(String::from_utf8_lossy(&buffer[..read]).contains("101"));

        let post = b"POST / HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Length: 0\r\n\r\n";
        let mut second = TcpStream::connect(address).await.unwrap();
        second.write_all(post).await.unwrap();
        let waiting = Duration::from_millis(300);
        assert!(
            tokio::time::timeout(waiting, second.read(&mut buffer))
                .await
                .is_err()
        );

        drop(first);
        let read = tokio::time::timeout(Duration::from_secs(5), second.read(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        assert!(String::from_utf8_lossy(&buffer[..read]).contains("200"));
    }

    #[tokio::test]
    async fn a_limit_too_long_for_the_clock_means_none() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let limits = Limits::new(u64::MAX, u64::MAX, u64::MAX, 10);
        let server = tokio::spawn(accept_until(
            hello(),
            listener,
            limits,
            std::future::pending(),
        ));
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n")
            .await
            .unwrap();
        assert!(response(&mut stream).await.contains("hello"));
        assert!(!server.is_finished());
    }

    #[tokio::test]
    async fn connections_past_the_limit_wait_their_turn() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(accept_until(
            Router::new().route("/", get(|| async { "ok" })),
            listener,
            Limits::new(0, 0, 0, 1),
            std::future::pending(),
        ));
        let request = b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n";
        let first = TcpStream::connect(address).await.unwrap();

        // The first connection holds the only place, so the second gets no answer.
        let mut second = TcpStream::connect(address).await.unwrap();
        second.write_all(request).await.unwrap();
        let mut answer = [0; 16];
        let waited = tokio::time::timeout(Duration::from_millis(200), second.read(&mut answer));
        assert!(waited.await.is_err());

        // Letting go of it lets the second through.
        drop(first);
        let answered = tokio::time::timeout(Duration::from_secs(3), second.read(&mut answer));
        assert!(answered.await.unwrap().unwrap() > 0);
    }

    #[tokio::test]
    async fn a_header_limit_of_zero_waits_for_ever() {
        assert!(!drops_a_stalled_client(0).await);
    }

    /// Limits short enough to test, and a server under them.
    async fn limited(app: Router, limits: Limits) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(accept_until(app, listener, limits, std::future::pending()));
        address
    }

    fn millis(header_read: u64, keep_alive: u64, max_connections: usize) -> Limits {
        Limits {
            header_read: Some(Duration::from_millis(header_read)),
            keep_alive: Some(Duration::from_millis(keep_alive)),
            send_stall: None,
            max_connections: if max_connections == 0 {
                Semaphore::MAX_PERMITS
            } else {
                max_connections
            },
            drain: Duration::ZERO,
        }
    }

    /// As [`millis`], with a send stall limit as short as the keep-alive limit.
    fn stalling(header_read: u64, keep_alive: u64) -> Limits {
        Limits {
            send_stall: Some(Duration::from_millis(keep_alive)),
            ..millis(header_read, keep_alive, 0)
        }
    }

    fn hello() -> Router {
        Router::new().route("/", get(|| async { "hello" }))
    }

    const REQUEST: &[u8] = b"GET / HTTP/1.1\r\nHost: x\r\n\r\n";

    /// Read until a whole response has arrived.
    async fn response(stream: &mut TcpStream) -> String {
        let mut bytes = vec![0; 1024];
        let read = tokio::time::timeout(Duration::from_secs(3), stream.read(&mut bytes))
            .await
            .unwrap()
            .unwrap();
        String::from_utf8_lossy(&bytes[..read]).into_owned()
    }

    /// Whether the server closes `stream` within `limit`.
    async fn closes_within(stream: &mut TcpStream, limit: Duration) -> bool {
        let mut rest = Vec::new();
        tokio::time::timeout(limit, stream.read_to_end(&mut rest))
            .await
            .is_ok()
    }

    #[tokio::test]
    async fn an_idle_connection_outlasts_the_header_limit() {
        let address = limited(hello(), millis(100, 60_000, 0)).await;
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream.write_all(REQUEST).await.unwrap();
        assert!(response(&mut stream).await.ends_with("hello"));
        tokio::time::sleep(Duration::from_millis(400)).await;
        stream.write_all(REQUEST).await.unwrap();
        assert!(response(&mut stream).await.ends_with("hello"));
    }

    #[tokio::test]
    async fn an_idle_connection_is_dropped_at_the_keep_alive_limit() {
        let address = limited(hello(), millis(60_000, 100, 0)).await;
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream.write_all(REQUEST).await.unwrap();
        assert!(response(&mut stream).await.ends_with("hello"));
        assert!(closes_within(&mut stream, Duration::from_secs(2)).await);
    }

    #[tokio::test]
    async fn a_stall_in_a_second_requests_headers_is_dropped() {
        let address = limited(hello(), millis(100, 60_000, 0)).await;
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream.write_all(REQUEST).await.unwrap();
        assert!(response(&mut stream).await.ends_with("hello"));
        stream.write_all(b"GET / HTTP/1.1\r\nHost:").await.unwrap();
        assert!(closes_within(&mut stream, Duration::from_secs(2)).await);
    }

    #[tokio::test]
    async fn neither_limit_cuts_off_a_slow_handler() {
        let app = Router::new().route(
            "/",
            get(|| async {
                tokio::time::sleep(Duration::from_millis(400)).await;
                "late"
            }),
        );
        let address = limited(app, stalling(100, 100)).await;
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream.write_all(REQUEST).await.unwrap();
        assert!(response(&mut stream).await.ends_with("late"));
    }

    #[tokio::test]
    async fn neither_limit_cuts_off_a_slow_response_body() {
        let app = Router::new().route(
            "/",
            get(|| async {
                Body::new(SlowBody {
                    pause: Box::pin(tokio::time::sleep(Duration::from_millis(400))),
                    sent: 0,
                })
            }),
        );
        let address = limited(app, stalling(100, 100)).await;
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut whole = Vec::new();
        tokio::time::timeout(Duration::from_secs(3), stream.read_to_end(&mut whole))
            .await
            .unwrap()
            .unwrap();
        let whole = String::from_utf8_lossy(&whole);
        assert!(
            whole.contains("first") && whole.contains("second"),
            "{whole}"
        );
    }

    /// Two chunks, with a pause between them.
    struct SlowBody {
        pause: Pin<Box<tokio::time::Sleep>>,
        sent: u8,
    }

    impl HttpBody for SlowBody {
        type Data = Bytes;
        type Error = Infallible;

        fn poll_frame(
            mut self: Pin<&mut Self>,
            context: &mut Context<'_>,
        ) -> Poll<Option<std::result::Result<Frame<Bytes>, Infallible>>> {
            self.sent += 1;
            match self.sent {
                1 => Poll::Ready(Some(Ok(Frame::data(Bytes::from_static(b"first"))))),
                2 => match self.pause.as_mut().poll(context) {
                    Poll::Ready(()) => {
                        Poll::Ready(Some(Ok(Frame::data(Bytes::from_static(b"second")))))
                    }
                    Poll::Pending => {
                        self.sent = 1;
                        Poll::Pending
                    }
                },
                _ => Poll::Ready(None),
            }
        }
    }

    #[tokio::test]
    async fn an_upgraded_connection_is_left_alone() {
        let app = Router::new().route(
            "/",
            get(|request: axum::extract::Request| async move {
                let upgrade = hyper::upgrade::on(request);
                tokio::spawn(async move {
                    let mut upgraded = TokioIo::new(upgrade.await.unwrap());
                    let mut byte = [0; 1];
                    while upgraded.read_exact(&mut byte).await.is_ok() {
                        upgraded.write_all(&byte).await.unwrap();
                    }
                });
                axum::http::Response::builder()
                    .status(axum::http::StatusCode::SWITCHING_PROTOCOLS)
                    .header("connection", "upgrade")
                    .header("upgrade", "echo")
                    .body(Body::empty())
                    .unwrap()
            }),
        );
        let address = limited(app, stalling(100, 100)).await;
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: upgrade\r\nUpgrade: echo\r\n\r\n")
            .await
            .unwrap();
        assert!(response(&mut stream).await.contains("101"));
        tokio::time::sleep(Duration::from_millis(400)).await;
        stream.write_all(b"x").await.unwrap();
        assert_eq!(response(&mut stream).await, "x");
    }

    #[test]
    fn a_limit_of_zero_means_none() {
        let limits = Limits::new(0, 0, 0, 0);
        assert!(limits.send_stall.is_none());
        let limits = Limits::new(0, 0, 7, 0);
        assert_eq!(limits.send_stall, Some(Duration::from_secs(7)));
        let limits = Limits::new(0, 0, 0, 0);
        assert_eq!(limits.header_read, None);
        assert_eq!(limits.keep_alive, None);
        assert_eq!(limits.max_connections, 1);
    }

    #[tokio::test]
    async fn a_handler_still_sees_the_clients_address() {
        let app = Router::new().route(
            "/",
            get(|ConnectInfo(peer): ConnectInfo<SocketAddr>| async move { peer.ip().to_string() }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(serve_until(app, listener, std::future::pending()));
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        assert!(response.ends_with("127.0.0.1"), "{response}");
    }

    /// Send `bytes` to a server reading PROXY headers from `from`, and answer what it said,
    /// or `None` when it closed the connection without a word.
    async fn through_a_balancer(from: &str, bytes: &[u8]) -> Option<String> {
        let app = Router::new().route(
            "/",
            get(|ConnectInfo(peer): ConnectInfo<SocketAddr>| async move { peer.to_string() }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let limits = Limits::new(1, 0, 0, 4);
        let from: Arc<[ProxyNet]> = Arc::from([from.parse().unwrap()]);
        tokio::spawn(accept_with(
            app,
            listener,
            limits,
            from,
            std::future::pending(),
        ));
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream.write_all(bytes).await.unwrap();
        let mut response = String::new();
        let read =
            tokio::time::timeout(Duration::from_secs(5), stream.read_to_string(&mut response));
        let _ = read.await.expect("the server answers or closes");
        (!response.is_empty()).then_some(response)
    }

    #[tokio::test]
    async fn a_balancers_proxy_header_names_the_client() {
        const GET: &[u8] = b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n";
        let v1 = [
            b"PROXY TCP4 192.0.2.7 10.0.0.1 51000 1241\r\n".as_slice(),
            GET,
        ]
        .concat();
        let answer = through_a_balancer("127.0.0.0/8", &v1).await.unwrap();
        assert!(answer.ends_with("192.0.2.7:51000"), "{answer}");

        let mut v2 = Vec::from(ppp::v2::PROTOCOL_PREFIX);
        v2.extend([
            0x21, 0x11, 0, 12, 192, 0, 2, 7, 10, 0, 0, 1, 0xc7, 0x38, 0x04, 0xd9,
        ]);
        v2.extend(GET);
        let answer = through_a_balancer("127.0.0.1", &v2).await.unwrap();
        assert!(answer.ends_with("192.0.2.7:51000"), "{answer}");

        // The balancer's own health check names no client.
        let local = [b"PROXY UNKNOWN\r\n".as_slice(), GET].concat();
        let answer = through_a_balancer("127.0.0.1", &local).await.unwrap();
        assert!(answer.contains("\r\n\r\n127.0.0.1:"), "{answer}");
    }

    #[tokio::test]
    async fn a_balancer_connection_without_a_proxy_header_is_closed() {
        const GET: &[u8] = b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n";
        assert_eq!(through_a_balancer("127.0.0.1", GET).await, None);
        // One that never sends its header is closed at the header limit.
        assert_eq!(through_a_balancer("127.0.0.1", b"PROXY TCP4 ").await, None);
    }

    #[tokio::test]
    async fn a_proxy_header_from_anyone_else_is_not_believed() {
        const GET: &[u8] = b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n";
        let answer = through_a_balancer("10.0.0.0/8", GET).await.unwrap();
        assert!(answer.contains("\r\n\r\n127.0.0.1:"), "{answer}");
        let forged = [
            b"PROXY TCP4 192.0.2.7 10.0.0.1 51000 1241\r\n".as_slice(),
            GET,
        ]
        .concat();
        let answer = through_a_balancer("10.0.0.0/8", &forged).await.unwrap();
        assert!(answer.starts_with("HTTP/1.1 400"), "{answer}");
    }

    #[tokio::test]
    async fn a_drain_too_long_to_add_to_now_does_not_panic_at_shutdown() {
        let config = Server {
            port: 0,
            binding: "127.0.0.1".to_string(),
            host: String::new(),
            shutdown_timeout_seconds: 1,
            shutdown_drain_seconds: u64::MAX,
            header_read_timeout_seconds: 0,
            keep_alive_timeout_seconds: 0,
            send_stall_timeout_seconds: 0,
            max_connections: 1,
            internal_port: None,
            proxy_protocol_from: Vec::new(),
        };
        let server = tokio::spawn(async move {
            bind_and_serve(Router::new(), &config, std::future::ready(())).await
        });
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!server.is_finished());
        server.abort();
        assert!(!server.await.unwrap_err().is_panic());
    }

    #[tokio::test]
    async fn serve_reports_an_address_it_cannot_bind() {
        let config = Server {
            port: 1,
            binding: "256.0.0.1".to_string(),
            host: String::new(),
            shutdown_timeout_seconds: 0,
            shutdown_drain_seconds: 0,
            header_read_timeout_seconds: 0,
            keep_alive_timeout_seconds: 0,
            send_stall_timeout_seconds: 0,
            max_connections: 1,
            internal_port: None,
            proxy_protocol_from: Vec::new(),
        };
        assert!(serve(Router::new(), &config).await.is_err());
    }

    fn local() -> Server {
        Server {
            port: 0,
            binding: "127.0.0.1".to_string(),
            host: String::new(),
            shutdown_timeout_seconds: 0,
            shutdown_drain_seconds: 0,
            header_read_timeout_seconds: 0,
            keep_alive_timeout_seconds: 0,
            send_stall_timeout_seconds: 0,
            max_connections: 1,
            internal_port: None,
            proxy_protocol_from: Vec::new(),
        }
    }

    /// A request that never ends, and a server told to stop once it has started.
    async fn stop_with_a_hung_request(shutdown_timeout_seconds: u64) -> bool {
        let router = Router::new().route("/", get(std::future::pending::<&'static str>));
        let config = Server {
            port: 0,
            binding: "127.0.0.1".to_string(),
            host: String::new(),
            shutdown_timeout_seconds,
            shutdown_drain_seconds: 0,
            header_read_timeout_seconds: 0,
            keep_alive_timeout_seconds: 0,
            send_stall_timeout_seconds: 0,
            max_connections: 1,
            internal_port: None,
            proxy_protocol_from: Vec::new(),
        };
        let (reach, reached) = tokio::sync::oneshot::channel::<()>();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let config = Server {
            port: address.port(),
            ..config
        };
        let client = tokio::spawn(async move {
            let mut stream = loop {
                if let Ok(stream) = tokio::net::TcpStream::connect(address).await {
                    break stream;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            };
            stream
                .write_all(b"GET / HTTP/1.1\r\nhost: x\r\n\r\n")
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            let _ = reach.send(());
            let _hold = stream;
            std::future::pending::<()>().await;
        });
        let stop = async move {
            let _ = reached.await;
        };
        let served = bind_and_serve(router, &config, stop);
        let ended = tokio::time::timeout(Duration::from_secs(4), served).await;
        client.abort();
        ended.is_ok()
    }

    async fn free_port() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().port()
    }

    #[tokio::test]
    async fn an_internal_port_serves_health_and_metrics_and_the_main_port_refuses_them() {
        let router = Router::new()
            .route("/_health/live", get(|| async { "live" }))
            .route(METRICS_PATH, get(|| async { "metrics" }))
            .route("/api/things", get(|| async { "things" }));
        let (main, internal) = (free_port().await, free_port().await);
        let config = Server {
            port: main,
            internal_port: Some(internal),
            binding: "127.0.0.1".to_string(),
            host: String::new(),
            shutdown_timeout_seconds: 1,
            shutdown_drain_seconds: 0,
            header_read_timeout_seconds: 0,
            keep_alive_timeout_seconds: 0,
            send_stall_timeout_seconds: 0,
            max_connections: 4,
            proxy_protocol_from: Vec::new(),
        };
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let served = tokio::spawn(async move {
            bind_and_serve(router, &config, async move {
                let _ = stopped.await;
            })
            .await
        });
        let ask = |port, path| crate::cli::probe("127.0.0.1", port, path, Duration::from_secs(2));
        for _ in 0_i32..100_i32 {
            if ask(main, "/api/things").await.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(ask(main, "/api/things").await.is_ok());
        assert!(ask(internal, "/_health/live").await.is_ok());
        assert!(ask(internal, METRICS_PATH).await.is_ok());
        for (port, path) in [
            (main, "/_health/live"),
            (main, METRICS_PATH),
            (internal, "/api/things"),
        ] {
            let refused = ask(port, path).await.unwrap_err().to_string();
            assert!(refused.contains("answered 404"), "{port} {path}: {refused}");
        }
        stop.send(()).unwrap();
        served.await.unwrap().unwrap();
        assert!(
            ask(internal, "/_health/live").await.is_err(),
            "both stop listening"
        );
    }

    #[tokio::test]
    async fn a_full_main_port_leaves_the_internal_port_its_own_connections() {
        let router = Router::new()
            .route("/_health/live", get(|| async { "live" }))
            .route("/api/things", get(|| async { "things" }));
        let (main, internal) = (free_port().await, free_port().await);
        let config = Server {
            port: main,
            internal_port: Some(internal),
            binding: "127.0.0.1".to_string(),
            host: String::new(),
            shutdown_timeout_seconds: 1,
            shutdown_drain_seconds: 0,
            header_read_timeout_seconds: 0,
            keep_alive_timeout_seconds: 0,
            send_stall_timeout_seconds: 0,
            max_connections: 1,
            proxy_protocol_from: Vec::new(),
        };
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let served = tokio::spawn(async move {
            bind_and_serve(router, &config, async move {
                let _ = stopped.await;
            })
            .await
        });
        let ask = |port, path| crate::cli::probe("127.0.0.1", port, path, Duration::from_secs(2));
        for _ in 0_i32..100_i32 {
            if ask(main, "/api/things").await.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // The main port's one place, held by a client that says nothing.
        let _held = TcpStream::connect(("127.0.0.1", main)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            ask(main, "/api/things").await.is_err(),
            "the main port is full"
        );
        assert!(
            ask(internal, "/_health/live").await.is_ok(),
            "the probe is not starved"
        );
        stop.send(()).unwrap();
        let _ = served.await;
    }

    async fn things_handler() -> &'static str {
        "things"
    }

    #[tokio::test]
    async fn the_internal_port_takes_no_proxy_header_where_the_main_port_needs_one() {
        assert_eq!(things_handler().await, "things");
        let router = Router::new()
            .route("/_health/live", get(|| async { "live" }))
            .route("/api/things", get(things_handler));
        let (main, internal) = (free_port().await, free_port().await);
        let config = Server {
            port: main,
            internal_port: Some(internal),
            binding: "127.0.0.1".to_string(),
            host: String::new(),
            shutdown_timeout_seconds: 1,
            shutdown_drain_seconds: 0,
            header_read_timeout_seconds: 1,
            keep_alive_timeout_seconds: 0,
            send_stall_timeout_seconds: 0,
            max_connections: 4,
            // The probes' own address, as when a balancer's range covers the nodes.
            proxy_protocol_from: vec!["127.0.0.0/8".parse().unwrap()],
        };
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let served = tokio::spawn(async move {
            bind_and_serve(router, &config, async move {
                let _ = stopped.await;
            })
            .await
        });
        let ask = |port, path| crate::cli::probe("127.0.0.1", port, path, Duration::from_secs(2));
        for _ in 0_i32..100_i32 {
            if ask(internal, "/_health/live").await.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            ask(internal, "/_health/live").await.is_ok(),
            "a plain probe"
        );
        assert!(
            ask(main, "/api/things").await.is_err(),
            "the main port still needs a PROXY header from that range"
        );
        stop.send(()).unwrap();
        served.await.unwrap().unwrap();
    }

    #[cfg(feature = "prometheus")]
    #[test]
    fn the_internal_metrics_path_is_the_prometheus_crates() {
        assert_eq!(METRICS_PATH, crate::prometheus::DEFAULT_PATH);
    }

    #[test]
    fn only_the_health_routes_and_metrics_are_internal() {
        for path in [
            "/_health",
            "/_health/",
            "/_health/live",
            "/_health/ready",
            METRICS_PATH,
            "/metrics.prom/",
        ] {
            assert!(is_internal_path(path), "{path}");
        }
        for path in [
            "/",
            "/_healthy",
            "/api/_health/live",
            "/metrics.prom/x",
            "/metrics",
        ] {
            assert!(!is_internal_path(path), "{path}");
        }
    }

    #[tokio::test]
    async fn same_main_and_internal_port_is_refused() {
        let config = Server {
            port: 8080,
            internal_port: Some(8080),
            binding: "127.0.0.1".to_string(),
            host: String::new(),
            shutdown_timeout_seconds: 1,
            shutdown_drain_seconds: 0,
            header_read_timeout_seconds: 1,
            keep_alive_timeout_seconds: 0,
            send_stall_timeout_seconds: 0,
            max_connections: 4,
            proxy_protocol_from: Vec::new(),
        };
        let error = bind_and_serve(Router::new(), &config, async {})
            .await
            .unwrap_err();
        assert!(error.to_string().contains("INTERNAL_PORT"), "{error}");
    }

    #[tokio::test]
    async fn a_hung_request_cannot_hold_shutdown_past_its_limit() {
        assert!(stop_with_a_hung_request(1).await);
    }

    #[tokio::test]
    async fn a_zero_shutdown_limit_waits_for_requests() {
        assert!(!stop_with_a_hung_request(0).await);
    }

    #[cfg(feature = "queue")]
    #[tokio::test]
    async fn nothing_to_run_is_an_error() {
        assert!(run_until(None, None, &local(), async {}).await.is_err());
    }

    #[cfg(feature = "queue")]
    #[tokio::test]
    async fn a_server_alone_stops_when_told() {
        run_until(Some(Router::new()), None, &local(), async {})
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn shutdown_signal_installs_handlers_and_waits() {
        let task = tokio::spawn(shutdown_signal());
        tokio::task::yield_now().await;
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(!task.is_finished());
        task.abort();
    }

    #[cfg(feature = "queue")]
    #[tokio::test]
    async fn run_variants_and_queue_shutdown_paths_work_without_postgres() {
        let config = local();
        assert!(run(None, None, &config).await.is_err());
        assert!(
            run_once_migrated(None, None, &config, &crate::health::Checks::new())
                .await
                .is_err()
        );

        let queue = Arc::new(Queue::unreachable());
        queue.pool().close().await;

        // Worker-only run stops immediately when `stop` resolves.
        run_until(None, Some(queue.clone()), &config, async {})
            .await
            .unwrap();

        // Worker held back for migrations exits cleanly if `stop` arrives first.
        run_after(
            None,
            Some(queue.clone()),
            &config,
            async {},
            std::future::pending(),
        )
        .await
        .unwrap();

        // Server + worker stops the job loops if binding fails.
        let bad = Server {
            port: 1,
            binding: "256.0.0.1".to_string(),
            ..local()
        };
        assert!(
            run_until(
                Some(Router::new()),
                Some(queue),
                &bad,
                std::future::pending()
            )
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn proxy_protocol_without_header_timeout_accepts_request() {
        let no_timeout_port = free_port().await;
        let proxy_cfg = Server {
            port: no_timeout_port,
            binding: "127.0.0.1".to_string(),
            header_read_timeout_seconds: 0,
            proxy_protocol_from: vec!["127.0.0.1/32".parse().unwrap()],
            ..local()
        };
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let proxy_server = tokio::spawn(async move {
            let _ = bind_and_serve(hello(), &proxy_cfg, async move {
                let _ = stop_rx.await;
            })
            .await;
        });
        let mut connected = None;
        for _ in 0_i32..50_i32 {
            if let Ok(stream) = TcpStream::connect(("127.0.0.1", no_timeout_port)).await {
                connected = Some(stream);
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let mut stream = connected.unwrap();
        stream
            .write_all(b"PROXY TCP4 203.0.113.9 127.0.0.1 40000 80\r\nGET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        assert!(response(&mut stream).await.ends_with("hello"));
        // Also hold a second connection open with no PROXY header while shutdown fires.
        let _silent = TcpStream::connect(("127.0.0.1", no_timeout_port))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        let _ = stop_tx.send(());
        let _ = proxy_server.await;

        // Binding an internal port already in use returns an error.
        let taken = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let taken_port = taken.local_addr().unwrap().port();
        let busy = Server {
            port: 0,
            internal_port: Some(taken_port),
            ..local()
        };
        assert!(
            bind_and_serve(Router::new(), &busy, async {})
                .await
                .is_err()
        );
        drop(taken);
    }

    #[tokio::test]
    async fn survive_returns_on_ok_and_waits_forever_on_signal_install_error() {
        survive("SIGTERM", Ok(())).await;
        let result = tokio::time::timeout(
            Duration::from_millis(20),
            survive("SIGTERM", Err(std::io::Error::other("no signal"))),
        )
        .await;
        assert!(result.is_err(), "an install error must stay pending");
    }

    #[tokio::test]
    async fn tracker_tracked_body_and_abort_on_drop_preserve_contracts() {
        use std::task::Poll;
        use tokio::io::{AsyncReadExt as _, AsyncWrite as _, AsyncWriteExt as _};

        // 1) `Tracker::wrote(Ok(0))` does not clear an active send-stall deadline; `Ok(1)` does.
        let limits = Limits::from(&Server {
            send_stall_timeout_seconds: 5,
            ..local()
        });
        let tracker = Tracker::new(limits);
        let mut rx = tracker.phase.subscribe();
        tracker.serving();
        let _ = rx.borrow_and_update();
        tracker.blocked();
        assert!(rx.has_changed().unwrap());
        let Phase::Serving(first_deadline) = *rx.borrow_and_update() else {
            panic!("expected Serving phase");
        };
        assert!(first_deadline.is_some());
        // A later `blocked()` must not modify the earlier deadline.
        tracker.blocked();
        assert!(!rx.has_changed().unwrap());
        tracker.wrote(&Poll::Ready(Ok(0)));
        assert_eq!(
            match *rx.borrow() {
                Phase::Serving(deadline) => deadline,
                _ => panic!("expected Serving phase"),
            },
            first_deadline
        );
        tracker.wrote(&Poll::Ready(Ok(1)));
        assert!(matches!(*rx.borrow(), Phase::Serving(None)));

        // 2) `Tracked` delegates `is_write_vectored` and `poll_shutdown` to its `TcpStream`.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (client, server_accept) = tokio::join!(TcpStream::connect(addr), listener.accept());
        let client = client.unwrap();
        let (mut peer, _) = server_accept.unwrap();
        let sem = Arc::new(Semaphore::new(1));
        let mut wrapped = Tracked {
            stream: client,
            tracker: tracker.clone(),
            _slot: sem.acquire_owned().await.unwrap(),
            _serving: watch::channel(false).1,
            _open: ConnectionGuard::enter(),
        };
        assert!(wrapped.is_write_vectored());
        wrapped.shutdown().await.unwrap();
        let mut buf = [0_u8; 8];
        let n = tokio::time::timeout(Duration::from_millis(200), peer.read(&mut buf))
            .await
            .expect("peer should see EOF after shutdown")
            .unwrap();
        assert_eq!(n, 0);

        // 3) `TrackedBody::size_hint` forwards the inner body's hint.
        let body = TrackedBody {
            body: Body::from("hello"),
            _finished: Finished(tracker),
        };
        assert_eq!(body.size_hint().exact(), Some(5));

        // 4) `AbortOnDrop` aborts its spawned task when dropped.
        let (tx, rx_drop) = tokio::sync::oneshot::channel::<()>();
        let guard = AbortOnDrop(tokio::spawn(async move {
            let _tx = tx;
            std::future::pending::<()>().await;
        }));
        drop(guard);
        assert!(
            tokio::time::timeout(Duration::from_millis(100), rx_drop)
                .await
                .expect("AbortOnDrop should cancel its task promptly")
                .is_err()
        );
    }

    #[tokio::test]
    async fn connection_stats_tracks_open_connections_and_limit_waits() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let limits = Limits::new(5, 5, 5, 1);
        let router = Router::new().route("/ok", axum::routing::get(|| async { "ok" }));
        let server = tokio::spawn(accept_until(router, listener, limits, async move {
            let _ = stop_rx.await;
        }));

        let before = connection_stats();
        let mut first = TcpStream::connect(addr).await.unwrap();
        // Wait briefly for the accept loop to spawn the first connection and hit the 1-slot cap.
        let mut observed_open = false;
        let mut observed_wait = false;
        let second = TcpStream::connect(addr).await.unwrap();
        for _ in 0..40_u8 {
            let snap = connection_stats();
            if snap.open > before.open {
                observed_open = true;
            }
            if snap.limit_waits > before.limit_waits {
                observed_wait = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(observed_open, "expected open connection gauge to rise");
        assert!(
            observed_wait,
            "expected limit_waits to increment when max_connections=1 is saturated"
        );

        first.shutdown().await.unwrap();
        drop(first);
        drop(second);
        let _ = stop_tx.send(());
        server.await.unwrap().unwrap();
    }
}
