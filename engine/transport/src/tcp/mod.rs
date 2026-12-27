//! TLS listener for HTTP/1.1 and HTTP/2, and for protocols that join it.

mod body;
mod exchange;
mod finish;
mod http1;
mod http2;
mod io;
mod read;
mod requests;

use std::io::Result;
use std::net::{IpAddr, SocketAddr};
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use futures_util::FutureExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{Instant, MissedTickBehavior, interval, sleep, timeout};
use tokio_rustls::TlsAcceptor;
use v2_runtime::Service;

pub use self::exchange::Exchange;
use self::requests::TcpRequests;
use crate::addresses::{AddressSeat, OpenAddresses};
use crate::protocol::Protocols;
use crate::session::Sessions;
use crate::{Limits, Report, Running, Stats, Tls};

const CONNECTION_LIFETIME: Duration = Duration::from_secs(15 * 60);
/// At most one refusal line per period, however many connections are refused.
const REFUSAL_LOG_PERIOD: Duration = Duration::from_secs(60);
const ACCEPT_PAUSE: Duration = Duration::from_millis(50);
/// How long a stop waits for the first request of a connection that has sent none.
const STOP_GRACE: Duration = Duration::from_millis(250);

/// Owns the optional TCP listener and its connections.
///
/// `stop`, or dropping it, starts a drain: no new connection is accepted, and
/// open ones finish their current request and close, for at most `Limits::drain`.
/// The drain needs the runtime, so wait for `finished` before that ends.
pub struct TcpServer {
    state: Arc<State>,
    /// Dropping this wakes the accept loop and every connection.
    closing: Option<watch::Sender<()>>,
    task: JoinHandle<usize>,
    cut_off: Option<usize>,
}

/// What an optional TLS TCP listener speaks.
#[derive(Default)]
pub struct TcpOptions {
    /// Answers the routes over HTTP/1.1 and HTTP/2. Without it, the listener
    /// only takes sessions.
    pub http: bool,
    pub protocols: Protocols,
}

impl TcpServer {
    /// Bind the TLS listener before accepting requests or upgrades.
    pub async fn serve(
        addr: SocketAddr,
        tls: Tls,
        limits: Limits,
        service: Arc<dyn Service>,
        sessions: Arc<Sessions>,
        options: TcpOptions,
    ) -> Result<Self> {
        let listener = TcpListener::bind(addr).await?;
        Self::serve_on(listener, tls, limits, service, sessions, options)
    }

    /// Serve on a listener that is already bound.
    pub fn serve_on(
        listener: TcpListener,
        tls: Tls,
        limits: Limits,
        service: Arc<dyn Service>,
        sessions: Arc<Sessions>,
        options: TcpOptions,
    ) -> Result<Self> {
        let addr = listener.local_addr()?;
        // Only HTTP/2 names the peer on each request, so nothing else is taken.
        let peers_only = tls.takes_peers_only();
        if peers_only && !options.http {
            return Err(std::io::Error::other("a listener for services needs HTTP/2"));
        }
        let mut alpn = Vec::with_capacity(2);
        if options.http {
            alpn.push(b"h2".to_vec());
        }
        if !peers_only {
            alpn.push(b"http/1.1".to_vec());
        }
        let tls = TlsAcceptor::from(Arc::new(tls.into_rustls(alpn)?));
        let requests = options.http.then(|| {
            TcpRequests::new(
                service.clone(),
                limits.clone(),
                addr.port(),
                options.protocols.calls,
            )
        });
        let (closing, stop) = watch::channel(());
        let state = Arc::new(State {
            tls,
            peers_only,
            limits,
            service,
            sessions,
            requests,
            refused: AtomicU64::new(0),
            addresses: Arc::default(),
            stop,
        });
        let task = tokio::spawn(serve(listener, state.clone()));
        Ok(Self {
            state,
            closing: Some(closing),
            task,
            cut_off: None,
        })
    }

    /// First call: accept nothing new and finish what is running. Second call:
    /// cut off what is left.
    pub fn stop(&mut self) {
        if self.closing.take().is_none() && self.cut_off.is_none() && !self.task.is_finished() {
            self.cut_off = Some(self.state.in_flight());
            self.task.abort();
        }
    }

    /// Waits until every connection has ended, after `stop`. Returns how many
    /// requests were cut off. Cancel safe.
    pub async fn finished(&mut self) -> usize {
        if let Some(cut_off) = self.cut_off {
            return cut_off;
        }
        let cut_off = (&mut self.task).await.unwrap_or(0);
        self.cut_off = Some(cut_off);
        cut_off
    }

    /// Reads request and connection counters, including after shutdown.
    pub fn stats_reader(&self) -> Arc<dyn Fn() -> Stats + Send + Sync> {
        let state = self.state.clone();
        Arc::new(move || {
            let mut stats = state.requests.as_ref().map_or(
                Stats {
                    in_flight: 0,
                    served: 0,
                    shed: 0,
                    cancelled: 0,
                    refused_connections: 0,
                },
                TcpRequests::stats,
            );
            stats.refused_connections = state.refused.load(Relaxed);
            stats
        })
    }
}

/// The HTTP/3 server and the optional TCP listener of one app. They stop
/// together, and `finished` waits for both.
pub struct Listeners {
    http3: Running,
    tcp: Option<TcpServer>,
    http3_cut_off: Option<usize>,
}

impl Listeners {
    pub fn new(http3: Running, tcp: Option<TcpServer>) -> Self {
        Self {
            http3,
            tcp,
            http3_cut_off: None,
        }
    }

