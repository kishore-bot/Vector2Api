//! A small HTTPS GET for the OIDC discovery document and the signing keys,
//! with the rules of `_Fetcher` in `vector2/config/oidc.py`: HTTPS only,
//! 5 seconds for everything, 16 KiB of headers, 256 KiB of body, only a 200,
//! and either one `Content-Length`, `chunked`, or a body until the end.

use std::sync::Arc;
use std::time::Duration;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, RootCertStore};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

pub const BODY_LIMIT: usize = 256 * 1024;
pub const HEADER_LIMIT: usize = 16 * 1024;
const TIMEOUT: Duration = Duration::from_secs(5);

/// An absolute HTTPS URL without credentials or a fragment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    host: String,
    port: u16,
    /// `host` or `host:port` as written, for the `Host` header.
    netloc: String,
    /// Path and query.
    target: String,
}

impl Endpoint {
    /// # Errors
    /// The same message as the Python side.
    pub fn parse(url: &str, name: &str) -> Result<Self, String> {
        let message =
            || format!("auth.{name} needs an absolute HTTPS URL without credentials or fragments");
        if !url.is_ascii()
            || url.bytes().any(|b| b <= 32 || b == 127)
            || url.contains('#')
            || url.contains('\\')
        {
            return Err(message());
        }
        let rest = url.strip_prefix("https://").ok_or_else(message)?;
        let (netloc, target) = match rest.find(['/', '?']) {
            Some(at) => (&rest[..at], &rest[at..]),
            None => (rest, ""),
        };
        let (host, port) = if let Some(inner) = netloc.strip_prefix('[') {
            let (address, after) = inner.split_once(']').ok_or_else(message)?;
            if address.is_empty()
                || !address
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() || ":.".contains(c))
            {
                return Err(message());
            }
            (address, after.strip_prefix(':'))
        } else {
            let (host, port) = match netloc.split_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (netloc, None),
            };
            if host.is_empty()
                || !host
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
            {
                return Err(message());
            }
            (host, port)
        };
        let port = match port {
            None => 443,
            Some(port) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
                match port.parse::<u16>() {
                    Ok(0) | Err(_) => return Err(message()),
                    Ok(port) => port,
                }
            }
            Some(_) => return Err(message()),
        };
        let target = if target.starts_with('?') {
            format!("/{target}")
        } else if target.is_empty() {
            "/".into()
        } else {
            target.into()
        };
        Ok(Self {
            host: host.into(),
            port,
            netloc: netloc.into(),
            target,
        })
    }
}

/// Whom the client trusts: the file of `[auth] ca`, or the system.
///
/// # Errors
/// A file without certificates.
pub fn connector(ca: Option<&std::path::Path>) -> Result<TlsConnector, String> {
    let mut roots = RootCertStore::empty();
    match ca {
        Some(path) => {
            let found: Vec<_> = CertificateDer::pem_file_iter(path)
                .and_then(Iterator::collect)
                .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            if found.is_empty() {
                return Err(format!("{} has no certificate", path.display()));
            }
            for cert in found {
                roots
                    .add(cert)
                    .map_err(|e| format!("{}: {e}", path.display()))?;
            }
        }
        None => {
            for cert in rustls_native_certs::load_native_certs().certs {
                let _ = roots.add(cert);
            }
        }
    }
    // The provider that the rest of the engine uses, see v2-db and v2-transport.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(config)))
}

/// The body of a 200 answer.
///
/// # Errors
/// Anything else, as a short reason without the body.
pub async fn get(tls: &TlsConnector, endpoint: &Endpoint) -> Result<Vec<u8>, String> {
    tokio::time::timeout(TIMEOUT, async {
        let tcp = TcpStream::connect((endpoint.host.as_str(), endpoint.port))
            .await
            .map_err(|_| "cannot connect to OIDC provider".to_owned())?;
        let name = ServerName::try_from(endpoint.host.clone()).map_err(|e| e.to_string())?;
        let mut stream = tls.connect(name, tcp).await.map_err(|e| e.to_string())?;
        let request = format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nAccept: application/json\r\nConnection: close\r\n\r\n",
            endpoint.target, endpoint.netloc
        );
        stream
            .write_all(request.as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        read_response(&mut stream).await
    })
    .await
    .map_err(|_| "the OIDC provider did not answer in time".to_owned())?
}

