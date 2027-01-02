//! Network side of Vector2API. `Http3` serves an application over QUIC.
//!
//! Every queue and count has a limit, and every wait has a deadline.

// Printing does not panic when the reader is gone or the disk of the log is full.
#[path = "../../cli/src/quiet.rs"]
#[macro_use]
mod quiet;

mod addresses;
mod both;
mod client;
mod finishing;
mod flowing;
mod group;
mod h1_head;
mod http3;
mod live;
pub mod protocol;
mod session;
pub mod redis_rates;
#[cfg(target_os = "linux")]
pub mod shared_rates;
#[cfg(target_os = "linux")]
pub mod shared_replay;
mod tcp;
mod tls;
mod watched;
mod websocket;
mod webtransport;

use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Weak};
use std::time::Duration;

use tokio::sync::watch;
use tokio::task::JoinHandle;
use v2_runtime::Service;

pub use both::{TcpPort, serve_both};
pub use client::{call, call_bounded};
pub use group::{MAX_SEATS, Seat, open_group, open_tcp_group};
pub use http3::{Http3, Listen, bind, quic_settings};
pub use v2_beneath::{cpu_ns, memory_bytes as resident_memory};
pub use session::Sessions;
pub use tcp::{Listeners, TcpOptions, TcpServer};
pub use tls::Tls;

/// On a listener of services only, each request carries the certificate of the
/// peer under this name, as base64 of its DER form. The server writes it.
pub const PEER_CERTIFICATE: &str = "v2-peer-certificate";

/// A protocol that can serve an application.
pub trait Transport {
    /// Starts serving. Must be called inside a Tokio runtime.
    fn serve(self, service: Arc<dyn Service>) -> io::Result<Running>;
}

#[derive(Debug, Clone)]
pub struct Limits {
    /// More connections are refused. From half of this, clients must first
    /// prove that they own their address.
    pub max_connections: usize,
    /// Open TCP connections (HTTP/1.1, HTTP/2, WebSocket) in all. More are
    /// refused and counted. Each one holds a file descriptor, so the process
    /// limit must be above this too.
    pub tcp_connections: usize,
    /// Open connections from one address. TCP and HTTP/3 each count their own
    /// (an IPv6 /64 counts as one). A trusted proxy is not limited here: its
    /// users have seats of their own.
    pub tcp_connections_per_address: usize,
    pub max_streams_per_connection: u32,
    /// Requests being worked on. More get 503 with `retry-after`.
    /// The last sixteenth is kept for essential routes.
    pub max_inflight: usize,
    /// Live connections at once: server-sent events, WebSocket and WebTransport.
    /// Each kind counts its own.
    pub max_live: usize,
    /// What waits for one client of a session at most, in messages and in
    /// bytes. A handler that sends more waits.
    pub session_send_messages: usize,
    pub session_send_bytes: usize,
    /// Resident memory in bytes. Above it, only essential routes get work.
    pub max_memory: Option<u64>,
    /// Size of all request headers. More gets 431.
    pub max_header_bytes: u64,
    /// More gets 413.
    pub max_body_bytes: usize,
    /// How long a new connection may take to finish its TLS handshake, and
    /// to send its first request head.
    pub handshake_timeout: Duration,
    /// How long an idle connection stays open: between HTTP/1.1 requests, and
    /// on HTTP/2 and QUIC. Zero turns the idle limit off.
    pub idle_timeout: Duration,
    /// After this time a TCP connection takes no new request. What runs on it ends
    /// as it would, and then the connection is closed.
    pub connection_lifetime: Duration,
    /// From the first byte until the handler must have answered.
    pub request_deadline: Duration,
    /// How long a client may take to read one response.
    pub write_timeout: Duration,
    /// How long a graceful stop waits for running requests.
    pub drain: Duration,
}

impl Limits {
    /// How often a live stream in which nothing happens sends its quiet line: well
    /// before the idle limit ends it. Without that limit the line still comes, for
    /// the proxies on the way.
    pub(crate) fn quiet_pause(&self) -> Duration {
        match self.idle_timeout {
            idle if idle.is_zero() => Duration::from_secs(10),
            idle => idle / 3,
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_connections: 10_000,
            tcp_connections: 1_024,
            tcp_connections_per_address: 256,
            max_streams_per_connection: 100,
            max_inflight: 1_024,
            max_live: 64,
            session_send_messages: 64,
            session_send_bytes: 1024 * 1024,
            max_memory: None,
            max_header_bytes: 16 * 1024,
            max_body_bytes: 1024 * 1024,
            handshake_timeout: Duration::from_secs(10),
            idle_timeout: Duration::from_secs(30),
            connection_lifetime: Duration::from_secs(15 * 60),
            request_deadline: Duration::from_secs(30),
            write_timeout: Duration::from_secs(10),
            drain: Duration::from_secs(10),
        }
    }
}

/// Counters since the start.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    pub in_flight: usize,
    /// Responses handed to the network in full.
    pub served: u64,
    /// Requests refused because the server, a unit or a tenant was at its limit.
    pub shed: u64,
    /// Admitted requests that ended without a full response.
    pub cancelled: u64,
    pub refused_connections: u64,
}

/// Result of a shutdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Report {
    /// Requests still running when the drain time ended.
    pub cut_off: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Phase {
    Run,
    Drain,
    Stop,
}

/// A running server. Dropping it starts a graceful stop.
pub struct Running {
    addr: SocketAddr,
    phase: watch::Sender<Phase>,
    task: JoinHandle<Report>,
    stats: Arc<dyn Fn() -> Stats + Send + Sync>,
    endpoint: Weak<quinn::Endpoint>,
}

impl Running {
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn stats(&self) -> Stats {
        (self.stats)()
    }

    /// Reads the counters from any thread, also after the server has ended.
    pub fn stats_reader(&self) -> Arc<dyn Fn() -> Stats + Send + Sync> {
        self.stats.clone()
    }

    /// Counts open HTTP/3 QUIC connections without keeping the endpoint alive.
    pub fn open_connections_reader(&self) -> impl Fn() -> usize + Send + Sync + use<> {
        let endpoint = self.endpoint.clone();
        move || {
            endpoint
                .upgrade()
                .map_or(0, |endpoint| endpoint.open_connections())
        }
    }

    /// First call: take no new work and finish what is running. Second call:
    /// cut off what is left.
    pub fn stop(&self) {
        self.phase.send_modify(|phase| {
            *phase = match phase {
                Phase::Run => Phase::Drain,
                Phase::Drain | Phase::Stop => Phase::Stop,
            }
        });
    }

    /// Waits until the server has ended. Cancel safe.
    pub async fn finished(&mut self) -> io::Result<Report> {
        (&mut self.task).await.map_err(io::Error::other)
    }
}

impl fmt::Debug for Running {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Running").field("addr", &self.addr).finish()
    }
}
