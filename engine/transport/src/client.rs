//! A small HTTP/3 client for tools. Each call opens a connection of its own.

use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use bytes::{Buf, Bytes, BytesMut};
use http::{Request, Response};
use quinn::crypto::rustls::QuicClientConfig;
use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, RootCertStore, SignatureScheme};
use tokio::time::{timeout, timeout_at};

/// Where Linux distributions keep the certificates of public authorities.
const SYSTEM: [&str; 3] = [
    "/etc/ssl/certs/ca-certificates.crt",
    "/etc/pki/tls/certs/ca-bundle.crt",
    "/etc/ssl/cert.pem",
];

const MAX_BODY: usize = 64 * 1024 * 1024;

/// The wait before trying the next address of a name, as in Happy Eyeballs (RFC 8305).
const NEXT_ADDRESS: Duration = Duration::from_millis(250);

/// Sends one request and reads the whole answer, all within `limit`. `ca` is a
/// PEM file with the certificates to trust instead of those of the system.
pub async fn call(
    request: Request<Bytes>,
    ca: Option<&Path>,
    limit: Duration,
) -> io::Result<Response<Bytes>> {
    call_bounded(request, ca, limit, MAX_BODY).await
}

/// Send a request with a caller-selected upper bound on the returned bytes.
pub async fn call_bounded(
    request: Request<Bytes>,
    ca: Option<&Path>,
    limit: Duration,
    max_body: usize,
) -> io::Result<Response<Bytes>> {
    let max_body = MAX_BODY.min(max_body);
    let uri = request.uri();
    if uri.scheme_str() != Some("https") {
        return Err(wrong("the address must start with https://"));
    }
    let host = uri
        .host()
        .ok_or_else(|| wrong("the address has no host"))?
        .trim_matches(['[', ']'])
        .to_string();
    let port = uri.port_u16().unwrap_or(443);
    let config = config(ca)?;
    let deadline = tokio::time::Instant::now() + limit;
    let no_answer = || {
        io::Error::new(
            io::ErrorKind::TimedOut,
            format!(
                "no answer from {host}:{port} within {} s. Is the server running, and does the \
                 network let UDP through?",
                limit.as_secs_f64()
            ),
        )
    };
    let addrs = timeout_at(deadline, tokio::net::lookup_host((host.as_str(), port)))
        .await
        .map_err(|_| no_answer())??;
    // A name such as localhost can have an address where nobody listens. UDP
    // gives no refusal, so the addresses are tried side by side, each one
    // NEXT_ADDRESS after the one before, and the first handshake wins.
    let mut attempts = tokio::task::JoinSet::new();
    for (place, addr) in addrs.enumerate() {
        let (config, host) = (config.clone(), host.clone());
        attempts.spawn(async move {
            tokio::time::sleep(NEXT_ADDRESS * place as u32).await;
            let local: SocketAddr = match addr {
                SocketAddr::V4(_) => (Ipv4Addr::UNSPECIFIED, 0).into(),
                SocketAddr::V6(_) => (Ipv6Addr::UNSPECIFIED, 0).into(),
            };
            let endpoint = quinn::Endpoint::client(local)?;
            let connecting = endpoint
                .connect_with(config, addr, &host)
                .map_err(io::Error::other)?;
            match connecting.await {
                Ok(quic) => Ok((endpoint, quic)),
                Err(e) => Err(io::Error::other(format!("no connection to {addr}: {e}"))),
            }
        });
    }
    // The last real refusal, such as an unknown certificate, says more than a
    // timeout caused by an address where nobody listens.
    let mut last = None;
    loop {
        let done = match timeout_at(deadline, attempts.join_next()).await {
            Err(_) => return Err(last.unwrap_or_else(no_answer)),
            Ok(None) => {
                return Err(last.unwrap_or_else(|| wrong(&format!("{host} has no address"))));
            }
            Ok(Some(done)) => done,
        };
        match done {
            Ok(Ok((endpoint, quic))) => {
                attempts.abort_all();
                let answer = timeout_at(deadline, exchange(quic, &request, max_body))
                    .await
                    .map_err(|_| no_answer())?;
                // Gives the goodbye time to leave.
                let _ = timeout(Duration::from_millis(200), endpoint.wait_idle()).await;
                return answer;
            }
            Ok(Err(e)) => last = Some(e),
            Err(e) => last = Some(io::Error::other(e)),
        }
    }
}