/// Reads until the answer is complete: its length, its last chunk, or the
/// end of the connection when it has neither. A server that keeps the
/// connection open is not waited for.
///
/// # Errors
/// As `response`, or a broken connection.
pub async fn read_response<R: AsyncRead + Unpin>(stream: &mut R) -> Result<Vec<u8>, String> {
    let mut raw = Vec::new();
    let mut buffer = [0; 8192];
    // Headers, chunk lines and body together never need more than this.
    let most = HEADER_LIMIT * 2 + BODY_LIMIT + 2;
    loop {
        let read = match stream.read(&mut buffer).await {
            Ok(read) => read,
            // Many servers close without a TLS goodbye after `Connection: close`.
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => 0,
            Err(e) => return Err(e.to_string()),
        };
        raw.extend_from_slice(&buffer[..read]);
        if raw.len() > most {
            return Err("OIDC response is too large".into());
        }
        if let Some(body) = parse(&raw, read == 0)? {
            return Ok(body);
        }
    }
}

/// Reads a whole HTTP/1.1 answer that has ended.
///
/// # Errors
/// A status other than 200, bad framing or too much data.
pub fn response(raw: &[u8]) -> Result<Vec<u8>, String> {
    parse(raw, true)?.ok_or_else(|| "the OIDC response ended early".into())
}

/// The body once the answer is complete, None while more is needed. `ended`
/// says that no more will come.
fn parse(raw: &[u8], ended: bool) -> Result<Option<Vec<u8>>, String> {
    let more = |what: &str| {
        if ended {
            Err(what.to_owned())
        } else {
            Ok(None)
        }
    };
    let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        if raw.len() > HEADER_LIMIT {
            return Err("invalid OIDC response headers".into());
        }
        return more("invalid OIDC response headers");
    };
    if end + 4 > HEADER_LIMIT {
        return Err("invalid OIDC response headers".into());
    }
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut parsed = httparse::Response::new(&mut headers);
    match parsed.parse(&raw[..end + 4]) {
        Ok(httparse::Status::Complete(_)) => {}
        _ => return Err("invalid OIDC response headers".into()),
    }
    if parsed.code != Some(200) {
        return Err("OIDC provider returned a non-success response".into());
    }
    let body = &raw[end + 4..];
    let values = |name: &str| {
        parsed
            .headers
            .iter()
            .filter(|h| h.name.eq_ignore_ascii_case(name))
            .map(|h| String::from_utf8_lossy(h.value).trim().to_ascii_lowercase())
            .collect::<Vec<_>>()
    };
    let (lengths, encodings) = (values("content-length"), values("transfer-encoding"));
    if !encodings.is_empty() {
        if !lengths.is_empty() || encodings != ["chunked"] {
            return Err("invalid OIDC response framing".into());
        }
        return match chunks(body)? {
            Some(body) => Ok(Some(body)),
            None => more("invalid OIDC response chunks"),
        };
    }
    if !lengths.is_empty() {
        let length = match lengths.as_slice() {
            [one] if (1..=10).contains(&one.len()) && one.bytes().all(|b| b.is_ascii_digit()) => {
                one.parse::<usize>()
                    .map_err(|_| "invalid OIDC response length")?
            }
            _ => return Err("invalid OIDC response length".into()),
        };
        if length > BODY_LIMIT {
            return Err("OIDC response is too large".into());
        }
        return match body.get(..length) {
            Some(body) => Ok(Some(body.to_vec())),
            None => more("the OIDC response ended early"),
        };
    }
    if body.len() > BODY_LIMIT {
        return Err("OIDC response is too large".into());
    }
    Ok(ended.then(|| body.to_vec()))
}

