//! Which web pages may use this server: for live connections, and for requests
//! that carry a cookie.

use http::header::{HOST, ORIGIN};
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

/// The websites that may send a cookie with a request: this server itself, and
/// those of `[cors] origins`. The one rule for every cookie of the engine.
pub struct Origins(Box<[Box<str>]>);

impl Origins {
    /// `*` names no website, so it is not kept.
    pub fn new(listed: &[String]) -> Self {
        Self(
            listed
                .iter()
                .filter(|origin| *origin != "*")
                .map(|origin| origin.as_str().into())
                .collect(),
        )
    }

    /// Exactly one `Origin`, of this server or listed. No `Origin` is refused.
    pub fn allows(&self, headers: &HeaderMap) -> bool {
        let Some(origin) = one_header(headers, ORIGIN) else {
            return false;
        };
        let origin = origin.as_bytes();
        let mut listed = self.0.iter();
        if listed.any(|one| one.as_bytes().eq_ignore_ascii_case(origin)) || own_origin(origin, headers) {
            return true;
        }
        // HTTP/2 and HTTP/3 send no Host header. A browser says here that the page is
        // of this server, and a script of a page cannot set this header.
        one_header(headers, HeaderName::from_static("sec-fetch-site"))
            .is_some_and(|site| site.as_bytes() == b"same-origin")
    }
}

/// `https://` and the `Host` of the request, without the usual port.
fn own_origin(origin: &[u8], headers: &HeaderMap) -> bool {
    let Some(host) = headers.get(HOST).map(|host| host.as_bytes()) else {
        return false;
    };
    let host = host.strip_suffix(b":443").unwrap_or(host);
    let Some((scheme, rest)) = origin.split_at_checked(b"https://".len()) else {
        return false;
    };
    !host.is_empty() && scheme.eq_ignore_ascii_case(b"https://") && rest.eq_ignore_ascii_case(host)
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
