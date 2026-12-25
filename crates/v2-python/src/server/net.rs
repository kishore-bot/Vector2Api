//! The network thread, and what the asyncio thread holds of it.

use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use v2_core::App;
use v2_transport::{
    GraphqlPlan, GrpcPlan, Http3, Listeners, Sessions, Stats, TcpOptions, TcpPort, TcpServer,
    WebTransport, serve_both,
};

use crate::inbox::{Inbox, Message};

pub(super) struct Net {
    pub(super) thread: JoinHandle<Option<usize>>,
    pub(super) stop: UnboundedSender<()>,
    pub(super) stats: StatsReader,
    pub(super) activity: ActivityReader,
}

impl Net {
    pub(super) fn close(self) -> (Option<usize>, Stats) {
        let _ = self.stop.send(());
        let _ = self.stop.send(());
        drop(self.stop);
        (self.thread.join().ok().flatten(), (self.stats)())
    }
}

type StatsReader = Arc<dyn Fn() -> Stats + Send + Sync>;

type ActivityReader = Box<dyn Fn() -> (usize, usize) + Send + Sync>;

pub(super) struct Upgrades {
    pub(super) websocket_origins: Option<Vec<String>>,
    pub(super) webtransport_port: Option<u16>,
    pub(super) http_tcp: bool,
    /// The listening socket of this worker, when several share the port.
    pub(super) tcp_socket: Option<std::net::TcpListener>,
    pub(super) grpc: Option<GrpcPlan>,
    pub(super) graphql: Option<GraphqlPlan>,
}

type NetStarted = mpsc::Sender<std::io::Result<(u16, Option<u16>, StatsReader, ActivityReader)>>;

pub(super) fn net_thread(
    http3: Http3,
    app: App,
    mut stops: UnboundedReceiver<()>,
    started: NetStarted,
    inbox: &Arc<Inbox>,
    upgrades: Upgrades,
) -> Option<usize> {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            let _ = started.send(Err(e));
            return None;
        }
    };
    let metrics_owner = Arc::new(runtime.metrics());
    let metrics = Arc::downgrade(&metrics_owner);
    runtime.spawn(inbox.clone().announce());
    let cut_off = runtime.block_on(async {
        let app = Arc::new(app);
        let tcp = upgrades.http_tcp || upgrades.websocket_origins.is_some();
        let port = match upgrades.tcp_socket {
            Some(socket) => TcpPort::Shared(socket),
            None if tcp => TcpPort::Same,
            None => TcpPort::Off,
        };
        let extras = tcp || upgrades.webtransport_port.is_some();
        let extra = extras.then(|| (http3.tls.clone_identity(), http3.limits.clone()));
        let (running, listener) = match serve_both(http3, app.clone(), port).await {
            Ok(both) => both,
            Err(e) => {
                let _ = started.send(Err(e));
                return None;
            }
        };
        let mut sockets = None;
        let mut webtransport = None;
        if let Some((tls, limits)) = extra {
            let sessions = Arc::new(Sessions::of(&limits));
            let origins = upgrades.websocket_origins.clone().unwrap_or_default();
            if let Some(listener) = listener {
                match TcpServer::serve_on(
                    listener,
                    tls.clone_identity(),
                    limits.clone(),
                    app.clone(),
                    sessions.clone(),
                    TcpOptions {
                        http: upgrades.http_tcp,
                        websocket_origins: upgrades.websocket_origins,
                        grpc: upgrades.grpc,
                        graphql: upgrades.graphql,
                    },
                ) {
                    Ok(listener) => sockets = Some(listener),
                    Err(error) => {
                        let _ = started.send(Err(error));
                        return None;
                    }
                }
            }
            if let Some(port) = upgrades.webtransport_port {
                let address = std::net::SocketAddr::new(running.addr().ip(), port);
                match WebTransport::serve(address, tls, limits, app, sessions, origins) {
                    Ok(listener) => webtransport = Some(listener),
                    Err(error) => {
                        let _ = started.send(Err(error));
                        return None;
                    }
                }
            }
        }
        let wt_port = webtransport.as_ref().map(|listener| listener.addr().port());
        let http3_stats = running.stats_reader();
        let stats: StatsReader = if let Some(tcp) = &sockets {
            let tcp_stats = tcp.stats_reader();
            Arc::new(move || {
                let h3 = http3_stats();
                let tcp = tcp_stats();
                Stats {
                    in_flight: h3.in_flight + tcp.in_flight,
                    served: h3.served + tcp.served,
                    shed: h3.shed + tcp.shed,
                    cancelled: h3.cancelled + tcp.cancelled,
                    refused_connections: h3.refused_connections + tcp.refused_connections,
                }
            })
        } else {
            http3_stats
        };
        let open_connections = running.open_connections_reader();
        let activity: ActivityReader = Box::new(move || {
            let tasks = metrics
                .upgrade()
                .map_or(0, |metrics| metrics.num_alive_tasks());
            (open_connections(), tasks)
        });
        let _ = started.send(Ok((running.addr().port(), wt_port, stats, activity)));
        let mut open = true;
        let mut listeners = Listeners::new(running, sockets);
        loop {
            tokio::select! {
                report = listeners.finished() => {
                    return Some(report.map_or(0, |report| report.cut_off));
                }
                stop = stops.recv(), if open => {
                    open = stop.is_some();
                    drop(webtransport.take());
                    listeners.stop();
                }
            }
        }
    });
    // Dropping the runtime drops every request that is left, which queues
    // its cancel message before the final one.
    drop(metrics_owner);
    drop(runtime);
    if let Some(cut_off) = cut_off {
        inbox.push(Message::Stopped(cut_off));
    }
    cut_off
}
