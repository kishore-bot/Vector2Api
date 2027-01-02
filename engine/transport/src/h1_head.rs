//! Request framing policy: HTTP/1 before normalization, and the rules of a head
//! that Hyper and h3 leave to the server.

use std::io;

use bytes::Bytes;
use http::header::{CONNECTION, HOST, TE, TRANSFER_ENCODING, UPGRADE};
use http::{HeaderMap, HeaderValue, Request, Uri, Version};
use tokio::io::{AsyncRead, AsyncReadExt};
use v2_core::Error;

const MAX_HEADERS: usize = 128;

pub(crate) enum Refusal {
    Gone(io::Error),
    Malformed,
    TooLarge,
}

/// Read the first HTTP/1 request through its header boundary before Hyper can
/// normalize duplicate Content-Length fields. The listener serves one request.
pub(crate) async fn read_head<T: AsyncRead + Unpin>(
    input: &mut T,
    max_head: usize,
) -> Result<Bytes, Refusal> {
    let mut head_and_body = Vec::with_capacity(max_head.min(4096));
    let mut next = [0; 4096];
    loop {
        let count = input.read(&mut next).await.map_err(Refusal::Gone)?;
        if count == 0 {
            return Err(Refusal::Gone(io::ErrorKind::UnexpectedEof.into()));
        }
        let start = head_and_body.len();
        head_and_body.extend_from_slice(&next[..count]);
        // One empty line before the request line is tolerated (RFC 9112,
        // section 2.2). More would make every new line end look like a head end.
        if head_and_body.len() >= 4
            && head_and_body[..4]
                .iter()
                .all(|b| matches!(b, b'\r' | b'\n'))
        {
            return Err(Refusal::Malformed);
        }
        // Parse again only when the new bytes can end the head. A client that
        // sends one byte per TLS record must not make each read parse it all.
        if (start == 0 || ends_head(&head_and_body, start) || head_and_body.len() >= max_head)
            && accepted_head(&head_and_body, max_head)?
        {
            return Ok(head_and_body.into());
        }
    }
}

/// Whether an empty line ends at or after `start`. httparse also takes a bare
/// `\n` as a line end, so this looks for `\n\n` and `\n\r\n`.
fn ends_head(input: &[u8], start: usize) -> bool {
    let from = start.saturating_sub(2);
    input[from..].iter().enumerate().any(|(at, &byte)| {
        let rest = &input[from + at + 1..];
        byte == b'\n' && (rest.starts_with(b"\n") || rest.starts_with(b"\r\n"))
    })
}

fn accepted_head(input: &[u8], max_head: usize) -> Result<bool, Refusal> {
    #[cfg(test)]
    tests::PARSES.with(|parses| parses.set(parses.get() + 1));
    let mut slots = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut parser = httparse::Request::new(&mut slots);
    match parser.parse(input) {
        Ok(httparse::Status::Complete(size)) if size <= max_head => {}
        Ok(httparse::Status::Complete(_)) | Err(httparse::Error::TooManyHeaders) => {
            return Err(Refusal::TooLarge);
        }
        Ok(httparse::Status::Partial) if input.len() < max_head => return Ok(false),
        Ok(httparse::Status::Partial) => return Err(Refusal::TooLarge),
        Err(_) => return Err(Refusal::Malformed),
    }
    let mut lengths = 0;
    let mut transfer_encodings = 0;
    let mut hosts = 0;
    for header in parser.headers {
        if header.name.eq_ignore_ascii_case("host") {
            hosts += 1;
        } else if header.name.eq_ignore_ascii_case("content-length") {
            if header.value.is_empty() || !header.value.iter().all(u8::is_ascii_digit) {
                return Err(Refusal::Malformed);
            }
            lengths += 1;
        } else if header.name.eq_ignore_ascii_case("transfer-encoding") {
            transfer_encodings += 1;
        }
    }
    if lengths > 1 || transfer_encodings > 1 || (lengths > 0 && transfer_encodings > 0) {
        return Err(Refusal::Malformed);
    }
    // HTTP/1.1 requires exactly one Host (RFC 9112, section 3.2).
    if hosts > 1 || (hosts == 0 && parser.version == Some(1)) {
        return Err(Refusal::Malformed);
    }
    Ok(true)
}

