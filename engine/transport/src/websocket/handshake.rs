//! Checks the opening request of RFC 6455 and gives the headers of the 101 answer.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use http::header::{
    CONNECTION, CONTENT_LENGTH, HOST, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY,
    SEC_WEBSOCKET_VERSION, TRANSFER_ENCODING, UPGRADE,
};
use http::request::Parts;
use http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Version};
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use v2_security::one_header;

pub(super) fn handshake(head: &Parts) -> Result<Vec<(HeaderName, HeaderValue)>, StatusCode> {
    let headers = &head.headers;
    let bad = StatusCode::BAD_REQUEST;
    if head.method != Method::GET
        || head.version != Version::HTTP_11
        || one_header(headers, HOST).is_none_or(HeaderValue::is_empty)
        || !has_token(headers, CONNECTION, "upgrade")
        || !has_token(headers, UPGRADE, "websocket")
        || headers.contains_key(TRANSFER_ENCODING)
        || (headers.contains_key(CONTENT_LENGTH)
            && one_header(headers, CONTENT_LENGTH).is_none_or(|value| value != "0"))
    {
        return Err(bad);
    }
    if one_header(headers, SEC_WEBSOCKET_VERSION).is_none_or(|value| value != "13") {
        return Err(StatusCode::UPGRADE_REQUIRED);
    }
    let key = one_header(headers, SEC_WEBSOCKET_KEY).ok_or(bad)?;
    if key.as_bytes().len() != 24
        || STANDARD.decode_slice(key.as_bytes(), &mut [0; 18]).ok() != Some(16)
    {
        return Err(bad);
    }
    let accept = HeaderValue::from_str(&derive_accept_key(key.as_bytes()))
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(vec![
        (CONNECTION, HeaderValue::from_static("Upgrade")),
        (UPGRADE, HeaderValue::from_static("websocket")),
        (SEC_WEBSOCKET_ACCEPT, accept),
    ])
}

/// Whether a header that is a list holds this word.
pub(crate) fn has_token(headers: &HeaderMap, name: HeaderName, token: &str) -> bool {
    headers
        .get_all(name)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|value| value.trim().eq_ignore_ascii_case(token))
}

#[cfg(test)]
mod tests {
    use http::Request;

    use super::*;

    fn opening() -> Parts {
        Request::builder()
            .uri("/socket")
            .header(HOST, "example.test")
            .header(CONNECTION, "keep-alive")
            .header(CONNECTION, "Upgrade")
            .header(UPGRADE, "websocket")
            .header(SEC_WEBSOCKET_VERSION, "13")
            .header(SEC_WEBSOCKET_KEY, "dGhlIHNhbXBsZSBub25jZQ==")
            .body(())
            .unwrap()
            .into_parts()
            .0
    }

    #[test]
    fn handshake_matches_rfc() {
        let answer = handshake(&opening()).unwrap();
        let key = HeaderValue::from_static("s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
        assert!(answer.contains(&(SEC_WEBSOCKET_ACCEPT, key)));
    }

    #[test]
    fn handshake_denies_bad_or_duplicate_nonce_and_negotiates_version() {
        let mut request = opening();
        request.headers.append(
            SEC_WEBSOCKET_KEY,
            HeaderValue::from_static("dGhlIHNhbXBsZSBub25jZQ=="),
        );
        assert_eq!(handshake(&request).unwrap_err(), StatusCode::BAD_REQUEST);
        request.headers.insert(
            SEC_WEBSOCKET_KEY,
            HeaderValue::from_static("AAAAAAAAAAAAAAAAAAAAAA+A"),
        );
        assert_eq!(handshake(&request).unwrap_err(), StatusCode::BAD_REQUEST);
        request
            .headers
            .insert(SEC_WEBSOCKET_VERSION, HeaderValue::from_static("12"));
        assert_eq!(handshake(&request).unwrap_err(), StatusCode::UPGRADE_REQUIRED);
    }
}
