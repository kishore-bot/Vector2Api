//! HTTP/1.1 keep-alive on the TLS TCP listener: reuse, idle close, the
//! per-connection request cap, and the drain on stop.

mod support;

use std::sync::Arc;
use std::time::{Duration, Instant};

use http::Method;
use rustls::pki_types::{CertificateDer, ServerName};
use support::{Identity, LOOPBACK, soon};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use v2_core::{App, Reply, Response, Route};
use v2_transport::{Limits, Sessions, TcpOptions, TcpServer, Tls};

fn ping() -> Route {
    Route::new(Method::GET, "/ping", |_, _| {
        Reply::Now(Response::json(b"\"pong\"".to_vec()))
    })
}

/// Starts the TCP listener, as the hosts do, on a free port.
async fn start(identity: &Identity, limits: Limits) -> (TcpServer, std::net::SocketAddr) {
    let listener = TcpListener::bind(LOOPBACK).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = App::new(vec![ping()]).unwrap();
    let server = TcpServer::serve_on(
        listener,
        Tls::new(vec![identity.cert.clone()], identity.key.clone_key()),
        limits,
        Arc::new(app),
        Arc::new(Sessions::default()),
        TcpOptions {
            http: true,
            websocket_origins: None,
            grpc: None,
            graphql: None,
        },
    )
    .unwrap();
    (server, addr)
}

#[allow(deprecated)] // The ring provider is the one the server uses.
async fn connect(
    addr: std::net::SocketAddr,
    cert: &CertificateDer<'static>,
) -> TlsStream<TcpStream> {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert.clone()).unwrap();
    let mut config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    let socket = TcpStream::connect(addr).await.unwrap();
    let name = ServerName::try_from("localhost").unwrap();
    TlsConnector::from(Arc::new(config))
        .connect(name, socket)
        .await
        .unwrap()
}

/// Sends one GET on an open connection and reads its whole answer. Returns
/// the status line and the header block (lower case).
async fn get(stream: &mut TlsStream<TcpStream>) -> (String, String) {
    stream
        .write_all(b"GET /ping HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await
        .unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let byte = stream.read_u8().await.unwrap();
        head.push(byte);
    }
    let text = String::from_utf8(head).unwrap().to_ascii_lowercase();
    let length = text
        .lines()
        .find_map(|line| line.strip_prefix("content-length: "))
        .map(|value| value.trim().parse::<usize>().unwrap())
        .expect("the answer has a length");
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await.unwrap();
    assert_eq!(body, b"\"pong\"");
    let status = text.lines().next().unwrap().to_owned();
    (status, text)
}

/// True when the server has closed the connection.
async fn closed_within(stream: &mut TlsStream<TcpStream>, limit: Duration) -> bool {
    let mut byte = [0; 1];
    match tokio::time::timeout(limit, stream.read(&mut byte)).await {
        Ok(Ok(0)) | Ok(Err(_)) => true,
        Ok(Ok(_)) => false,
        Err(_) => false,
    }
}

#[tokio::test]
async fn two_requests_reuse_one_connection() {
    let identity = Identity::new();
    let (server, addr) = start(&identity, Limits::default()).await;
    let mut stream = connect(addr, &identity.cert).await;
    let (first, _) = soon(get(&mut stream)).await;
    let (second, _) = soon(get(&mut stream)).await;
    assert!(first.contains("200"), "{first}");
    assert!(second.contains("200"), "{second}");
    drop(stream);
    drop(server);
}

#[tokio::test]
async fn an_idle_connection_is_closed_after_idle_timeout() {
    let identity = Identity::new();
    let limits = Limits {
        idle_timeout: Duration::from_millis(300),
        ..Limits::default()
    };
    let (server, addr) = start(&identity, limits).await;
    let mut stream = connect(addr, &identity.cert).await;
    soon(get(&mut stream)).await;
    let started = Instant::now();
    assert!(
        closed_within(&mut stream, Duration::from_secs(5)).await,
        "an idle keep-alive connection must be closed"
    );
    assert!(started.elapsed() < Duration::from_secs(4));
    drop(server);
}

#[tokio::test]
async fn the_request_cap_sends_connection_close() {
    let identity = Identity::new();
    let (server, addr) = start(&identity, Limits::default()).await;
    let mut stream = connect(addr, &identity.cert).await;
    for number in 1..=1_000u32 {
        let (status, head) = soon(get(&mut stream)).await;
        assert!(status.contains("200"), "{status}");
        if number < 1_000 {
            assert!(
                !head.contains("connection: close"),
                "request {number}: {head}"
            );
        } else {
            assert!(head.contains("connection: close"), "last request: {head}");
        }
    }
    assert!(
        closed_within(&mut stream, Duration::from_secs(5)).await,
        "the connection must end after the capped answer"
    );
    drop(server);
}

#[tokio::test]
async fn a_drain_closes_idle_connections_and_stops_accepting() {
    let identity = Identity::new();
    let (server, addr) = start(&identity, Limits::default()).await;
    let mut stream = connect(addr, &identity.cert).await;
    soon(get(&mut stream)).await;
    drop(server);
    assert!(
        closed_within(&mut stream, Duration::from_secs(5)).await,
        "an open idle connection must close during the drain"
    );
    // The listener closes with the drain, so new connections are refused.
    assert!(
        TcpStream::connect(addr).await.is_err(),
        "the listener must stop accepting"
    );
}