/// The `Host` rule of [`accepted_head`] for a later request of a connection. The
/// rules of `Content-Length` and `Transfer-Encoding` cannot be asked here: Hyper
/// has joined or dropped those headers by then.
pub(crate) fn one_host(version: Version, headers: &HeaderMap) -> bool {
    let hosts = headers.get_all(HOST).iter().take(2).count();
    hosts == 1 || (hosts == 0 && version != Version::HTTP_11)
}

/// HTTP/2 and 3 name the server in `:authority`, and a client may send no
/// `Host`. Everything behind reads `Host`, so it gets the same name on every
/// version (RFC 9113, section 8.3.1).
pub(crate) fn add_host<B>(request: &mut Request<B>) {
    if !request.headers().contains_key(HOST)
        && let Some(Ok(host)) = request.uri().authority().map(|name| HeaderValue::from_str(name.as_str()))
    {
        request.headers_mut().insert(HOST, host);
    }
}

/// [`add_host`] for what HTTP/3 reads of a stream.
pub(crate) fn with_host<B, S>((mut request, stream): (Request<B>, S)) -> (Request<B>, S) {
    add_host(&mut request);
    (request, stream)
}

/// HTTP/2 (RFC 9113, section 8.3.1): at most one `Host`, and it names the same
/// server as `:authority`. The default port may be written or left out.
pub(crate) fn one_authority(uri: &Uri, headers: &HeaderMap) -> bool {
    let mut hosts = headers.get_all(HOST).iter();
    let Some(host) = hosts.next() else { return true };
    if hosts.next().is_some() {
        return false;
    }
    let Some(authority) = uri.authority() else { return true };
    let port: &[u8] = if uri.scheme_str() == Some("http") { b":80" } else { b":443" };
    let plain = |name: &'_ [u8]| name.len() - if name.ends_with(port) { port.len() } else { 0 };
    let (host, authority) = (host.as_bytes(), authority.as_str().as_bytes());
    host[..plain(host)].eq_ignore_ascii_case(&authority[..plain(authority)])
}

/// HTTP/3 (RFC 9114, section 4.2): no field about one connection; `te` may only
/// ask for trailers. Hyper refuses these for HTTP/2 itself.
pub(crate) fn no_connection_fields(headers: &HeaderMap) -> bool {
    !headers.contains_key(CONNECTION)
        && !headers.contains_key(TRANSFER_ENCODING)
        && !headers.contains_key(UPGRADE)
        && !headers.contains_key("keep-alive")
        && !headers.contains_key("proxy-connection")
        && headers.get_all(TE).iter().all(|value| value == "trailers")
}