/// The body of a chunked answer, None while its end has not arrived.
fn chunks(mut rest: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let bad = || "invalid OIDC response chunks".to_owned();
    let line_end = |rest: &[u8]| rest.windows(2).position(|w| w == b"\r\n");
    let mut body = Vec::new();
    let mut framing = 0;
    loop {
        let Some(at) = line_end(rest) else {
            return if rest.len() > HEADER_LIMIT {
                Err(bad())
            } else {
                Ok(None)
            };
        };
        let line = &rest[..at];
        rest = &rest[at + 2..];
        framing += at + 4;
        let size = line.split(|&b| b == b';').next().unwrap_or_default();
        if framing > HEADER_LIMIT
            || !(1..=16).contains(&size.len())
            || !size.iter().all(u8::is_ascii_hexdigit)
        {
            return Err(bad());
        }
        let length = usize::from_str_radix(std::str::from_utf8(size).map_err(|_| bad())?, 16)
            .map_err(|_| bad())?;
        if length == 0 {
            // Trailers, until an empty line.
            loop {
                let Some(at) = line_end(rest) else {
                    return Ok(None);
                };
                if at == 0 {
                    return Ok(Some(body));
                }
                framing += at + 2;
                if framing > HEADER_LIMIT {
                    return Err("OIDC response trailers are too large".into());
                }
                rest = &rest[at + 2..];
            }
        }
        if body.len() + length > BODY_LIMIT {
            return Err("OIDC response is too large".into());
        }
        let Some(chunk) = rest.get(..length) else {
            return Ok(None);
        };
        body.extend_from_slice(chunk);
        rest = &rest[length..];
        match rest.get(..2) {
            None if rest.is_empty() || rest == b"\r" => return Ok(None),
            Some(b"\r\n") => rest = &rest[2..],
            _ => return Err(bad()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_endpoints_like_python() {
        let found = Endpoint::parse("https://id.example:8443/keys?x=1", "jwks_uri").unwrap();
        assert_eq!(
            (
                found.host.as_str(),
                found.port,
                found.target.as_str(),
                found.netloc.as_str()
            ),
            ("id.example", 8443, "/keys?x=1", "id.example:8443")
        );
        let plain = Endpoint::parse("https://id.example", "issuer").unwrap();
        assert_eq!((plain.port, plain.target.as_str()), (443, "/"));
        let v6 = Endpoint::parse("https://[::1]:9/k", "jwks_uri").unwrap();
        assert_eq!((v6.host.as_str(), v6.port), ("::1", 9));
        for bad in [
            "http://id.example/k",
            "https://user@id.example/k",
            "https://id.example/k#x",
            "https://id.example:0/k",
            "https://id example/k",
            "https://id.example:x/k",
            "https://",
        ] {
            assert!(Endpoint::parse(bad, "jwks_uri").is_err(), "{bad}");
        }
    }

    #[test]
    fn reads_lengths_chunks_and_the_rest() {
        let length = b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nkeys";
        assert_eq!(response(length).unwrap(), b"keys");
        let chunked =
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2;x=y\r\nke\r\n2\r\nys\r\n0\r\nT: 1\r\n\r\n";
        assert_eq!(response(chunked).unwrap(), b"keys");
        let until_end = b"HTTP/1.0 200 OK\r\n\r\nkeys";
        assert_eq!(response(until_end).unwrap(), b"keys");
    }

    #[tokio::test]
    async fn stops_when_the_answer_is_complete() {
        // The other end stays open: only the framing says that the answer is complete.
        for answer in [
            &b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nkeys"[..],
            &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nkeys\r\n0\r\n\r\n"[..],
        ] {
            let (mut ours, mut theirs) = tokio::io::duplex(256);
            for piece in answer.chunks(5) {
                theirs.write_all(piece).await.unwrap();
            }
            assert_eq!(read_response(&mut ours).await.unwrap(), b"keys");
            drop(theirs);
        }
        // Without a length, the end of the connection ends the body.
        let (mut ours, mut theirs) = tokio::io::duplex(256);
        theirs
            .write_all(b"HTTP/1.1 200 OK\r\n\r\nke")
            .await
            .unwrap();
        theirs.write_all(b"ys").await.unwrap();
        drop(theirs);
        assert_eq!(read_response(&mut ours).await.unwrap(), b"keys");
        // A cut answer is refused.
        let (mut ours, mut theirs) = tokio::io::duplex(256);
        theirs
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nkeys")
            .await
            .unwrap();
        drop(theirs);
        assert!(read_response(&mut ours).await.is_err());
    }

    #[test]
    fn refuses_what_python_refuses() {
        let refused: [&[u8]; 6] = [
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nContent-Length: 4\r\n\r\nkeys",
            b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nTransfer-Encoding: chunked\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n",
            b"HTTP/1.1 200 OK\r\nContent-Length: 999999\r\n\r\n",
        ];
        for raw in refused {
            assert!(response(raw).is_err(), "{}", String::from_utf8_lossy(raw));
        }
    }
}
