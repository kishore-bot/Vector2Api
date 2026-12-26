//! A running application.

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;

use v2_transport::{
    Http3, Listeners, Report, Sessions, Stats, TcpOptions, TcpServer, serve_both,
};

use crate::site::Site;

/// Reads the counters of all listeners, from any thread.
pub type StatsReader = Arc<dyn Fn() -> Stats + Send + Sync>;
/// Reads how many QUIC connections are open.
pub type OpenReader = Arc<dyn Fn() -> usize + Send + Sync>;

pub struct Host {
    listeners: Listeners,
    addr: SocketAddr,
    stats: StatsReader,
    open: OpenReader,
}

impl Host {
    /// Opens the port. Must be called inside a Tokio runtime.
    ///
    /// # Errors
    /// The port is taken, or the certificate cannot be used.
    pub async fn start(site: Site) -> io::Result<Self> {
        let Site {
            listen,
            tls,
            limits,
            tcp,
            protocols,
            service,
        } = site;
        let http3 = Http3 {
            listen,
            tls: tls.clone_identity(),
            limits: limits.clone(),
        };
        let (http3, listener) = serve_both(http3, service.clone(), tcp).await?;
        let addr = http3.addr();
        let open = Arc::new(http3.open_connections_reader());
        let udp = http3.stats_reader();
        let Some(listener) = listener else {
            return Ok(Self {
                listeners: Listeners::new(http3, None),
                addr,
                stats: udp,
                open,
            });
        };
        let sessions = Arc::new(Sessions::of(&limits));
        let options = TcpOptions {
            http: true,
            protocols,
        };
        let tcp = TcpServer::serve_on(listener, tls, limits, service, sessions, options)?;
        let over_tcp = tcp.stats_reader();
        Ok(Self {
            listeners: Listeners::new(http3, Some(tcp)),
            addr,
            stats: Arc::new(move || sum(udp(), over_tcp())),
            open,
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn stats(&self) -> StatsReader {
        self.stats.clone()
    }

    pub fn open_connections(&self) -> OpenReader {
        self.open.clone()
    }

    /// Serves until it is told to stop. `stop` waits for the next request to
    /// do so, and says whether there can be another one. The first time, no new
    /// work is taken and what runs is finished. The second time, it is cut off.
    pub async fn run(mut self, mut stop: impl AsyncFnMut() -> bool) -> io::Result<Report> {
        let mut more = true;
        loop {
            tokio::select! {
                report = self.listeners.finished() => return report,
                again = stop(), if more => {
                    more = again;
                    self.listeners.stop();
                }
            }
        }
    }
}

fn sum(a: Stats, b: Stats) -> Stats {
    Stats {
        in_flight: a.in_flight + b.in_flight,
        served: a.served + b.served,
        shed: a.shed + b.shed,
        cancelled: a.cancelled + b.cancelled,
        refused_connections: a.refused_connections + b.refused_connections,
    }
}