fn wrong(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

async fn exchange(
    quic: quinn::Connection,
    request: &Request<Bytes>,
    max_body: usize,
) -> io::Result<Response<Bytes>> {
    let connection = h3_quinn::Connection::new(quic.clone());
    let (mut driver, mut requests) = h3::client::new(connection)
        .await
        .map_err(io::Error::other)?;
    let work = async {
        let mut head = Request::new(());
        *head.method_mut() = request.method().clone();
        *head.uri_mut() = request.uri().clone();
        *head.headers_mut() = request.headers().clone();
        let mut stream = requests
            .send_request(head)
            .await
            .map_err(io::Error::other)?;
        if !request.body().is_empty() {
            let sent = stream.send_data(request.body().clone()).await;
            sent.map_err(io::Error::other)?;
        }
        stream.finish().await.map_err(io::Error::other)?;
        let (parts, ()) = stream
            .recv_response()
            .await
            .map_err(io::Error::other)?
            .into_parts();
        let mut body = BytesMut::new();
        let mut empty = 0;
        loop {
            let Some(mut chunk) = stream.recv_data().await.map_err(io::Error::other)? else {
                // h3 0.0.9 also says None for an empty DATA frame, so ask again.
                empty += 1;
                if empty == 16 {
                    break;
                }
                continue;
            };
            empty = 0;
            let size = chunk.remaining();
            if size > max_body.saturating_sub(body.len()) {
                return Err(io::Error::other(
                    "the answer exceeds the configured size limit",
                ));
            }
            body.extend_from_slice(&chunk.copy_to_bytes(size));
        }
        // An error when there is still data, so a cut answer never looks whole.
        stream.recv_trailers().await.map_err(io::Error::other)?;
        Ok(Response::from_parts(parts, body.freeze()))
    };
    tokio::pin!(work);
    let answer = tokio::select! {
        biased;
        answer = &mut work => answer,
        // The driver ends early only when the connection breaks. Then the
        // request fails too, with the better message.
        _ = std::future::poll_fn(|cx| driver.poll_close(cx)) => work.await,
    };
    quic.close(0x100u32.into(), b""); // H3_NO_ERROR
    answer
}

fn config(ca: Option<&Path>) -> io::Result<quinn::ClientConfig> {
    // See `Tls::into_rustls`.
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let given = ca.map(read_certificates).transpose()?;
    let mut roots = RootCertStore::empty();
    match &given {
        Some(given) => {
            for cert in given {
                roots.add(cert.clone()).map_err(io::Error::other)?;
            }
        }
        None => {
            let file = SYSTEM.iter().map(Path::new).find(|file| file.is_file());
            let file = file.ok_or_else(|| {
                io::Error::other("this system has no list of trusted certificates, so give one")
            })?;
            roots.add_parsable_certificates(read_certificates(file)?);
        }
    }
    let usual = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone())
        .build()
        .map_err(io::Error::other)?;
    let verifier = Trusted {
        given: given.unwrap_or_default(),
        usual,
    };
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(io::Error::other)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    tls.alpn_protocols = vec![b"h3".to_vec()];
    let tls = QuicClientConfig::try_from(tls).map_err(io::Error::other)?;
    Ok(quinn::ClientConfig::new(Arc::new(tls)))
}

fn read_certificates(file: &Path) -> io::Result<Vec<CertificateDer<'static>>> {
    let bad = |e: &dyn std::fmt::Display| {
        io::Error::other(format!("cannot read {}: {e}", file.display()))
    };
    let certs: Vec<_> = CertificateDer::pem_file_iter(file)
        .and_then(Iterator::collect)
        .map_err(|e| bad(&e))?;
    if certs.is_empty() {
        return Err(bad(&"no certificate in the file"));
    }
    Ok(certs)
}

/// The usual checks, with one addition: a server may show exactly one of the
/// given certificates. Development certificates are mostly marked as an
/// authority, and the usual checks refuse such a certificate for a server.
#[derive(Debug)]
struct Trusted {
    given: Vec<CertificateDer<'static>>,
    usual: Arc<WebPkiServerVerifier>,
}

impl ServerCertVerifier for Trusted {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if self.given.contains(cert) {
            return Ok(ServerCertVerified::assertion());
        }
        self.usual.verify_server_cert(cert, chain, name, ocsp, now)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.usual.verify_tls12_signature(message, cert, signature)
    }

    // Proves that the server owns the key of its certificate.
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.usual.verify_tls13_signature(message, cert, signature)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.usual.supported_verify_schemes()
    }
}
