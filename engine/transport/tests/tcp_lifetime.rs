//! The end of a TCP connection: its lifetime cuts nothing that runs, and
//! `idle_timeout = 0` turns the idle limit off on HTTP/1.1 and on HTTP/2.

mod support;

use std::net::SocketAddr;
use std::sync::Arc;
use std::task::Poll;
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Empty};
use hyper::client::conn::http2::{self, SendRequest};
use hyper_util::rt::{TokioExecutor, TokioIo};
use rustls::pki_types::ServerName;
use support::{Identity, LOOPBACK, soon};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::sleep;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use v2_core::{Parts, Response};
use v2_runtime::{App, Reply, Route};
use v2_transport::{Limits, Sessions, TcpOptions, TcpServer, Tls};

const LIFETIME: Duration = Duration::from_millis(300);
const SLOW: Duration = Duration::from_millis(900);

async fn start(identity: &Identity, limits: Limits) -> (TcpServer, SocketAddr) {
    let listener = TcpListener::bind(LOOPBACK).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ping = Route::new(Method::GET, "/ping", |_, _| Reply::Now(Response::json(b"1".to_vec())));
    let slow = Route::new(Method::GET, "/slow", |_, _| {
        Reply::Later(Box::pin(async {
            sleep(SLOW).await;
            Response::json(b"\"slow\"".to_vec())
        }))
    });
    // A live stream in which nothing happens.
    let live = Route::new(Method::GET, "/live", |_, _| {
        Reply::Now(Response::json(Vec::new()).parts(Parts::new(Bytes::from_static(b":\n\n"), |_| Poll::Pending)))
    });
    let app = App::new(vec![ping, slow, live]).unwrap();
    let tls = Tls::new(vec![identity.cert.clone()], identity.key.clone_key());
    let options = TcpOptions { http: true, ..TcpOptions::default() };
    let server = TcpServer::serve_on(listener, tls, limits, Arc::new(app), Arc::new(Sessions::default()), options);
    (server.unwrap(), addr)
}

async fn connect(addr: SocketAddr, identity: &Identity, protocol: &[u8]) -> TlsStream<TcpStream> {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(identity.cert.clone()).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![protocol.to_vec()];
    let socket = TcpStream::connect(addr).await.unwrap();
    let name = ServerName::try_from("localhost").unwrap();
    TlsConnector::from(Arc::new(config)).connect(name, socket).await.unwrap()
}

async fn h2(addr: SocketAddr, identity: &Identity) -> SendRequest<Empty<Bytes>> {
    let io = TokioIo::new(connect(addr, identity, b"h2").await);
    let (sender, connection) = http2::handshake(TokioExecutor::new(), io).await.unwrap();
    tokio::spawn(connection);
    sender
}

async fn get(sender: &mut SendRequest<Empty<Bytes>>, path: &str) -> Result<(StatusCode, Bytes), hyper::Error> {
    let request = Request::get(format!("https://localhost{path}")).body(Empty::new()).unwrap();
    let answer = sender.send_request(request).await?;
    let status = answer.status();
    Ok((status, answer.into_body().collect().await?.to_bytes()))
}

/// Everything until the server closes, and how long that took.
async fn rest(stream: &mut TlsStream<TcpStream>) -> (String, Duration) {
    let started = Instant::now();
    let mut all = Vec::new();
    let _ = soon(stream.read_to_end(&mut all)).await;
    (String::from_utf8(all).unwrap(), started.elapsed())
}

fn limits(idle_timeout: Duration, connection_lifetime: Duration) -> Limits {
    Limits { idle_timeout, connection_lifetime, ..Limits::default() }
}

