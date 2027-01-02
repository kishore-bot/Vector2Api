//! Abusive clients of the TCP listener: HTTP/2 floods written frame by frame,
//! and clients that send or read too slowly. Each one is cut off or refused,
//! what it can keep running stays bounded, and another client is still served.

mod support;

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::time::Duration;

use bytes::Bytes;
use http::Method;
use rustls::pki_types::ServerName;
use support::{Identity, LOOPBACK, soon, until};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{Instant, sleep, timeout};
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use v2_core::Response;
use v2_runtime::{App, Reply, Route};
use v2_transport::{Limits, Sessions, TcpOptions, TcpServer, Tls};

const DATA: u8 = 0;
const HEADERS: u8 = 1;
const RST_STREAM: u8 = 3;
const SETTINGS: u8 = 4;
const PING: u8 = 6;
const GOAWAY: u8 = 7;
const WINDOW_UPDATE: u8 = 8;
const CONTINUATION: u8 = 9;
const END_STREAM: u8 = 1;
const END_HEADERS: u8 = 4;

/// What the handlers of `/wait` did.
#[derive(Default)]
struct Seen {
    started: AtomicUsize,
    alive: AtomicUsize,
    most: AtomicUsize,
}

struct Alive(Arc<Seen>);

impl Drop for Alive {
    fn drop(&mut self) {
        self.0.alive.fetch_sub(1, SeqCst);
    }
}

fn routes(seen: &Arc<Seen>) -> Vec<Route> {
    let seen = seen.clone();
    vec![
        Route::new(Method::GET, "/ping", |_, _| {
            Reply::Now(Response::json(b"\"pong\"".to_vec()))
        }),
        Route::new(Method::GET, "/large", |_, _| {
            Reply::Now(Response::json(vec![b'1'; 8 << 20]))
        }),
        Route::new(Method::POST, "/take", |_, _| {
            Reply::Now(Response::json(b"1".to_vec()))
        }),
        Route::new(Method::GET, "/wait", move |_, _| {
            seen.started.fetch_add(1, SeqCst);
            let now = seen.alive.fetch_add(1, SeqCst) + 1;
            seen.most.fetch_max(now, SeqCst);
            let alive = Alive(seen.clone());
            Reply::Later(Box::pin(async move {
                let _alive = alive;
                std::future::pending::<Response>().await
            }))
        }),
    ]
}

struct Under {
    server: TcpServer,
    addr: SocketAddr,
    identity: Identity,
    seen: Arc<Seen>,
}

impl Under {
    async fn start(limits: Limits) -> Self {
        let identity = Identity::new();
        let seen = Arc::new(Seen::default());
        let listener = TcpListener::bind(LOOPBACK).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = TcpServer::serve_on(
            listener,
            Tls::new(vec![identity.cert.clone()], identity.key.clone_key()),
            limits,
            Arc::new(App::new(routes(&seen)).unwrap()),
            Arc::new(Sessions::default()),
            TcpOptions {
                http: true,
                ..TcpOptions::default()
            },
        )
        .unwrap();
        Self {
            server,
            addr,
            identity,
            seen,
        }
    }

    async fn connect(&self, protocol: &[u8]) -> TlsStream<TcpStream> {
        let mut roots = rustls::RootCertStore::empty();
        roots.add(self.identity.cert.clone()).unwrap();
        let mut config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
        config.alpn_protocols = vec![protocol.to_vec()];
        let socket = TcpStream::connect(self.addr).await.unwrap();
        TlsConnector::from(Arc::new(config))
            .connect(ServerName::try_from("localhost").unwrap(), socket)
            .await
            .unwrap()
    }

    /// An HTTP/2 connection after the preface and an empty SETTINGS.
    async fn h2(&self, settings: &[u8]) -> TlsStream<TcpStream> {
        let mut stream = self.connect(b"h2").await;
        let mut start = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n".to_vec();
        start.extend(frame(SETTINGS, 0, 0, settings));
        stream.write_all(&start).await.unwrap();
        stream
    }

