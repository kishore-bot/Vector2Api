//! One kept connection, over HTTP/1.1, HTTP/2 or HTTP/3.

use std::net::SocketAddr;
use std::sync::Arc;

use bytes::{Buf, Bytes, BytesMut};
use http::{Request, Response};
use http_body_util::{BodyExt, Full};
use hyper_util::rt::{TokioExecutor, TokioIo};
use quinn::crypto::rustls::QuicClientConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Protocol {
    Http1,
    Http2,
    Http3,
}

impl Protocol {
    pub fn name(self) -> &'static str {
        match self {
            Self::Http1 => "h1",
            Self::Http2 => "h2",
            Self::Http3 => "h3",
        }
    }
}

/// Where the server is and which certificate it has.
#[derive(Clone)]
pub struct Target {
    pub addr: SocketAddr,
    pub cert: CertificateDer<'static>,
}

impl Target {
    pub fn new(addr: &str, ca: &str) -> Result<Self> {
        Ok(Self { addr: addr.parse()?, cert: CertificateDer::from_pem_file(ca)? })
    }

    fn tls(&self, alpn: &[u8]) -> Result<rustls::ClientConfig> {
        let mut roots = rustls::RootCertStore::empty();
        roots.add(self.cert.clone())?;
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_root_certificates(roots)
            .with_no_client_auth();
        tls.alpn_protocols = vec![alpn.to_vec()];
        Ok(tls)
    }
}

pub enum Connection {
    Http1(hyper::client::conn::http1::SendRequest<Full<Bytes>>),
    Http2(hyper::client::conn::http2::SendRequest<Full<Bytes>>),
    Http3(Box<Quic>),
}

pub struct Quic {
    requests: h3::client::SendRequest<h3_quinn::OpenStreams, Bytes>,
    // The endpoint must live as long as the connection does.
    _endpoint: quinn::Endpoint,
}

impl Connection {
    pub async fn open(target: &Target, protocol: Protocol) -> Result<Self> {
        match protocol {
            Protocol::Http1 => {
                let io = tcp(target, b"http/1.1").await?;
                let (sender, task) = hyper::client::conn::http1::handshake(io).await?;
                tokio::spawn(task);
                Ok(Self::Http1(sender))
            }
            Protocol::Http2 => {
                let io = tcp(target, b"h2").await?;
                let (sender, task) =
                    hyper::client::conn::http2::handshake(TokioExecutor::new(), io).await?;
                tokio::spawn(task);
                Ok(Self::Http2(sender))
            }
            Protocol::Http3 => quic(target).await,
        }
    }

    /// False when the server has closed the kept connection: then nothing is sent on it,
    /// and the caller opens a new one.
    pub async fn ready(&mut self) -> bool {
        match self {
            Self::Http1(sender) => sender.ready().await.is_ok(),
            Self::Http2(sender) => sender.ready().await.is_ok(),
            Self::Http3(_) => true,
        }
    }

    /// Sends one request and reads the whole answer. `request` has the path only.
    pub async fn send(&mut self, mut request: Request<Bytes>) -> Result<Response<Bytes>> {
        let path = request.uri().to_string();
        match self {
            Self::Http1(sender) => {
                request.headers_mut().insert(http::header::HOST, "localhost".parse()?);
                collect(sender.send_request(request.map(Full::new)).await?).await
            }
            Self::Http2(sender) => {
                *request.uri_mut() = format!("https://localhost{path}").parse()?;
                collect(sender.send_request(request.map(Full::new)).await?).await
            }
            Self::Http3(quic) => {
                let (mut head, body) = request.into_parts();
                head.uri = format!("https://localhost{path}").parse()?;
                let mut stream = quic.requests.send_request(Request::from_parts(head, ())).await?;
                if !body.is_empty() {
                    stream.send_data(body).await?;
                }
                stream.finish().await?;
                let (parts, ()) = stream.recv_response().await?.into_parts();
                let mut answer = BytesMut::new();
                // h3 0.0.9 also says None for an empty DATA frame: the trailers call below
                // fails if data was left, so a cut answer never looks whole.
                while let Some(mut chunk) = stream.recv_data().await? {
                    answer.extend_from_slice(&chunk.copy_to_bytes(chunk.remaining()));
                }
                stream.recv_trailers().await?;
                Ok(Response::from_parts(parts, answer.freeze()))
            }
        }
    }
}

async fn collect(response: Response<hyper::body::Incoming>) -> Result<Response<Bytes>> {
    let (parts, body) = response.into_parts();
    Ok(Response::from_parts(parts, body.collect().await?.to_bytes()))
}

async fn tcp(
    target: &Target,
    alpn: &[u8],
) -> Result<TokioIo<tokio_rustls::client::TlsStream<TcpStream>>> {
    let stream = TcpStream::connect(target.addr).await?;
    stream.set_nodelay(true)?;
    let connector = TlsConnector::from(Arc::new(target.tls(alpn)?));
    let tls = connector.connect(ServerName::try_from("localhost")?, stream).await?;
    Ok(TokioIo::new(tls))
}

async fn quic(target: &Target) -> Result<Connection> {
    let mut endpoint = quinn::Endpoint::client("127.0.0.1:0".parse()?)?;
    let tls = QuicClientConfig::try_from(target.tls(b"h3")?)?;
    endpoint.set_default_client_config(quinn::ClientConfig::new(Arc::new(tls)));
    let connection = endpoint.connect(target.addr, "localhost")?.await?;
    let (mut driver, requests) = h3::client::new(h3_quinn::Connection::new(connection)).await?;
    tokio::spawn(async move { std::future::poll_fn(|cx| driver.poll_close(cx)).await });
    Ok(Connection::Http3(Box::new(Quic { requests, _endpoint: endpoint })))
}
