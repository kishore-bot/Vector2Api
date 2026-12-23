//! Test server, an independent HTTP/3 client and a UDP relay with faults.

// Each test program compiles this file and uses its own part of it.
#![allow(dead_code)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::time::Duration;

use bytes::{Buf, Bytes, BytesMut};
use h3::client::{RequestStream, SendRequest};
use h3::error::StreamError;
use h3_quinn::{BidiStream, OpenStreams};
use http::{HeaderMap, Request, StatusCode};
use quinn::crypto::rustls::QuicClientConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::net::UdpSocket;
use v2_core::{App, Route};
use v2_transport::{Http3, Limits, Listen, Running, Tls, Transport};

pub const LOOPBACK: &str = "127.0.0.1:0";

/// Fails the test instead of hanging when something never happens.
pub async fn soon<T>(work: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), work)
        .await
        .expect("did not happen within 10 seconds")
}

/// Polls until `check` is true.
pub async fn until(check: impl Fn() -> bool) {
    soon(async {
        while !check() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
}

pub struct Server {
    pub running: Running,
    pub cert: CertificateDer<'static>,
}

pub fn serve(routes: Vec<Route>, limits: Limits) -> Server {
    Identity::new().serve(Listen::On(LOOPBACK.parse().unwrap()), routes, limits)
}

/// A certificate that several servers can share.
pub struct Identity {
    pub cert: CertificateDer<'static>,
    pub key: PrivateKeyDer<'static>,
}

impl Identity {
    pub fn new() -> Self {
        let made = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
        Self {
            cert: made.cert.der().clone(),
            key: PrivateKeyDer::try_from(made.signing_key.serialize_der()).unwrap(),
        }
    }

    pub fn serve(&self, listen: Listen, routes: Vec<Route>, limits: Limits) -> Server {
        self.serve_app(listen, App::new(routes).unwrap(), limits)
    }

    pub fn serve_app(&self, listen: Listen, app: App, limits: Limits) -> Server {
        let running = Http3 {
            listen,
            tls: Tls::new(vec![self.cert.clone()], self.key.clone_key()),
            limits,
        }
        .serve(Arc::new(app))
        .unwrap();
        Server {
            running,
            cert: self.cert.clone(),
        }
    }
}

pub type ClientStream = RequestStream<BidiStream<Bytes>, Bytes>;

pub struct Client {
    pub endpoint: quinn::Endpoint,
    pub conn: quinn::Connection,
    pub requests: SendRequest<OpenStreams, Bytes>,
}

#[derive(Debug)]
pub struct Answer {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl Client {
    pub async fn connect(server: &Server) -> Self {
        Self::connect_to(server.running.addr(), &server.cert)
            .await
            .unwrap()
    }

    pub async fn connect_to(
        addr: SocketAddr,
        cert: &CertificateDer<'static>,
    ) -> Result<Self, quinn::ConnectionError> {
        Self::connect_pinging(addr, cert, None).await
    }

    /// `ping` sends QUIC pings at that interval, which keeps the QUIC
    /// connection alive without any request.
    #[allow(deprecated)]
    pub async fn connect_pinging(
        addr: SocketAddr,
        cert: &CertificateDer<'static>,
        ping: Option<Duration>,
    ) -> Result<Self, quinn::ConnectionError> {
        let mut roots = rustls::RootCertStore::empty();
        roots.add(cert.clone()).unwrap();
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        tls.alpn_protocols = vec![b"h3".to_vec()];
        let mut config =
            quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls).unwrap()));
        let mut quic = quinn::TransportConfig::default();
        quic.max_idle_timeout(Some(Duration::from_secs(2).try_into().unwrap()))
            .keep_alive_interval(ping);
        config.transport_config(Arc::new(quic));
        let endpoint = quinn::Endpoint::client(LOOPBACK.parse().unwrap()).unwrap();
        let conn = endpoint
            .connect_with(config, addr, "localhost")
            .unwrap()
            .await?;
        let (mut driver, requests) = h3::client::new(h3_quinn::Connection::new(conn.clone()))
            .await
            .unwrap();
        tokio::spawn(async move {
            std::future::poll_fn(|cx| driver.poll_close(cx)).await;
        });
        Ok(Self {
            endpoint,
            conn,
            requests,
        })
    }

    /// Opens a request and sends its head only.
    pub async fn open(&self, request: Request<()>) -> Result<ClientStream, StreamError> {
        self.requests.clone().send_request(request).await
    }

    pub async fn send(
        &self,
        request: Request<()>,
        body: &'static [u8],
    ) -> Result<Answer, StreamError> {
        let mut stream = self.open(request).await?;
        if !body.is_empty() {
            stream.send_data(Bytes::from_static(body)).await?;
        }
        stream.finish().await?;
        answer(&mut stream).await
    }

    pub async fn get(&self, path: &str) -> Result<Answer, StreamError> {
        self.send(request("GET", path).body(()).unwrap(), b"").await
    }
}