    /// First call: take no new work and finish what is running. Second call:
    /// cut off what is left.
    pub fn stop(&mut self) {
        self.http3.stop();
        if let Some(tcp) = &mut self.tcp {
            tcp.stop();
        }
    }

    /// Waits until both have ended. Cancel safe.
    pub async fn finished(&mut self) -> Result<Report> {
        let http3 = match self.http3_cut_off {
            Some(cut_off) => cut_off,
            None => self.http3.finished().await?.cut_off,
        };
        self.http3_cut_off = Some(http3);
        let tcp = match &mut self.tcp {
            Some(tcp) => tcp.finished().await,
            None => 0,
        };
        Ok(Report {
            cut_off: http3 + tcp,
        })
    }
}

struct State {
    tls: TlsAcceptor,
    peers_only: bool,
    limits: Limits,
    service: Arc<dyn Service>,
    sessions: Arc<Sessions>,
    requests: Option<TcpRequests>,
    refused: AtomicU64,
    addresses: Arc<OpenAddresses>,
    /// Ends (with an error from `changed`) when the `TcpServer` is dropped.
    stop: watch::Receiver<()>,
}

impl State {
    fn in_flight(&self) -> usize {
        self.requests
            .as_ref()
            .map_or(0, |requests| requests.stats().in_flight)
    }

    /// Ends `STOP_GRACE` after the drain starts.
    async fn stopped(&self) {
        let _ = self.stop.clone().changed().await;
        sleep(STOP_GRACE).await;
    }
}

/// Returns how many requests were cut off when the drain time ended.
async fn serve(listener: TcpListener, state: Arc<State>) -> usize {
    let mut connections = JoinSet::new();
    let mut refusals = RefusalLog::default();
    let measure = state.requests.is_some()
        && (state.limits.max_memory.is_some() || state.service.pulse().is_some());
    let mut memory_tick = interval(Duration::from_millis(250));
    memory_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    if measure {
        sample_memory(&state);
    }
    let mut stop = state.stop.clone();
    loop {
        tokio::select! {
            accept = listener.accept() => {
                let Ok((socket, peer)) = accept else {
                    // Out of file descriptors, or an error of one pending
                    // connection. Neither ends the listener: wait a moment, so
                    // that a full descriptor table does not spin the thread.
                    sleep(ACCEPT_PAUSE).await;
                    continue;
                };
                // A trusted proxy carries many users, so only the total limit applies to it.
                // Its users get their seats per client in the session code.
                let total = connections.len() < state.limits.tcp_connections.min(state.limits.max_connections);
                let limit = if state.service.trusts_proxy(peer.ip()) {
                    usize::MAX
                } else {
                    state.limits.tcp_connections_per_address
                };
                let seat = if total { state.addresses.open(peer.ip(), limit) } else { None };
                let Some(seat) = seat else {
                    state.refused.fetch_add(1, Relaxed);
                    refusals.refused(&state.limits, Instant::now());
                    continue;
                };
                // Send every answer at once. Otherwise the first answer waits about 40 ms
                // for the client to confirm the TLS session tickets.
                let _ = socket.set_nodelay(true);
                let state = state.clone();
                connections.spawn(async move {
                    let _seat: AddressSeat = seat;
                    let _ = AssertUnwindSafe(connection(socket, state, peer.ip())).catch_unwind().await;
                });
            }
            Some(_) = connections.join_next() => {}
            _ = memory_tick.tick(), if measure => sample_memory(&state),
            _ = stop.changed() => break,
        }
    }
    // Stop accepting at once. Open connections get `drain` to finish their
    // current request; those left over are aborted when `connections` drops.
    drop(listener);
    let drained = timeout(state.limits.drain, async {
        while connections.join_next().await.is_some() {}
    })
    .await;
    drained.map_or_else(|_| state.in_flight(), |()| 0)
}

/// Counts refused connections and writes one line for each period, so a flood
/// of them does not flood the log. The metrics have the exact count.
#[derive(Default)]
struct RefusalLog {
    unlogged: u64,
    next: Option<Instant>,
}

impl RefusalLog {
    fn refused(&mut self, limits: &Limits, now: Instant) {
        self.unlogged += 1;
        if self.next.is_some_and(|next| now < next) {
            return;
        }
        eprintln!(
            "vector2: {} TCP connection(s) refused since the last line (tcp_connections {}, tcp_connections_per_address {})",
            self.unlogged, limits.tcp_connections, limits.tcp_connections_per_address,
        );
        self.unlogged = 0;
        self.next = Some(now + REFUSAL_LOG_PERIOD);
    }
}

fn sample_memory(state: &State) {
    if let Some(requests) = &state.requests {
        requests.set_memory_bytes(crate::http3::resident_memory());
    }
}

async fn connection(socket: TcpStream, state: Arc<State>, peer: IpAddr) {
    let limits = &state.limits;
    let tls = tokio::select! {
        tls = timeout(limits.handshake_timeout, state.tls.accept(socket)) => tls,
        () = state.stopped() => return,
    };
    let Ok(Ok(tls)) = tls else {
        return;
    };
    let leaving = timeout(CONNECTION_LIFETIME, async {
        if tls.get_ref().1.alpn_protocol() == Some(b"h2") {
            http2::h2_connection(tls, state.clone(), peer).await;
            None
        } else if state.peers_only {
            None
        } else {
            http1::h1_connection(tls, state.clone(), peer).await
        }
    })
    .await;
    // Outside the lifetime of a connection: a session lasts as long as its client.
    if let Ok(Some(leaving)) = leaving {
        http1::live(leaving, &state).await;
    }
}
