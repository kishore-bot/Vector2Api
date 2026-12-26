//! Headers that the engine adds where an answer is finished.

use http::{HeaderMap, HeaderName, HeaderValue};

/// Name and value pairs, made once at startup.
pub type Extra = [(HeaderName, HeaderValue)];

/// Adds each header that the answer does not have yet, so a handler's own stays.
pub fn add_missing(headers: &mut HeaderMap, extra: &Extra) {
    for (name, value) in extra {
        if !headers.contains_key(name) {
            headers.insert(name.clone(), value.clone());
        }
    }
}

/// `add_missing` for the header list of a `Response`.
pub fn push_missing(headers: &mut Vec<(HeaderName, HeaderValue)>, extra: &Extra) {
    for (name, value) in extra {
        if !headers.iter().any(|(found, _)| found == name) {
            headers.push((name.clone(), value.clone()));
        }
    }
}
