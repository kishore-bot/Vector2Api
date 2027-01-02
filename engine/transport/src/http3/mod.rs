//! HTTP/3 server: the UDP socket, new connections and the graceful stop.

mod body;
mod connection;
mod quic;
mod request;
mod shared;
mod write;

use std::future::pending;
use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use bytes::Bytes;
use h3::error::Code;
use h3::server::RequestStream;
use quinn::{Endpoint, EndpointConfig, TokioRuntime, VarInt};
use socket2::{Domain, Protocol, Socket, Type};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};
use v2_runtime::Service;

use self::connection::connection;
pub(crate) use self::quic::{BidiStream, ClientGone};
use self::shared::{Shared, watch_memory};
use crate::addresses::OpenAddresses;
use crate::group::{Seat, SeatIds};
use crate::session::Sessions;
use crate::{Limits, Phase, Report, Running, Tls, Transport};

type Stream = RequestStream<BidiStream<Bytes>, Bytes>;

/// The stream that the client of a session opened, not yet read.
pub(crate) struct DataStream {
    pub(crate) stream: BidiStream<Bytes>,
    /// Completes when the client has all that was written and finished.
    pub(crate) delivered: ClientGone,
}

/// HTTP/3 over QUIC. There is no TCP fallback: when UDP is blocked, clients
/// get a timeout instead of a silent downgrade.
pub struct Http3 {
    pub listen: Listen,
    pub tls: Tls,
    pub limits: Limits,
}

/// Where a server receives its packets.
#[derive(Debug)]
pub enum Listen {
    /// Port 0 picks a free one.
    On(SocketAddr),
    /// One of the sockets from `open_group`, in its order.
    Shared(UdpSocket, Seat),
}

impl Transport for Http3 {
    fn serve(self, service: Arc<dyn Service>) -> io::Result<Running> {
        let Self {
            listen,
            tls,
            limits,
        } = self;
        let mut endpoint = EndpointConfig::new(Arc::new(tls.reset_key()));
        let mut config = quinn::ServerConfig::with_crypto(tls.into_quic()?);
        let mut transport = quic_settings(&limits)?;
        // A session has no ping of its own: QUIC keeps a quiet one alive.
        if service.has_sessions() && !limits.idle_timeout.is_zero() {
            transport.keep_alive_interval(Some(limits.idle_timeout / 2));
        }
        if service.has_sessions() {
            // WebTransport announces datagrams. Nothing reads them, so little is kept.
            transport.datagram_receive_buffer_size(Some(16 * 1024));
        }
        config.transport_config(Arc::new(transport));
        let socket = match listen {
            Listen::On(addr) => bind(addr, false)?,
            Listen::Shared(socket, seat) => {
                endpoint.cid_generator(move || Box::new(SeatIds(seat)));
                socket
            }
        };
        let endpoint = Arc::new(Endpoint::new(
            endpoint,
            Some(config),
            socket,
            Arc::new(TokioRuntime),
        )?);
        let addr = endpoint.local_addr()?;
        let pulse = service.pulse().cloned();
        let shared = Arc::new(Shared {
            service,
            pulse,
            authenticated: Arc::new(Sessions::of_requests(&limits)),
            limits,
            event_sessions: OnceLock::new(),
            in_flight: AtomicUsize::new(0),
            served: AtomicU64::new(0),
            shed: AtomicU64::new(0),
            cancelled: AtomicU64::new(0),
            refused: AtomicU64::new(0),
            memory_full: AtomicBool::new(false),
            memory_bytes: AtomicU64::new(0),
        });
        if shared.limits.max_memory.is_some() || shared.pulse.is_some() {
            shared.check_memory();
            tokio::spawn(watch_memory(Arc::downgrade(&shared)));
        }
        let (phase, watcher) = watch::channel(Phase::Run);
        let for_stats = shared.clone();
        Ok(Running {
            addr,
            phase,
            stats: Arc::new(move || for_stats.stats()),
            endpoint: Arc::downgrade(&endpoint),
            task: tokio::spawn(run(endpoint, shared, watcher)),
        })
    }
}

