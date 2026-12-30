//! What a host serves, and where.

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;

use v2_config::{Config, LimitSettings, ServerSettings};
use v2_core::{StartupError, refuse};
use v2_runtime::Service;
use v2_transport::protocol::Protocols;
use v2_transport::{Limits, Listen, TcpPort, Tls};

use crate::dev_cert::dev_certificate;

pub struct Site {
    pub listen: Listen,
    pub tls: Tls,
    pub limits: Limits,
    /// Also serve HTTP/1.1 and HTTP/2.
    pub tcp: TcpPort,
    pub protocols: Protocols,
    pub service: Arc<dyn Service>,
}

impl Site {
    /// The site that `[server]` describes. Only dev makes its own certificate.
    pub fn new(
        config: &Config,
        server: &ServerSettings,
        limits: Limits,
        service: Arc<dyn Service>,
    ) -> Result<Self, StartupError> {
        Ok(Self {
            listen: Listen::On(address(server)?),
            tls: certificate(config, server)?,
            limits,
            tcp: match server.http_tcp {
                true => TcpPort::Same,
                false => TcpPort::Off,
            },
            protocols: Protocols::default(),
            service,
        })
    }
}

/// The address that `[server]` asks for.
pub fn address(server: &ServerSettings) -> Result<SocketAddr, StartupError> {
    let ip: IpAddr = match &*server.host {
        "localhost" => IpAddr::from([127, 0, 0, 1]),
        host => match host.parse() {
            Ok(ip) => ip,
            Err(_) => refuse!("vector.toml [server]: host: {host} is not an IP address"),
        },
    };
    Ok(SocketAddr::new(ip, server.port))
}

fn certificate(config: &Config, server: &ServerSettings) -> Result<Tls, StartupError> {
    let (cert, key): (PathBuf, PathBuf) = match (&server.cert, &server.key) {
        (Some(cert), Some(key)) => (cert.clone(), key.clone()),
        (None, None) if config.flavor == "dev" => {
            dev_certificate(&config.folder).map_err(|error| {
                StartupError::new(format!("cannot make the certificate of dev: {error}"))
            })?
        }
        _ => refuse!("vector.toml [server]: set cert and key, both of them"),
    };
    Tls::from_pem_files(&cert, &key)
        .map_err(|error| StartupError::new(format!("cannot use {}: {error}", cert.display())))
}

/// The part of `[limits]` that the network keeps.
pub fn limits(from: &LimitSettings) -> Limits {
    Limits {
        max_connections: from.max_connections,
        tcp_connections: from.tcp_connections,
        tcp_connections_per_address: from.tcp_connections_per_address,
        max_streams_per_connection: from.max_streams_per_connection,
        max_inflight: from.max_inflight,
        max_live: from.max_live,
        session_send_messages: from.session_send_messages,
        session_send_bytes: from.session_send_bytes,
        max_memory: from.max_memory,
        max_header_bytes: from.max_header_bytes,
        max_body_bytes: from.max_body_bytes,
        handshake_timeout: from.handshake_timeout,
        idle_timeout: from.idle_timeout,
        connection_lifetime: Limits::default().connection_lifetime,
        request_deadline: from.request_deadline,
        write_timeout: from.write_timeout,
        drain: from.drain,
    }
}
