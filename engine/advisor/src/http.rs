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

type Answering = (hyper::Response<hyper::body::Incoming>, tokio::task::JoinHandle<Result<(), hyper::Error>>);

async fn exchange<S>(stream: S, request: hyper::Request<Full<Bytes>>) -> Result<Answering, Failure>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|_| Failure::Connect("the server does not speak HTTP"))?;
    let driver = tokio::spawn(connection);
    let answer = sender.send_request(request).await.map_err(|_| Failure::Broken)?;
    Ok((answer, driver))
}

async fn send(url: &str, headers: &[(&'static str, String)], body: &[u8]) -> Result<Answering, Failure> {
    let uri: hyper::Uri = url.parse().map_err(|_| Failure::Connect("the address is not valid"))?;
    let (tcp, name, secure) = connect(&uri).await?;
    let authority = uri.authority().map_or("", |one| one.as_str());
    let path = uri.path_and_query().map_or("/", |one| one.as_str());
    let mut request = hyper::Request::post(path)
        .header("host", authority)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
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

fn run<T>(work: impl Future<Output = Result<T, Failure>>) -> Result<T, Failure> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| Failure::Connect("no runtime can be made"))?;
    let found = runtime.block_on(work);
    // A name lookup that hangs must not hold the command.
    runtime.shutdown_background();
    found
}

/// Takes each piece of a streamed answer. `false`: enough, stop reading.
pub(crate) type Piece<'a> = dyn FnMut(&[u8]) -> bool + 'a;

/// As `post`, but the pieces of an answer of status 200 go to `piece` as they
/// come. `time` is the longest wait for each, and ten times it for all. Gives the
/// status, and whether the answer is a stream of events.
pub(crate) fn stream(
    url: &str,
    headers: &[(&'static str, String)],
    body: &[u8],
    time: Duration,
    piece: &mut Piece<'_>,
) -> Result<(u16, bool), Failure> {
    run(async {
        let end = tokio::time::Instant::now() + time * 10;
        let sent = tokio::time::timeout(time, send(url, headers, body));
        let (answer, driver) = sent.await.unwrap_or(Err(Failure::Timeout))?;
        let status = answer.status().as_u16();
        let events = answer
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.starts_with("text/event-stream"));
        if status == 200 {
            let mut body = Limited::new(answer.into_body(), MOST_ANSWER);
            loop {
                let until = end.min(tokio::time::Instant::now() + time);
                let frame = tokio::time::timeout_at(until, body.frame()).await.map_err(|_| Failure::Timeout)?;
                let Some(frame) = frame else { break };
                let frame = frame.map_err(|_| Failure::Broken)?;
                if let Some(data) = frame.data_ref()
                    && !piece(data)
                {
                    break;
                }
            }
        }
        driver.abort();
        Ok((status, events))
    })
}

pub(crate) fn post(
    url: &str,
    headers: &[(&'static str, String)],
    body: &[u8],
    time: Duration,
) -> Result<Response, Failure> {
    run(async {
        let whole = async {
            let (answer, driver) = send(url, headers, body).await?;
            let status = answer.status().as_u16();
            let body = Limited::new(answer.into_body(), MOST_ANSWER)
                .collect()
                .await
                .map_err(|_| Failure::Broken)?
                .to_bytes()
                .to_vec();
            driver.abort();
            Ok(Response { status, body })
        };
        tokio::time::timeout(time, whole).await.unwrap_or(Err(Failure::Timeout))
    })
}