    /// Another client is served, whatever the attacker did.
    async fn still_serves(&self) {
        let mut stream = self.connect(b"http/1.1").await;
        stream
            .write_all(b"GET /ping HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut answer = Vec::new();
        let _ = soon(stream.read_to_end(&mut answer)).await;
        assert!(answer.starts_with(b"HTTP/1.1 200"));
    }

    async fn end(mut self) {
        self.server.stop();
        self.server.stop();
        self.server.finished().await;
    }
}

fn frame(kind: u8, flags: u8, stream: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = (payload.len() as u32).to_be_bytes()[1..].to_vec();
    out.push(kind);
    out.push(flags);
    out.extend(stream.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

/// A request head with the static table of HPACK, and literals without indexing.
fn head(method: Method, path: &str) -> Vec<u8> {
    let mut block = vec![if method == Method::GET { 0x82 } else { 0x83 }, 0x87];
    block.extend([0x04, path.len() as u8]);
    block.extend(path.as_bytes());
    block.extend([0x01, 9]);
    block.extend(b"localhost");
    block
}

fn get(stream: u32, path: &str) -> Vec<u8> {
    frame(HEADERS, END_HEADERS | END_STREAM, stream, &head(Method::GET, path))
}

fn cancel(stream: u32) -> Vec<u8> {
    frame(RST_STREAM, 0, stream, &8u32.to_be_bytes())
}

/// Reads frames until the server says GOAWAY or closes. `true` when it did,
/// within `limit`.
async fn told_to_go(stream: &mut TlsStream<TcpStream>, limit: Duration) -> bool {
    timeout(limit, async {
        let mut head = [0; 9];
        loop {
            if stream.read_exact(&mut head).await.is_err() || head[3] == GOAWAY {
                return;
            }
            let length = u32::from_be_bytes([0, head[0], head[1], head[2]]) as usize;
            let mut payload = vec![0; length];
            if stream.read_exact(&mut payload).await.is_err() {
                return;
            }
        }
    })
    .await
    .is_ok()
}

/// Sends what the attacker has; a server that already left is not a failure.
async fn send(stream: &mut TlsStream<TcpStream>, bytes: &[u8]) {
    let _ = soon(stream.write_all(bytes)).await;
    let _ = soon(stream.flush()).await;
}

#[tokio::test]
async fn rapid_reset_ends_the_connection() {
    let under = Under::start(Limits::default()).await;
    let mut attacker = under.h2(&[]).await;
    let mut burst = Vec::new();
    for n in 0..2_000u32 {
        burst.extend(get(1 + 2 * n, "/wait"));
        burst.extend(cancel(1 + 2 * n));
    }
    send(&mut attacker, &burst).await;
    assert!(told_to_go(&mut attacker, Duration::from_secs(5)).await);
    until(|| under.seen.alive.load(SeqCst) == 0).await;
    assert!(under.seen.started.load(SeqCst) <= 64);
    under.still_serves().await;
    under.end().await;
}

#[tokio::test]
async fn a_reset_after_the_start_stops_the_handler_and_keeps_the_bound() {
    let under = Under::start(Limits::default()).await;
    let mut client = under.h2(&[]).await;
    let mut id = 1;
    // Many rounds: 32 running requests, then all of them cancelled. A client
    // that cancels what it no longer needs is not cut off.
    for round in 1..=8 {
        let ids: Vec<u32> = (0..32).map(|n| id + 2 * n).collect();
        id += 64;
        let opened: Vec<u8> = ids.iter().flat_map(|&id| get(id, "/wait")).collect();
        send(&mut client, &opened).await;
        until(|| under.seen.started.load(SeqCst) == 32 * round).await;
        let cancelled: Vec<u8> = ids.iter().flat_map(|&id| cancel(id)).collect();
        send(&mut client, &cancelled).await;
        until(|| under.seen.alive.load(SeqCst) == 0).await;
    }
    assert!(under.seen.most.load(SeqCst) <= 32);
    send(&mut client, &get(id, "/ping")).await;
    assert!(!told_to_go(&mut client, Duration::from_millis(500)).await);
    under.end().await;
}

#[tokio::test]
async fn a_flood_of_streams_runs_no_more_than_the_limit() {
    let under = Under::start(Limits::default()).await;
    let mut attacker = under.h2(&[]).await;
    let burst: Vec<u8> = (0..1_000).flat_map(|n| get(1 + 2 * n, "/wait")).collect();
    send(&mut attacker, &burst).await;
    assert!(told_to_go(&mut attacker, Duration::from_secs(5)).await);
    assert!(under.seen.most.load(SeqCst) <= 32);
    under.still_serves().await;
    under.end().await;
}

#[tokio::test]
async fn resets_that_the_client_provokes_are_counted() {
    let under = Under::start(Limits::default()).await;
    let mut attacker = under.h2(&[]).await;
    // A window that overflows makes the server reset the stream itself. One
    // request at a time, so that each handler starts first.
    let mut id = 1;
    let mut cut = false;
    while id < 800 && !cut {
        send(&mut attacker, &get(id, "/wait")).await;
        let overflow = 0x7fff_ffffu32.to_be_bytes();
        send(&mut attacker, &frame(WINDOW_UPDATE, 0, id, &overflow)).await;
        cut = told_to_go(&mut attacker, Duration::from_millis(20)).await;
        id += 2;
    }
    assert!(cut, "not cut after {} streams", id / 2);
    assert!(under.seen.most.load(SeqCst) <= 32, "{}", under.seen.most.load(SeqCst));
    under.still_serves().await;
    under.end().await;
}

#[tokio::test]
async fn empty_data_frames_end_the_connection() {
    let under = Under::start(Limits::default()).await;
    let mut attacker = under.h2(&[]).await;
    let mut burst = frame(HEADERS, END_HEADERS, 1, &head(Method::POST, "/take"));
    for _ in 0..20_000 {
        burst.extend(frame(DATA, 0, 1, &[]));
    }
    send(&mut attacker, &burst).await;
    assert!(told_to_go(&mut attacker, Duration::from_secs(5)).await);
    under.still_serves().await;
    under.end().await;
}

#[tokio::test]
async fn a_head_that_never_ends_is_refused() {
    let under = Under::start(Limits::default()).await;
    let mut attacker = under.h2(&[]).await;
    let mut burst = frame(HEADERS, END_STREAM, 1, &head(Method::GET, "/ping"));
    for _ in 0..5_000 {
        burst.extend(frame(CONTINUATION, 0, 1, &[]));
    }
    send(&mut attacker, &burst).await;
    assert!(told_to_go(&mut attacker, Duration::from_secs(5)).await);
    under.still_serves().await;
    under.end().await;
}

/// PING and SETTINGS each ask for an answer. A peer that sends them and takes
/// nothing back is cut off, so the answers cannot pile up.
#[tokio::test]
async fn a_flood_of_control_frames_that_is_not_read_is_cut_off() {
    for flood in [frame(PING, 0, 0, &[7; 8]), frame(SETTINGS, 0, 0, &[])] {
        let under = Under::start(Limits {
            write_timeout: Duration::from_millis(300),
            ..Limits::default()
        })
        .await;
        let mut attacker = under.h2(&[]).await;
        let burst = flood.repeat(1_000);
        let started = Instant::now();
        // Far more than the socket buffers hold: the write must fail.
        let cut = timeout(Duration::from_secs(20), async {
            while attacker.write_all(&burst).await.is_ok() {}
        })
        .await;
        assert!(cut.is_ok(), "still open after {:?}", started.elapsed());
        under.still_serves().await;
        under.end().await;
    }
}

#[tokio::test]
async fn control_frames_do_not_keep_an_idle_connection_open() {
    let under = Under::start(Limits {
        idle_timeout: Duration::from_millis(400),
        write_timeout: Duration::from_millis(400),
        ..Limits::default()
    })
    .await;
    let client = under.h2(&[]).await;
    let (mut read, mut write) = tokio::io::split(client);
    let pinger = tokio::spawn(async move {
        while write.write_all(&frame(PING, 0, 0, &[7; 8])).await.is_ok() {
            sleep(Duration::from_millis(50)).await;
        }
    });
    let mut rest = Vec::new();
    assert!(
        timeout(Duration::from_secs(5), read.read_to_end(&mut rest))
            .await
            .is_ok()
    );
    pinger.abort();
    under.end().await;
}

/// The window stays at zero while the peer keeps the socket busy.
#[tokio::test]
async fn an_answer_without_a_window_is_given_up() {
    let under = Under::start(Limits {
        write_timeout: Duration::from_millis(400),
        ..Limits::default()
    })
    .await;
    // SETTINGS_INITIAL_WINDOW_SIZE = 0
    let client = under.h2(&[0, 4, 0, 0, 0, 0]).await;
    let (mut read, mut write) = tokio::io::split(client);
    write.write_all(&get(1, "/large")).await.unwrap();
    let pinger = tokio::spawn(async move {
        while write.write_all(&frame(PING, 0, 0, &[7; 8])).await.is_ok() {
            sleep(Duration::from_millis(50)).await;
        }
    });
    let mut rest = Vec::new();
    assert!(
        timeout(Duration::from_secs(5), read.read_to_end(&mut rest))
            .await
            .is_ok()
    );
    assert!(rest.len() < 64 * 1024);
    pinger.abort();
    under.end().await;
}

#[tokio::test]
async fn a_body_that_dribbles_gets_408() {
    let under = Under::start(Limits {
        request_deadline: Duration::from_millis(600),
        ..Limits::default()
    })
    .await;
    let client = under.connect(b"http/1.1").await;
    let (mut read, mut write) = tokio::io::split(client);
    write
        .write_all(b"POST /take HTTP/1.1\r\nHost: localhost\r\nContent-Length: 1000\r\n\r\n")
        .await
        .unwrap();
    let dribble = tokio::spawn(async move {
        while write.write_all(b"1").await.is_ok() && write.flush().await.is_ok() {
            sleep(Duration::from_millis(50)).await;
        }
    });
    let mut answer = vec![0; 12];
    soon(read.read_exact(&mut answer)).await.unwrap();
    assert_eq!(answer, b"HTTP/1.1 408");
    dribble.abort();
    under.end().await;
}

/// The wait for a head is one limit for the whole head, not one for each read:
/// for the first request and for a later one.
#[tokio::test]
async fn a_head_that_dribbles_is_cut_off() {
    let under = Under::start(Limits {
        handshake_timeout: Duration::from_millis(600),
        idle_timeout: Duration::from_millis(600),
        ..Limits::default()
    })
    .await;
    for first in [true, false] {
        let mut client = under.connect(b"http/1.1").await;
        if !first {
            client
                .write_all(b"GET /ping HTTP/1.1\r\nHost: localhost\r\n\r\n")
                .await
                .unwrap();
            let mut answer = Vec::new();
            while !answer.ends_with(b"\"pong\"") {
                answer.push(soon(client.read_u8()).await.unwrap());
            }
        }
        let (mut read, mut write) = tokio::io::split(client);
        let dribble = tokio::spawn(async move {
            let _ = write.write_all(b"GET /ping HTTP/1.1\r\n").await;
            while write.write_all(b"X-A: 1\r\n").await.is_ok() && write.flush().await.is_ok() {
                sleep(Duration::from_millis(50)).await;
            }
        });
        let mut rest = Vec::new();
        assert!(
            timeout(Duration::from_secs(5), read.read_to_end(&mut rest))
                .await
                .is_ok()
        );
        assert!(!rest.starts_with(b"HTTP/1.1 200"));
        dribble.abort();
    }
    under.end().await;
}

#[tokio::test]
async fn an_answer_that_is_not_read_is_given_up() {
    let under = Under::start(Limits {
        write_timeout: Duration::from_millis(400),
        ..Limits::default()
    })
    .await;
    let mut client = under.connect(b"http/1.1").await;
    client
        .write_all(b"GET /large HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await
        .unwrap();
    // Nothing is read for much longer than the limit.
    sleep(Duration::from_secs(2)).await;
    let mut rest = Vec::new();
    let _ = soon(client.read_to_end(&mut rest)).await;
    assert!(rest.len() < 8 << 20);
    under.end().await;
}

/// The counter-test: a client that reads slowly, but faster than the limit asks,
/// gets its whole answer.
#[tokio::test]
async fn a_slow_but_reading_client_gets_the_whole_answer() {
    let under = Under::start(Limits {
        write_timeout: Duration::from_millis(500),
        ..Limits::default()
    })
    .await;
    let mut client = under.connect(b"http/1.1").await;
    client
        .write_all(b"GET /large HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut total = 0;
    let mut piece = Bytes::from(vec![0; 256 * 1024]).to_vec();
    loop {
        let read = soon(client.read(&mut piece)).await.unwrap_or(0);
        if read == 0 {
            break;
        }
        total += read;
        sleep(Duration::from_millis(10)).await;
    }
    assert!(total > 8 << 20);
    under.end().await;
}