pub(crate) fn rejection_bytes(
    error: Refusal,
    format_error: impl FnOnce(v2_core::Response) -> v2_core::Response,
) -> Option<Bytes> {
    use http::StatusCode;
    let reply = match error {
        Refusal::Gone(error) => {
            let _kind = error.kind();
            return None;
        }
        Refusal::Malformed => Error::BadRequest.into(),
        Refusal::TooLarge => v2_core::Response::empty(StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE),
    };
    let reply = format_error(reply);
    let status = reply.status;
    let content_type = reply
        .headers
        .iter()
        .find(|(name, _)| *name == http::header::CONTENT_TYPE)
        .and_then(|(_, value)| value.to_str().ok())
        .unwrap_or("application/json");
    let head = format!(
        "HTTP/1.1 {} {}\r\nConnection: close\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\r\n",
        status.as_u16(),
        status.canonical_reason().unwrap_or("Error"),
        reply.body.len(),
    );
    let mut bytes = Vec::with_capacity(head.len() + reply.body.len());
    bytes.extend_from_slice(head.as_bytes());
    bytes.extend_from_slice(&reply.body);
    Some(bytes.into())
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    use tokio::io::ReadBuf;

    use super::*;

    thread_local! {
        pub(super) static PARSES: Cell<usize> = const { Cell::new(0) };
    }

    /// Hands out one byte per read, as one byte per TLS record does.
    struct Trickle(Vec<u8>, usize);

    impl AsyncRead for Trickle {
        fn poll_read(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            output: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            let this = self.get_mut();
            if let Some(&byte) = this.0.get(this.1) {
                output.put_slice(&[byte]);
                this.1 += 1;
            }
            Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn a_head_sent_byte_by_byte_is_parsed_a_few_times_only() {
        for end in ["\r\n\r\n", "\n\n", "\n\r\n"] {
            let head = format!(
                "GET / HTTP/1.1\r\nHost: example.test\r\nX-Pad: {}{end}",
                "a".repeat(8000)
            );
            PARSES.with(|parses| parses.set(0));
            let Ok(read) = read_head(&mut Trickle(head.clone().into_bytes(), 0), 16 * 1024).await
            else {
                panic!("refused {end:?}");
            };
            assert_eq!(read, head.as_bytes());
            let parses = PARSES.with(Cell::get);
            assert!(parses <= 4, "{parses} parses for {end:?}");
        }
        // Empty lines before the request line are not parsed again and again.
        PARSES.with(|parses| parses.set(0));
        let blank = format!("{}GET / HTTP/1.1\r\nHost: a\r\n\r\n", "\n".repeat(8000));
        let refused = read_head(&mut Trickle(blank.into_bytes(), 0), 16 * 1024).await;
        assert!(matches!(refused, Err(Refusal::Malformed)));
        assert!(PARSES.with(Cell::get) <= 4);
        let one = "\r\nGET / HTTP/1.1\r\nHost: a\r\n\r\n";
        assert!(read_head(&mut Trickle(one.into(), 0), 1024).await.is_ok());
        // A head that never ends still stops at the limit.
        PARSES.with(|parses| parses.set(0));
        let endless = format!("GET / HTTP/1.1\r\nX-Pad: {}", "a".repeat(9000));
        let refused = read_head(&mut Trickle(endless.into_bytes(), 0), 4096).await;
        assert!(matches!(refused, Err(Refusal::TooLarge)));
        assert!(PARSES.with(Cell::get) <= 3);
    }

    #[test]
    fn the_boundary_preserves_body_bytes() {
        let message = b"POST / HTTP/1.1\r\nHost: example.test\r\nContent-Length: 5\r\n\r\nhello";
        assert!(matches!(accepted_head(message, 128), Ok(true)));
        assert!(matches!(accepted_head(&message[..20], 128), Ok(false)));
        assert!(matches!(accepted_head(message, 20), Err(Refusal::TooLarge)));
    }

    #[test]
    fn framing_has_one_length_or_one_transfer_encoding() {
        for fields in [
            "Content-Length: 1\r\nContent-Length: 1",
            "Content-Length: 2\r\nTransfer-Encoding: chunked",
            "Content-Length: 1, 1",
            "Content-Length: -1",
            "Content-Length: ",
        ] {
            let input = format!("POST / HTTP/1.1\r\nHost: example.test\r\n{fields}\r\n\r\n");
            assert!(matches!(
                accepted_head(input.as_bytes(), 512),
                Err(Refusal::Malformed)
            ));
        }
        for head in [
            "GET / HTTP/1.1\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: a.test\r\nHost: b.test\r\n\r\n",
            "GET / HTTP/1.0\r\nHost: a.test\r\nhost: a.test\r\n\r\n",
        ] {
            assert!(matches!(
                accepted_head(head.as_bytes(), 512),
                Err(Refusal::Malformed)
            ));
        }
        assert!(matches!(
            accepted_head(b"GET / HTTP/1.0\r\n\r\n", 512),
            Ok(true)
        ));
        for field in ["Content-Length: 0002", "Transfer-Encoding: chunked"] {
            let input = format!("POST / HTTP/1.1\r\nHost: example.test\r\n{field}\r\n\r\n");
            assert!(matches!(accepted_head(input.as_bytes(), 512), Ok(true)));
        }
    }
}
