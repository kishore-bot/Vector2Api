//! TCP connection limits: the total and the per-address limit of `Limits`, and
//! what a refused connection counts as. The loopback range is one host per
//! address, so 127.0.0.2 and 127.0.0.3 are other clients for the limit.

mod support;

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use http::Method;
use rustls::pki_types::{CertificateDer, ServerName};
use support::{Identity, LOOPBACK, until};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use v2_core::Response;
use v2_runtime::{App, Reply, Route};
use v2_security::{Network, Proxies};
use v2_transport::{Limits, Sessions, TcpOptions, TcpServer, Tls};

fn ping() -> Route {
    Route::new(Method::GET, "/ping", |_, _| {
        Reply::Now(Response::json(b"\"pong\"".to_vec()))
    })
}

async fn start(identity: &Identity, limits: Limits) -> (TcpServer, SocketAddr) {
    start_app(identity, limits, App::new(vec![ping()]).unwrap()).await
}

async fn start_app(identity: &Identity, limits: Limits, app: App) -> (TcpServer, SocketAddr) {
    let listener = TcpListener::bind(LOOPBACK).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = TcpServer::serve_on(
        listener,
        Tls::new(vec![identity.cert.clone()], identity.key.clone_key()),
        limits,
        Arc::new(app),
        Arc::new(Sessions::default()),
        TcpOptions {
            http: true,
            ..TcpOptions::default()
        },
    )
    .unwrap();
    (server, addr)
}

/// Opens `count` TCP connections from one local address and keeps them.
async fn open(from: IpAddr, to: SocketAddr, count: usize) -> Vec<TcpStream> {
    let mut sockets = Vec::with_capacity(count);
    for _ in 0..count {
        let socket = TcpSocket::new_v4().unwrap();
        socket.bind(SocketAddr::new(from, 0)).unwrap();
        sockets.push(socket.connect(to).await.unwrap());
    }
    sockets
}

async fn tls(stream: TcpStream, cert: &CertificateDer<'static>) -> TlsStream<TcpStream> {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert.clone()).unwrap();
    let mut config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    let name = ServerName::try_from("localhost").unwrap();
    TlsConnector::from(Arc::new(config))
        .connect(name, stream)
        .await
        .unwrap()
}

fn loopback(last: u8) -> IpAddr {
    IpAddr::from([127, 0, 0, last])
}

#[tokio::test]
async fn default_limits_keep_more_than_256_connections() {
    let identity = Identity::new();
    let (mut server, addr) = start(&identity, Limits::default()).await;
    let refused = server.stats_reader();
    // 150 from each of two addresses: 300 open, and no address is near its limit.
    let mut open_sockets = open(loopback(1), addr, 150).await;
    open_sockets.extend(open(loopback(2), addr, 150).await);
    // The last connection is answered, so every one before it was accepted
    // (the accept loop takes them in order).
    let last = open(loopback(3), addr, 1).await.pop().unwrap();
    let mut last = tls(last, &identity.cert).await;
    last.write_all(b"GET /ping HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut answer = Vec::new();
    last.read_to_end(&mut answer).await.unwrap();
    assert!(
        answer.starts_with(b"HTTP/1.1 200"),
        "{}",
        String::from_utf8_lossy(&answer)
    );
    assert_eq!(refused().refused_connections, 0);
    server.stop();
    drop(open_sockets);
    server.finished().await;
}

#[tokio::test]
async fn one_address_is_limited_to_256_by_default() {
    let identity = Identity::new();
    let (mut server, addr) = start(&identity, Limits::default()).await;
    let stats = server.stats_reader();
    // 256 are accepted; the 257th from the same address is refused. It is the
    // last connection, so when it is counted the others were handled.
    let _open_sockets = open(loopback(1), addr, 257).await;
    until(|| stats().refused_connections == 1).await;
    assert_eq!(stats().refused_connections, 1);
    server.stop();
    server.finished().await;
}

#[tokio::test]
async fn a_trusted_proxy_is_not_limited_as_one_client() {
    let identity = Identity::new();
    // The loopback range is the proxy here: its connections carry its users.
    let trusted = vec![Network::parse("127.0.0.0/8").unwrap()];
    let proxies = Proxies::new(trusted, "x-forwarded-for").unwrap();
    let app = App::new(vec![ping()]).unwrap().with_proxies(proxies);
    let (mut server, addr) = start_app(&identity, Limits::default(), app).await;
    let refused = server.stats_reader();
    // 257 from one address: none is refused, and the last one is answered.
    let mut open_sockets = open(loopback(1), addr, 257).await;
    let last = open_sockets.pop().unwrap();
    let mut last = tls(last, &identity.cert).await;
    last.write_all(b"GET /ping HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut answer = Vec::new();
    last.read_to_end(&mut answer).await.unwrap();
    assert!(
        answer.starts_with(b"HTTP/1.1 200"),
        "{}",
        String::from_utf8_lossy(&answer)
    );
    assert_eq!(refused().refused_connections, 0);
    server.stop();
    drop(open_sockets);
    server.finished().await;
}

#[tokio::test]
async fn the_host_rule_holds_for_every_request_of_a_connection() {
    let identity = Identity::new();
    let (mut server, addr) = start(&identity, Limits::default()).await;
    let good = "GET /ping HTTP/1.1\r\nHost: localhost\r\n\r\n";
    for bad in [
        "GET /ping HTTP/1.1\r\n\r\n",
        "GET /ping HTTP/1.1\r\nHost: localhost\r\nHost: other\r\n\r\n",
    ] {
        let socket = open(loopback(2), addr, 1).await.pop().unwrap();
        let mut connection = tls(socket, &identity.cert).await;
        connection.write_all(good.as_bytes()).await.unwrap();
        let mut first = [0; 1024];
        let size = connection.read(&mut first).await.unwrap();
        assert!(first[..size].starts_with(b"HTTP/1.1 200"));
        connection.write_all(bad.as_bytes()).await.unwrap();
        let mut second = [0; 1024];
        let size = connection.read(&mut second).await.unwrap();
        let second = String::from_utf8_lossy(&second[..size]);
        assert!(second.starts_with("HTTP/1.1 400"), "{bad:?}: {second}");
    }
    // Both framing headers: Hyper reads the body as chunked and then closes, as
    // RFC 9112 section 6.1 asks.
    let socket = open(loopback(2), addr, 1).await.pop().unwrap();
    let mut connection = tls(socket, &identity.cert).await;
    connection.write_all(good.as_bytes()).await.unwrap();
    let mut first = [0; 1024];
    assert!(connection.read(&mut first).await.unwrap() > 0);
    let both = "GET /ping HTTP/1.1\r\nHost: localhost\r\nContent-Length: 5\r\n\
                Transfer-Encoding: chunked\r\n\r\n0\r\n\r\n";
    connection.write_all(both.as_bytes()).await.unwrap();
    let mut rest = Vec::new();
    support::soon(connection.read_to_end(&mut rest)).await.unwrap();
    assert!(rest.starts_with(b"HTTP/1.1 200"), "{}", String::from_utf8_lossy(&rest));
    server.stop();
    server.finished().await;
}
