//! What the `Accept` and `Content-Type` headers say.

use http::header::{ACCEPT, CONTENT_TYPE};
use http::{HeaderMap, HeaderName, HeaderValue};
use v2_core::Response;

/// The header that names the media types a QUERY route reads (RFC 10008).
pub const ACCEPT_QUERY: &str = "accept-query";

pub(crate) fn accept_query(response: Response) -> Response {
    // A Structured Fields list with one string.
    response.header(
        HeaderName::from_static(ACCEPT_QUERY),
        HeaderValue::from_static("\"application/json\""),
    )
}

pub(crate) fn wants_events(headers: &HeaderMap) -> bool {
    headers.get_all(ACCEPT).iter().any(|value| {
        split_media(value.as_bytes(), b',').any(|one| {
            let mut parts = split_media(one, b';');
            let name = parts.next().unwrap_or(one).trim_ascii();
            name.eq_ignore_ascii_case(b"text/event-stream")
                && parts.all(|part| {
                    let mut fields = part.splitn(2, |b| *b == b'=');
                    let name = fields.next().unwrap_or(part).trim_ascii();
                    !name.eq_ignore_ascii_case(b"q")
                        || fields
                            .next()
                            .is_some_and(|q| positive_quality(q.trim_ascii()))
                })
        })
    })
}

fn split_media(value: &[u8], separator: u8) -> impl Iterator<Item = &[u8]> {
    let mut quoted = false;
    let mut escaped = false;
    value.split(move |byte| match *byte {
        _ if std::mem::take(&mut escaped) => false,
        b'"' => {
            quoted = !quoted;
            false
        }
        b'\\' if quoted => {
            escaped = true;
            false
        }
        byte => !quoted && byte == separator,
    })
}

fn positive_quality(q: &[u8]) -> bool {
    match q {
        b"1" => true,
        [whole @ (b'0' | b'1'), b'.', decimals @ ..] if decimals.len() <= 3 => {
            if *whole == b'1' {
                decimals.iter().all(|digit| *digit == b'0')
            } else {
                decimals.iter().all(u8::is_ascii_digit)
                    && decimals.iter().any(|digit| *digit != b'0')
            }
        }
        _ => false,
    }
}

/// Exactly one `content-type`, and it says JSON. Parameters such as
/// `charset=utf-8` are ignored, because JSON is always UTF-8.
pub(crate) fn is_json(headers: &HeaderMap) -> bool {
    let mut values = headers.get_all(CONTENT_TYPE).iter();
    let (Some(value), None) = (values.next(), values.next()) else {
        return false;
    };
    value
        .as_bytes()
        .split(|b| *b == b';')
        .next()
        .is_some_and(|name| name.trim_ascii().eq_ignore_ascii_case(b"application/json"))
}
