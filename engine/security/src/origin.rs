//! Which web pages may open a live connection.

use http::header::ORIGIN;
use http::{HeaderMap, HeaderName, HeaderValue};

/// A browser sends one Origin, and it must be listed exactly. Other clients
/// send none.
pub fn origin_allowed(headers: &HeaderMap, allowed_origins: &[String]) -> bool {
    if !headers.contains_key(ORIGIN) {
        return true;
    }
    one_header(headers, ORIGIN)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|origin| allowed_origins.iter().any(|allowed| allowed == origin))
}

/// The value of a header that was sent exactly once.
pub fn one_header(headers: &HeaderMap, name: HeaderName) -> Option<&HeaderValue> {
    let mut values = headers.get_all(name).into_iter();
    let first = values.next()?;
    values.next().is_none().then_some(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_listed_origin_or_none_is_allowed() {
        let allowed = ["https://example.test".to_owned()];
        let mut headers = HeaderMap::new();
        assert!(origin_allowed(&headers, &allowed));
        assert!(origin_allowed(&headers, &[]));
        headers.insert(ORIGIN, HeaderValue::from_static("https://example.test"));
        assert!(origin_allowed(&headers, &allowed));
        assert!(!origin_allowed(&headers, &[]));
        headers.insert(ORIGIN, HeaderValue::from_static("null"));
        assert!(!origin_allowed(&headers, &allowed));
        headers.insert(ORIGIN, HeaderValue::from_static("https://example.test"));
        headers.append(ORIGIN, HeaderValue::from_static("https://example.test"));
        assert!(!origin_allowed(&headers, &allowed));
    }
}
