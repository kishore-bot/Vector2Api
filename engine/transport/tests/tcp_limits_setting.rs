//! The settings `tcp_connections` and `tcp_connections_per_address` of `Limits`.

mod support;

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use http::Method;
use support::{Identity, LOOPBACK, until};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use v2_core::Response;
use v2_runtime::{App, Reply, Route};
use v2_transport::{Limits, Sessions, TcpOptions, TcpServer, Tls};

fn ping() -> Route {
    Route::new(Method::GET, "/ping", |_, _| {
        Reply::Now(Response::json(b"\"pong\"".to_vec()))
    })
}

async fn start(identity: &Identity, limits: Limits) -> (TcpServer, SocketAddr) {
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

async fn open(from: IpAddr, to: SocketAddr, count: usize) -> Vec<TcpStream> {
    let mut sockets = Vec::with_capacity(count);
    for _ in 0..count {
        let socket = TcpSocket::new_v4().unwrap();
        socket.bind(SocketAddr::new(from, 0)).unwrap();
        sockets.push(socket.connect(to).await.unwrap());
    }
    sockets
}

fn loopback(last: u8) -> IpAddr {
    IpAddr::from([127, 0, 0, last])
}

#[tokio::test]
async fn the_total_limit_comes_from_the_settings() {
    let identity = Identity::new();
    let limits = Limits {
        tcp_connections: 300,
        tcp_connections_per_address: 1_024,
        ..Limits::default()
    };
    let (mut server, addr) = start(&identity, limits).await;
    let stats = server.stats_reader();
    // 150 and 151 from two addresses: 301 in all, one more than the total allows.
    let _first = open(loopback(1), addr, 150).await;
    let _second = open(loopback(2), addr, 151).await;
    until(|| stats().refused_connections == 1).await;
    assert_eq!(stats().refused_connections, 1);
    server.stop();
    server.finished().await;
}
