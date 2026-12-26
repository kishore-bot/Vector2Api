//! Reading a request: its size, its length and its body.

use bytes::{Bytes, BytesMut};
use http::header::{CONTENT_LENGTH, TRANSFER_ENCODING};
use http::{HeaderMap, Version};
use http_body_util::BodyExt;
use hyper::body::Body;
use v2_core::Error;
use v2_runtime::BodyRule;

pub(super) fn header_size_fits(head: &http::request::Parts, max: u64) -> bool {
    let base = head.method.as_str().len()
        + head
            .uri
            .path_and_query()
            .map_or(0, |uri| uri.as_str().len());
    let size = head.headers.iter().fold(base, |size, (name, value)| {
        size.saturating_add(name.as_str().len() + value.as_bytes().len() + 4)
    });
    size as u64 <= max
}

/// Check headers exposed by the protocol driver. The HTTP/1 parser separately
/// checks wire headers that the driver can normalize.
pub(super) fn content_length(version: Version, headers: &HeaderMap) -> Result<Option<u64>, ()> {
    let mut lengths = headers.get_all(CONTENT_LENGTH).iter();
    let mut codings = headers.get_all(TRANSFER_ENCODING).iter();
    let value = lengths.next();
    if lengths.next().is_some() {
        return Err(());
    }
    if let Some(coding) = codings.next()
        && (version != Version::HTTP_11
            || value.is_some()
            || codings.next().is_some()
            || !coding.as_bytes().eq_ignore_ascii_case(b"chunked"))
    {
        return Err(());
    }
    value
        .map(|value| {
            let text = value.to_str().map_err(|_| ())?;
            if text.is_empty() || !text.bytes().all(|digit| digit.is_ascii_digit()) {
                return Err(());
            }
            text.parse().map_err(|_| ())
        })
        .transpose()
}

#[derive(Debug)]
pub(super) enum ReadError {
    Gone,
    Refuse(Error),
}

pub(super) async fn read_body(
    incoming: &mut (impl Body<Data = Bytes> + Unpin),
    rule: BodyRule,
    declared: Option<u64>,
    max: usize,
) -> Result<Bytes, ReadError> {
    let (max, too_large) = match rule {
        BodyRule::Allowed => (max, Error::BodyTooLarge),
        BodyRule::Forbidden => (0, Error::BadRequest),
    };
    if declared.is_some_and(|n| n > max as u64) {
        return Err(ReadError::Refuse(too_large));
    }
    let mut first = Bytes::new();
    let mut many = BytesMut::new();
    while let Some(frame) = incoming.frame().await {
        let frame = frame.map_err(|_| ReadError::Gone)?;
        let chunk = frame
            .into_data()
            .map_err(|_| ReadError::Refuse(Error::BadRequest))?;
        let size = first
            .len()
            .saturating_add(many.len())
            .saturating_add(chunk.len());
        if size > max {
            return Err(ReadError::Refuse(too_large));
        }
        if !many.is_empty() {
            many.extend_from_slice(&chunk);
        } else if first.is_empty() {
            first = chunk;
        } else {
            many.extend_from_slice(&first);
            many.extend_from_slice(&chunk);
            first.clear();
        }
    }
    let body = if many.is_empty() {
        first
    } else {
        many.freeze()
    };
    if declared.is_some_and(|n| n != body.len() as u64) {
        return Err(ReadError::Refuse(Error::BadRequest));
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use futures_util::stream;
    use http::HeaderValue;
    use http_body_util::StreamBody;
    use hyper::body::Frame;

    use super::*;

    fn chunks(values: &[&'static [u8]]) -> impl Body<Data = Bytes> + Unpin {
        StreamBody::new(stream::iter(values.iter().map(|&value| {
            Ok::<_, Infallible>(Frame::data(Bytes::from_static(value)))
        })))
    }

    #[tokio::test]
    async fn body_collection_orders_chunks_and_applies_limit() {
        assert_eq!(
            read_body(
                &mut chunks(&[b"one", b"two", b"three", b"four"]),
                BodyRule::Allowed,
                Some(15),
                15
            )
            .await
            .unwrap(),
            b"onetwothreefour"[..],
        );
        assert!(matches!(
            read_body(&mut chunks(&[b"long", b"body"]), BodyRule::Allowed, None, 4).await,
            Err(ReadError::Refuse(Error::BodyTooLarge))
        ));
        assert!(matches!(
            read_body(&mut chunks(&[b"body"]), BodyRule::Forbidden, Some(4), 10).await,
            Err(ReadError::Refuse(Error::BadRequest))
        ));
    }

    #[test]
    fn request_content_length_is_exact() {
        let mut headers = HeaderMap::new();
        assert_eq!(content_length(Version::HTTP_2, &headers), Ok(None));
        headers.insert(CONTENT_LENGTH, HeaderValue::from_static("27"));
        assert_eq!(content_length(Version::HTTP_2, &headers), Ok(Some(27)));
        headers.append(CONTENT_LENGTH, HeaderValue::from_static("27"));
        assert_eq!(content_length(Version::HTTP_2, &headers), Err(()));
        headers.clear();
        headers.insert(TRANSFER_ENCODING, HeaderValue::from_static("chunked"));
        assert_eq!(content_length(Version::HTTP_11, &headers), Ok(None));
        assert_eq!(content_length(Version::HTTP_2, &headers), Err(()));
    }
}
