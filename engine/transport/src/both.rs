//! HTTP/3 and TCP on one port. Both hosts start their listeners here: the
//! Python-hosted server and `vector2-server`.

use std::io;
use std::sync::Arc;

use tokio::net::TcpListener;
use v2_runtime::Service;

use crate::{Http3, Listen, Running, Transport};

/// How often port 0 is tried before giving up.
const TRIES: usize = 8;

/// Where TCP listens.
#[derive(Debug)]
pub enum TcpPort {
    /// Nowhere: HTTP/3 only.
    Off,
    /// On the port of HTTP/3.
    Same,
    /// On a socket from `open_tcp_group`.
    Shared(std::net::TcpListener),
}

/// Starts HTTP/3, and TCP as `tcp` says. With port 0
/// the system picks a UDP port that may already be taken on TCP; then this stops
/// and tries again.
///
/// # Errors
/// HTTP/3 cannot start, the TCP port is taken, or port 0 found no port free on both.
pub async fn serve_both(
    http3: Http3,
    service: Arc<dyn Service>,
    tcp: TcpPort,
) -> io::Result<(Running, Option<TcpListener>)> {
    let Http3 {
        listen,
        tls,
        limits,
    } = http3;
    let any_port = match &listen {
        Listen::On(addr) if addr.port() == 0 => Some(*addr),
        _ => None,
    };
    let mut listen = Some(listen);
    for _ in 0..TRIES {
        let Some(next) = listen.take().or_else(|| any_port.map(Listen::On)) else {
            break;
        };
        let http3 = Http3 {
            listen: next,
            tls: tls.clone_identity(),
            limits: limits.clone(),
        };
        let mut running = http3.serve(service.clone())?;
        match tcp {
            TcpPort::Off => return Ok((running, None)),
            TcpPort::Same => {}
            TcpPort::Shared(socket) => {
                socket.set_nonblocking(true)?;
                return Ok((running, Some(TcpListener::from_std(socket)?)));
            }
        }
        match TcpListener::bind(running.addr()).await {
            Ok(listener) => return Ok((running, Some(listener))),
            Err(e) if e.kind() == io::ErrorKind::AddrInUse && any_port.is_some() => {
                // Nothing has connected yet, so stop at once.
                running.stop();
                running.stop();
                let _ = running.finished().await;
            }
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AddrInUse,
        "no free port for both HTTP/3 and TCP",
    ))
}
