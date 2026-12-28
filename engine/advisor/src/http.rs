//! One POST. HTTPS with the certificates of this computer; plain HTTP only to
//! this computer. No redirect is followed.

use std::sync::Arc;
use std::time::Duration;

use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use rustls::ClientConfig;
use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

/// The largest answer that is read.
const MOST_ANSWER: usize = 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    /// Nothing was sent.
    Connect(&'static str),
    /// It may have been sent, and may cost.
    Timeout,
    Broken,
}

pub(crate) struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

fn tls() -> Result<Arc<ClientConfig>, Failure> {
    let mut store = rustls::RootCertStore::empty();
    store.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| Failure::Connect("TLS cannot be set up"))?;
    Ok(Arc::new(builder.with_root_certificates(store).with_no_client_auth()))
}

async fn connect(uri: &hyper::Uri) -> Result<(TcpStream, String, bool), Failure> {
    let host = uri.host().ok_or(Failure::Connect("the address has no host"))?;
    let secure = uri.scheme_str() == Some("https");
    let port = uri.port_u16().unwrap_or(if secure { 443 } else { 80 });
    let name = host.trim_start_matches('[').trim_end_matches(']').to_owned();
    let tcp = TcpStream::connect((name.as_str(), port))
        .await
        .map_err(|_| Failure::Connect("the server cannot be reached"))?;
    // Also a name that points elsewhere gets no plain text.
    if !secure && !tcp.peer_addr().is_ok_and(|peer| peer.ip().is_loopback()) {
        return Err(Failure::Connect("plain http goes only to this computer"));
    }
    Ok((tcp, name, secure))
}

async fn exchange<S>(
    stream: S,
    request: hyper::Request<Full<Bytes>>,
) -> Result<Response, Failure>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|_| Failure::Connect("the server does not speak HTTP"))?;
    let driver = tokio::spawn(connection);
    let answer = sender.send_request(request).await.map_err(|_| Failure::Broken)?;
    let status = answer.status().as_u16();
    let body = Limited::new(answer.into_body(), MOST_ANSWER)
        .collect()
        .await
        .map_err(|_| Failure::Broken)?
        .to_bytes()
        .to_vec();
    driver.abort();
    Ok(Response { status, body })
}

async fn send(
    url: &str,
    headers: &[(&'static str, String)],
    body: &[u8],
) -> Result<Response, Failure> {
    let uri: hyper::Uri = url.parse().map_err(|_| Failure::Connect("the address is not valid"))?;
    let (tcp, name, secure) = connect(&uri).await?;
    let authority = uri.authority().map_or("", |one| one.as_str());
    let path = uri.path_and_query().map_or("/", |one| one.as_str());
    let mut request = hyper::Request::post(path)
        .header("host", authority)
        .header("content-type", "application/json")
        .header("accept", "application/json")
        .header("user-agent", "vector2-advise")
        .header("content-length", body.len());
    for (header, value) in headers {
        request = request.header(*header, value);
    }
    let request = request
        .body(Full::new(Bytes::copy_from_slice(body)))
        // A key with a line break, say. The value is never shown.
        .map_err(|_| Failure::Connect("the key or the address cannot be sent; check them"))?;
    if !secure {
        return exchange(tcp, request).await;
    }
    let server = ServerName::try_from(name).map_err(|_| Failure::Connect("the host name is not valid"))?;
    let stream = TlsConnector::from(tls()?)
        .connect(server, tcp)
        .await
        .map_err(|_| Failure::Connect("the certificate of the server is not trusted"))?;
    exchange(stream, request).await
}

pub(crate) fn post(
    url: &str,
    headers: &[(&'static str, String)],
    body: &[u8],
    time: Duration,
) -> Result<Response, Failure> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| Failure::Connect("no runtime can be made"))?;
    let found = runtime.block_on(async {
        let sent = tokio::time::timeout(time, send(url, headers, body));
        sent.await.unwrap_or(Err(Failure::Timeout))
    });
    // A name lookup that hangs must not hold the command.
    runtime.shutdown_background();
    found
}