/// A road to the server that takes 20 ms each way. On one computer an answer comes
/// in less than a millisecond, and a limit that is much too short stays hidden.
async fn far(to: SocketAddr) -> SocketAddr {
    let listener = TcpListener::bind(LOOPBACK).await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (client, _) = listener.accept().await.unwrap();
        let (from_client, to_client) = client.into_split();
        let (from_server, to_server) = TcpStream::connect(to).await.unwrap().into_split();
        for (mut from, mut to) in [(from_client, to_server), (from_server, to_client)] {
            tokio::spawn(async move {
                let mut part = [0; 16 * 1024];
                while let Ok(read @ 1..) = from.read(&mut part).await {
                    sleep(Duration::from_millis(20)).await;
                    if to.write_all(&part[..read]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    addr
}

const HOUR: Duration = Duration::from_secs(3600);

#[tokio::test]
async fn http2_without_an_idle_limit_stays_open() {
    let identity = Identity::new();
    let (_server, addr) = start(&identity, limits(Duration::ZERO, HOUR)).await;
    let mut sender = h2(far(addr).await, &identity).await;
    for _ in 0..3 {
        assert_eq!(soon(get(&mut sender, "/ping")).await.expect("still open").0, StatusCode::OK);
        sleep(Duration::from_millis(200)).await;
    }
}

#[tokio::test]
async fn the_lifetime_cuts_no_request_of_http2() {
    let identity = Identity::new();
    let (_server, addr) = start(&identity, limits(HOUR, LIFETIME)).await;
    let mut sender = h2(addr, &identity).await;
    let (status, body) = soon(get(&mut sender, "/slow")).await.expect("not cut");
    assert_eq!((status, &body[..]), (StatusCode::OK, &b"\"slow\""[..]));
    soon(async {
        while !sender.is_closed() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
}

#[tokio::test]
async fn the_lifetime_ends_a_quiet_http2_connection() {
    let identity = Identity::new();
    let (_server, addr) = start(&identity, limits(Duration::ZERO, LIFETIME)).await;
    let mut sender = h2(addr, &identity).await;
    soon(get(&mut sender, "/ping")).await.expect("open");
    soon(async {
        while !sender.is_closed() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
}

#[tokio::test]
async fn the_lifetime_cuts_no_request_of_http1() {
    let identity = Identity::new();
    let (_server, addr) = start(&identity, limits(HOUR, LIFETIME)).await;
    let mut stream = connect(addr, &identity, b"http/1.1").await;
    stream.write_all(b"GET /slow HTTP/1.1\r\nHost: localhost\r\n\r\n").await.unwrap();
    let (answer, took) = rest(&mut stream).await;
    assert!(answer.starts_with("HTTP/1.1 200") && answer.ends_with("\"slow\""), "{answer:?}");
    assert!(took >= SLOW, "{took:?}");
}

#[tokio::test]
async fn the_lifetime_ends_a_quiet_http1_connection() {
    let identity = Identity::new();
    let (_server, addr) = start(&identity, limits(Duration::ZERO, LIFETIME)).await;
    let mut stream = connect(addr, &identity, b"http/1.1").await;
    stream.write_all(b"GET /ping HTTP/1.1\r\nHost: localhost\r\n\r\n").await.unwrap();
    let (answer, took) = rest(&mut stream).await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer:?}");
    assert!(took < Duration::from_secs(5), "{took:?}");
}

/// A third of nothing is no pause: the line that keeps a stream alive came all the time.
#[tokio::test]
async fn a_live_stream_without_an_idle_limit_is_not_flooded() {
    let identity = Identity::new();
    let (_server, addr) = start(&identity, limits(Duration::ZERO, HOUR)).await;
    let mut stream = connect(addr, &identity, b"http/1.1").await;
    stream.write_all(b"GET /live HTTP/1.1\r\nHost: localhost\r\n\r\n").await.unwrap();
    let mut seen = Vec::new();
    let _ = tokio::time::timeout(Duration::from_millis(500), async {
        let mut part = [0; 4096];
        while let Ok(read @ 1..) = stream.read(&mut part).await {
            seen.extend_from_slice(&part[..read]);
        }
    })
    .await;
    let lines = seen.windows(3).filter(|three| three == b":\n\n").count();
    assert!(seen.starts_with(b"HTTP/1.1 200"), "{} bytes", seen.len());
    assert!(lines <= 1, "{lines} lines in half a second");
}
