//! The other services as the caller sees them: connections that stay open, and
//! for each address how busy and how healthy it is.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::Uri;
use http_body_util::Full;
use hyper::client::conn::http2::{Builder, SendRequest};
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use ring::rand::{SecureRandom, SystemRandom};
use rustls::ClientConfig;
use rustls::pki_types::ServerName;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

/// Failures in a row that open the breaker of an address.
const FAILURES: u32 = 5;
/// How long an open breaker keeps calls away.
const PAUSE: Duration = Duration::from_secs(2);
/// A call earns a tenth of a repeat. Counted in tenths, at most ten repeats.
const COST: u32 = 10;
const SAVED: u32 = 100;
/// What one flow may have on the way.
const FLOW_WINDOW: u32 = 64 * 1024 - 1;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One open connection, and the contracts whose description was compared on it.
#[derive(Clone)]
pub struct Conn {
    pub sender: SendRequest<Full<Bytes>>,
    pub checked: Arc<Mutex<HashSet<String>>>,
}

pub struct Address {
    /// `host:port`, also the authority of each request.
    pub authority: String,
    conn: tokio::sync::Mutex<Option<Conn>>,
    /// Flows have a connection of their own: items that a slow reader has not
    /// taken fill its window, and never that of the calls.
    flow_conn: tokio::sync::Mutex<Option<Conn>>,
    pub inflight: AtomicUsize,
    failures: AtomicU32,
    open_until: Mutex<Option<Instant>>,
}

pub struct Peer {
    /// Also the name that its certificate must have, whatever the url says.
    pub name: String,
    addresses: Vec<Arc<Address>>,
    pub inflight: AtomicUsize,
    /// Flows that are read from it now.
    pub flows: AtomicUsize,
    repeats: AtomicU32,
}

impl Peer {
    pub fn new(name: String, urls: &[String]) -> Result<Self, String> {
        let mut addresses = Vec::new();
        for url in urls {
            let parsed = url.parse::<Uri>().ok().filter(|one| one.scheme_str() == Some("https"));
            let parts = parsed.as_ref().and_then(|one| Some((one.host()?, one.port_u16()?)));
            let Some((host, port)) = parts else {
                return Err(format!("write url of {name} as https://host:port, not {url}"));
            };
            addresses.push(Arc::new(Address {
                authority: format!("{host}:{port}"),
                conn: tokio::sync::Mutex::new(None),
                flow_conn: tokio::sync::Mutex::new(None),
                inflight: AtomicUsize::new(0),
                failures: AtomicU32::new(0),
                open_until: Mutex::new(None),
            }));
        }
        Ok(Self {
            name,
            addresses,
            inflight: AtomicUsize::new(0),
            flows: AtomicUsize::new(0),
            repeats: AtomicU32::new(SAVED),
        })
    }

    /// Every call adds a tenth of a repeat.
    pub fn earn(&self) {
        let _ = self.repeats.try_update(Relaxed, Relaxed, |saved| (saved < SAVED).then_some(saved + 1));
    }

    /// Whether one more repeat keeps the repeats at a tenth of the calls.
    pub fn may_repeat(&self) -> bool {
        self.repeats
            .try_update(Relaxed, Relaxed, |saved| saved.checked_sub(COST))
            .is_ok()
    }

    /// The less busy of two random healthy addresses. None: every breaker is open.
    pub fn pick(&self) -> Option<Arc<Address>> {
        let now = Instant::now();
        let healthy: Vec<_> = self.addresses.iter().filter(|one| one.healthy(now)).collect();
        if healthy.len() < 2 {
            return healthy.first().map(|one| Arc::clone(one));
        }
        let mut random = [0; 2];
        SystemRandom::new().fill(&mut random).ok()?;
        let first = usize::from(random[0]) % healthy.len();
        // Always another one than the first.
        let second = (first + 1 + usize::from(random[1]) % (healthy.len() - 1)) % healthy.len();
        let (a, b) = (healthy[first], healthy[second]);
        let less = match a.inflight.load(Relaxed) <= b.inflight.load(Relaxed) {
            true => a,
            false => b,
        };
        Some(Arc::clone(less))
    }
}

impl Address {
    fn healthy(&self, now: Instant) -> bool {
        lock(&self.open_until).is_none_or(|until| now >= until)
    }

    pub fn worked(&self) {
        self.failures.store(0, Relaxed);
        *lock(&self.open_until) = None;
    }

    /// After the pause one failure opens it again, one success closes it.
    pub fn failed(&self) {
        if self.failures.fetch_add(1, Relaxed) + 1 >= FAILURES {
            *lock(&self.open_until) = Some(Instant::now() + PAUSE);
        }
    }

    /// The open connection, or a new one. An error means nothing was sent.
    /// `flows`: the connection of flows, with room for this many.
    pub async fn connect(&self, peer: &str, tls: &Arc<ClientConfig>, flows: Option<usize>) -> Result<Conn, String> {
        let slot = if flows.is_some() { &self.flow_conn } else { &self.conn };
        let mut held = slot.lock().await;
        if let Some(conn) = held.as_ref().filter(|conn| !conn.sender.is_closed()) {
            return Ok(conn.clone());
        }
        let no = |why: String| format!("no connection to {peer} at {}: {why}", self.authority);
        let tcp = TcpStream::connect(&*self.authority).await.map_err(|e| no(e.to_string()))?;
        let _ = tcp.set_nodelay(true);
        // The name of the service, not the host of the url: the certificate of
        // another service of the app must not pass for this one.
        let name = ServerName::try_from(peer.to_owned()).map_err(|e| no(e.to_string()))?;
        let stream = TlsConnector::from(Arc::clone(tls))
            .connect(name, tcp)
            .await
            .map_err(|e| no(e.to_string()))?;
        let mut builder = Builder::new(TokioExecutor::new());
        builder
            .timer(TokioTimer::new())
            .keep_alive_interval(Duration::from_secs(10))
            .keep_alive_timeout(Duration::from_secs(10));
        if let Some(flows) = flows {
            // Room for every flow, so a stalled one does not stop the others.
            let windows = u32::try_from(flows + 1).unwrap_or(u32::MAX).saturating_mul(FLOW_WINDOW);
            builder
                .initial_stream_window_size(FLOW_WINDOW)
                .initial_connection_window_size(windows.min(i32::MAX as u32));
        }
        let (sender, connection) = builder
            .handshake(TokioIo::new(stream))
            .await
            .map_err(|e| no(e.to_string()))?;
        tokio::spawn(connection);
        let conn = Conn {
            sender,
            checked: Arc::default(),
        };
        *held = Some(conn.clone());
        Ok(conn)
    }
}