pub fn request(method: &str, path: &str) -> http::request::Builder {
    Request::builder()
        .method(method)
        .uri(format!("https://localhost{path}"))
}

pub async fn answer(stream: &mut ClientStream) -> Result<Answer, StreamError> {
    let (parts, ()) = stream.recv_response().await?.into_parts();
    let mut body = BytesMut::new();
    while let Some(mut chunk) = stream.recv_data().await? {
        body.extend_from_slice(&chunk.copy_to_bytes(chunk.remaining()));
    }
    Ok(Answer {
        status: parts.status,
        headers: parts.headers,
        body: body.freeze(),
    })
}

/// Forwards UDP between one client and the server. Drops and delays packets
/// by a fixed pseudo-random sequence, so a failure can be repeated.
pub struct Relay {
    pub addr: SocketAddr,
    pub blocked: Arc<AtomicBool>,
    pub dropped: Arc<AtomicUsize>,
    pub reordered: Arc<AtomicUsize>,
}

impl Relay {
    pub async fn start(server: SocketAddr, drop_pct: u64, reorder_pct: u64) -> Self {
        let front = Arc::new(UdpSocket::bind(LOOPBACK).await.unwrap());
        let back = Arc::new(UdpSocket::bind(LOOPBACK).await.unwrap());
        back.connect(server).await.unwrap();
        let relay = Self {
            addr: front.local_addr().unwrap(),
            blocked: Arc::default(),
            dropped: Arc::default(),
            reordered: Arc::default(),
        };
        let (blocked, dropped, reordered) = (
            relay.blocked.clone(),
            relay.dropped.clone(),
            relay.reordered.clone(),
        );
        tokio::spawn(async move {
            let mut client = None;
            let mut seed = 0x9e37_79b9_7f4a_7c15u64;
            let mut up = vec![0; 65_535];
            let mut down = vec![0; 65_535];
            loop {
                let (packet, to_server) = tokio::select! {
                    got = front.recv_from(&mut up) => {
                        let (n, from) = got.unwrap();
                        client = Some(from);
                        (up[..n].to_vec(), true)
                    }
                    got = back.recv(&mut down) => match got {
                        Ok(n) => (down[..n].to_vec(), false),
                        Err(_) => continue,
                    },
                };
                if blocked.load(SeqCst) {
                    continue;
                }
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let roll = seed % 100;
                if roll < drop_pct {
                    dropped.fetch_add(1, SeqCst);
                    continue;
                }
                let late = roll < drop_pct + reorder_pct;
                if late {
                    reordered.fetch_add(1, SeqCst);
                }
                let (front, back) = (front.clone(), back.clone());
                let forward = async move {
                    if late {
                        // Later packets overtake this one.
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                    let _ = match (to_server, client) {
                        (true, _) => back.send(&packet).await,
                        (false, Some(client)) => front.send_to(&packet, client).await,
                        (false, None) => Ok(0),
                    };
                };
                if late {
                    tokio::spawn(forward);
                } else {
                    forward.await;
                }
            }
        });
        relay
    }
}
