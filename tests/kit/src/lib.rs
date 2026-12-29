//! For tests only: an application behind real TLS sockets, and a client.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderMap, Request, StatusCode, Version};
use http_body_util::{BodyExt, Full};
use hyper_util::rt::{TokioExecutor, TokioIo};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{TlsConnector, client::TlsStream};
use v2_runtime::{App, Route};
use v2_transport::protocol::Protocols;
use v2_transport::{Limits, Sessions, Stats, TcpOptions, TcpServer, Tls};

/// A self-signed certificate for `localhost`.
pub fn certificate() -> (CertificateDer<'static>, PrivateKeyDer<'static>) {
    let made = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let key = PrivateKeyDer::try_from(made.signing_key.serialize_der()).unwrap();
    (made.cert.der().clone(), key)
}

/// Fails the test when `work` hangs.
pub async fn soon<T>(work: impl Future<Output = T>) -> T {
    let limit = Duration::from_secs(10);
    tokio::time::timeout(limit, work).await.expect("in time")
}

pub async fn until(done: impl Fn() -> bool) {
    soon(async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
}

pub struct TestServer {
    pub tcp: TcpServer,
    pub addr: SocketAddr,
    cert: CertificateDer<'static>,
    stats: Arc<dyn Fn() -> Stats + Send + Sync>,
}

pub struct Answer {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Bytes,
    pub trailers: HeaderMap,
}

impl TestServer {
    pub async fn start(routes: Vec<Route>, limits: Limits, protocols: Protocols) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (cert, key) = certificate();
        let tcp = TcpServer::serve_on(
            listener,
            Tls::new(vec![cert.clone()], key),
            limits,
            Arc::new(App::new(routes).unwrap()),
            Arc::new(Sessions::default()),
            TcpOptions {
                http: true,
                protocols,
            },
        )
        .unwrap();
        let stats = tcp.stats_reader();
        Self {
            tcp,
            addr,
            cert,
            stats,
        }
    }

    pub fn stats(&self) -> Stats {
        (self.stats)()
    }

    /// A TLS connection that offers one protocol, such as `h2`.
    pub async fn connect(&self, alpn: &[u8]) -> TlsStream<TcpStream> {
        let mut roots = rustls::RootCertStore::empty();
        roots.add(self.cert.clone()).unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = vec![alpn.to_vec()];
        let socket = TcpStream::connect(self.addr).await.unwrap();
        let name = ServerName::try_from("localhost").unwrap();
        let tls = TlsConnector::from(Arc::new(config));
        soon(tls.connect(name, socket)).await.unwrap()
    }

    /// Sends one request on a connection of its own, and reads the whole answer.
    pub async fn send(&self, version: Version, request: Request<Full<Bytes>>) -> Answer {
        let answer = if version == Version::HTTP_2 {
            let io = TokioIo::new(self.connect(b"h2").await);
            let (mut client, conn) = hyper::client::conn::http2::handshake(TokioExecutor::new(), io)
                .await
                .unwrap();
            tokio::spawn(conn);
            soon(client.send_request(request)).await
        } else {
            let io = TokioIo::new(self.connect(b"http/1.1").await);
            let (mut client, conn) = hyper::client::conn::http1::handshake(io).await.unwrap();
            tokio::spawn(conn);
            soon(client.send_request(request)).await
        };
        let (head, body) = answer.unwrap().into_parts();
        let body = soon(body.collect()).await.unwrap();
        let trailers = body.trailers().cloned().unwrap_or_default();
        Answer {
            status: head.status,
            headers: head.headers,
            body: body.to_bytes(),
            trailers,
        }
    }
}
