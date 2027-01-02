//! HTTP/3 and TCP on one port. Both hosts start their listeners here: the
//! Python-hosted server and `vector2-server`.

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;

use ring::rand::{SecureRandom, SystemRandom};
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
/// and tries others.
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
    let mut last = None;
    for _ in 0..TRIES {
        let Some(next) = listen.take().or_else(|| any_port.map(|addr| Listen::On(elsewhere(addr)))) else {
            break;
        };
        let http3 = Http3 {
            listen: next,
            tls: tls.clone_identity(),
            limits: limits.clone(),
        };
        let mut running = match http3.serve(service.clone()) {
            Ok(running) => running,
            // Only a port that was chosen here: a first failure is told as it is.
            Err(e) if last.is_some() && another_port_helps(e.kind()) => {
                last = Some(e);
                continue;
            }
            Err(e) => return Err(e),
        };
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
            Err(e) if any_port.is_some() && another_port_helps(e.kind()) => {
                last = Some(e);
                // Nothing has connected yet, so stop at once.
                running.stop();
                running.stop();
                let _ = running.finished().await;
            }
            Err(e) => return Err(e),
        }
    }
    let why = last.map_or_else(String::new, |error| format!(": {error}"));
    Err(io::Error::new(
        io::ErrorKind::AddrInUse,
        format!("no free port for both HTTP/3 and TCP{why}"),
    ))
}

/// The system chose a port that is free for UDP. For TCP it may be taken, or Windows
/// keeps it back (error 10013: Hyper-V and others hold whole ranges of ports).
fn another_port_helps(kind: io::ErrorKind) -> bool {
    kind == io::ErrorKind::AddrInUse || (cfg!(windows) && kind == io::ErrorKind::PermissionDenied)
}

/// Any of the ports that are free for use (RFC 6335, section 6). The system gives one
/// after the other, and Windows keeps back hundreds in a row: asking it again and again
/// can end inside the same row.
fn elsewhere(mut addr: SocketAddr) -> SocketAddr {
    let mut bytes = [0; 2];
    // Without random numbers the system chooses again.
    if SystemRandom::new().fill(&mut bytes).is_ok() {
        addr.set_port(u16::from_ne_bytes(bytes) | 0xC000);
    }
    addr
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_try_is_far_from_the_last_one() {
        let any: SocketAddr = "127.0.0.1:0".parse().unwrap();
        let ports: Vec<u16> = (0..200).map(|_| elsewhere(any).port()).collect();
        assert!(ports.iter().all(|port| *port >= 49152));
        assert!(ports.iter().max().unwrap() - ports.iter().min().unwrap() > 8000, "{ports:?}");
    }

    #[test]
    fn a_port_that_is_taken_or_kept_back_by_windows_is_tried_again_elsewhere() {
        assert!(another_port_helps(io::ErrorKind::AddrInUse));
        assert_eq!(another_port_helps(io::ErrorKind::PermissionDenied), cfg!(windows));
        assert!(!another_port_helps(io::ErrorKind::AddrNotAvailable));
        assert_eq!(io::Error::from_raw_os_error(if cfg!(windows) { 10013 } else { 13 }).kind(), io::ErrorKind::PermissionDenied);
    }
}
