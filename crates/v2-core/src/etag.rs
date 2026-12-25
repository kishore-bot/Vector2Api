//! `ETag` and `304 Not Modified` for the GET routes that ask for it.
//!
//! The tag is a hash of the bytes as they are sent, so it is strong: another
//! coding or another user's data gives another tag. It runs after sign-in and
//! the handler, so it saves traffic and never a permission check.

use std::fmt::Write;

use bytes::Bytes;
use http::header::{CACHE_CONTROL, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, ETAG, VARY};
use http::{HeaderMap, HeaderValue, StatusCode, header::IF_NONE_MATCH};
use ring::digest::{SHA256, digest};

use crate::app::Response;

/// The `If-None-Match` lines of a request as one list.
pub(crate) fn wanted(headers: &HeaderMap) -> Box<str> {
    let lines: Vec<&str> = headers
        .get_all(IF_NONE_MATCH)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .collect();
    lines.join(",").into()
}

/// Tags a whole 200 answer, and empties it when the client already has it.
pub(crate) fn apply(mut response: Response, wanted: &str) -> Response {
    if response.status != StatusCode::OK || response.parts.is_some() {
        return response;
    }
    let found = response.headers.iter().find(|(name, _)| *name == ETAG);
    let tag = match found.and_then(|(_, value)| value.to_str().ok()) {
        Some(own) => own.to_string(),
        None => {
            let tag = tag_of(&response.body);
            let value = HeaderValue::from_str(&tag).expect("a tag is hex in quotes");
            response.headers.push((ETAG, value));
            tag
        }
    };
    // Only the client may keep it, and it asks again each time.
    if !response
        .headers
        .iter()
        .any(|(name, _)| *name == CACHE_CONTROL)
    {
        let private = HeaderValue::from_static("private, no-cache");
        response.headers.push((CACHE_CONTROL, private));
    }
    let who = HeaderValue::from_static("authorization, cookie");
    response.headers.push((VARY, who));
    if matches(wanted, &tag) {
        response.status = StatusCode::NOT_MODIFIED;
        response.body = Bytes::new();
        response
            .headers
            .retain(|(name, _)| ![CONTENT_TYPE, CONTENT_LENGTH, CONTENT_ENCODING].contains(name));
    }
    response
}

fn tag_of(body: &[u8]) -> String {
    let hash = digest(&SHA256, body);
    let mut tag = String::from("\"");
    for byte in &hash.as_ref()[..16] {
        let _ = write!(tag, "{byte:02x}");
    }
    tag.push('"');
    tag
}

/// `*` or a list of tags. `If-None-Match` ignores the weak mark.
fn matches(wanted: &str, tag: &str) -> bool {
    let bare = |tag: &str| tag.trim().trim_start_matches("W/").to_string();
    let tag = bare(tag);
    wanted
        .split(',')
        .any(|sent| sent.trim() == "*" || bare(sent) == tag)
}