/// The limits of a QUIC connection, also for a protocol with its own listener.
pub fn quic_settings(limits: &Limits) -> io::Result<quinn::TransportConfig> {
    let mut quic = quinn::TransportConfig::default();
    quic.max_concurrent_bidi_streams(limits.max_streams_per_connection.into())
        // HTTP/3 clients need three: control and two QPACK streams.
        .max_concurrent_uni_streams(8u32.into())
        // Upper bounds for the memory that one client can make us hold.
        .stream_receive_window((256u32 * 1024).into())
        .receive_window((1024u32 * 1024).into())
        .send_window(1024 * 1024)
        .max_idle_timeout(Some(
            limits.idle_timeout.try_into().map_err(io::Error::other)?,
        ));
    Ok(quic)
}

/// `shared` lets other sockets of this user open the same port.
pub fn bind(addr: SocketAddr, shared: bool) -> io::Result<UdpSocket> {
    let socket = Socket::new(Domain::for_address(addr), Type::DGRAM, Some(Protocol::UDP))?;
    // Larger buffers absorb bursts. Linux lowers the value to its own limit.
    socket.set_recv_buffer_size(4 << 20)?;
    socket.set_send_buffer_size(4 << 20)?;
    #[cfg(unix)]
    socket.set_reuse_port(shared)?;
    #[cfg(not(unix))]
    if shared {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "several processes on one UDP port need Linux or another Unix",
        ));
    }
    socket
        .bind(&addr.into())
        .map_err(|e| io::Error::new(e.kind(), format!("cannot listen on UDP {addr}: {e}")))?;
    Ok(socket.into())
}

/// Waits until the server is in `wanted` or a later phase.
pub(crate) async fn reached(phase: &mut watch::Receiver<Phase>, wanted: Phase) {
    if phase.wait_for(|now| *now >= wanted).await.is_err() && wanted == Phase::Stop {
        // `Running` was dropped. That asks for a graceful stop, not a hard one.
        pending::<()>().await;
    }
}

async fn run(
    endpoint: Arc<Endpoint>,
    shared: Arc<Shared>,
    mut phase: watch::Receiver<Phase>,
) -> Report {
    let mut connections = JoinSet::new();
    let addresses = Arc::new(OpenAddresses::default());
    loop {
        tokio::select! {
            () = reached(&mut phase, Phase::Drain) => break,
            Some(incoming) = endpoint.accept() => {
                let open = connections.len();
                let max = shared.limits.max_connections;
                let peer = incoming.remote_address().ip();
                // As over TCP: a trusted proxy carries many users, so only the total limit applies.
                let limit = if shared.service.trusts_proxy(peer) {
                    usize::MAX
                } else {
                    shared.limits.tcp_connections_per_address
                };
                let held = addresses.held(peer);
                let seat = if open < max { addresses.open(peer, limit) } else { None };
                match seat {
                    None => {
                        shared.refused.fetch_add(1, Relaxed);
                        incoming.refuse();
                    }
                    // Makes the client repeat its request from the same
                    // address, so forged addresses cannot fill the server. It
                    // applies when the server is half full, or when this
                    // address already holds half its own limit.
                    Some(_) if (open >= max / 2 || held >= limit / 2) && incoming.may_retry() => {
                        let _ = incoming.retry();
                    }
                    Some(seat) => {
                        connections.spawn(connection(incoming, shared.clone(), phase.clone(), seat));
                    }
                }
            }
            Some(_) = connections.join_next() => {}
        }
    }
    let give_up = sleep(shared.limits.drain);
    tokio::pin!(give_up);
    let cut_off = loop {
        tokio::select! {
            ended = connections.join_next() => if ended.is_none() {
                break 0;
            },
            Some(incoming) = endpoint.accept() => incoming.refuse(),
            () = &mut give_up => break shared.in_flight.load(Relaxed),
            () = reached(&mut phase, Phase::Stop) => break shared.in_flight.load(Relaxed),
        }
    };
    endpoint.close(close_code(), b"server stopped");
    connections.shutdown().await;
    // Gives the close message time to leave. Clients that miss it time out.
    let _ = timeout(Duration::from_secs(1), endpoint.wait_idle()).await;
    Report { cut_off }
}

fn close_code() -> VarInt {
    VarInt::from_u64(Code::H3_NO_ERROR.value()).expect("a small constant")
}
