//! A request that may write and carries the session cookie must come from a
//! website that may use it. A browser sends the cookie by itself, so without this
//! a foreign page could write as the user.

use std::sync::Arc;

use http::{HeaderMap, Method};

use v2_core::cookies::has_cookie;
use crate::origin::Origins;

/// The rule of 1.0.0 for `[session]`: every method but GET and HEAD that has the
/// cookie needs exactly one `Origin`, of this server or of `[cors] origins`.
pub struct WriteRule {
    cookie: Box<str>,
    origins: Arc<Origins>,
}

impl WriteRule {
    pub fn new(cookie: &str, listed: &[String]) -> Self {
        Self::of(cookie, Arc::new(Origins::new(listed)))
    }

    /// The same with websites that are shared with other rules.
    pub fn of(cookie: &str, origins: Arc<Origins>) -> Self {
        Self { cookie: cookie.into(), origins }
    }

    /// True when the request must be answered with 403.
    pub fn refuses(&self, method: &Method, headers: &HeaderMap) -> bool {
        if *method == Method::GET || *method == Method::HEAD {
            return false;
        }
        has_cookie(headers, &self.cookie) && !self.origins.allows(headers)
    }
}

#[cfg(test)]
mod tests {
    use http::{HeaderName, HeaderValue};

    use super::*;

    const OWN: &str = "https://shop.example.com";
    const SESSION: (&str, &str) = ("cookie", "a=1; __Host-session=x");

    fn rule() -> WriteRule {
        WriteRule::new("__Host-session", &[OWN.to_owned(), "*".to_owned()])
    }

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|(name, value)| {
                let name = HeaderName::from_bytes(name.as_bytes()).unwrap();
                (name, HeaderValue::from_str(value).unwrap())
            })
            .collect()
    }

    #[test]
    fn a_write_with_the_cookie_needs_a_website_that_may() {
        let refused: [&[(&str, &str)]; 6] = [
            &[SESSION],
            &[SESSION, ("origin", "https://evil.example")],
            &[SESSION, ("origin", "null")],
            &[SESSION, ("origin", "*")],
            &[SESSION, ("origin", OWN), ("origin", OWN)],
            &[SESSION, ("origin", "https://other.example"), ("sec-fetch-site", "same-site")],
        ];
        for pairs in refused {
            assert!(rule().refuses(&Method::POST, &headers(pairs)), "{pairs:?}");
            assert!(!rule().refuses(&Method::GET, &headers(pairs)));
        }
        let allowed: [&[(&str, &str)]; 2] = [
            &[SESSION, ("origin", OWN)],
            &[SESSION, ("origin", "https://api.example"), ("sec-fetch-site", "same-origin")],
        ];
        for pairs in allowed {
            assert!(!rule().refuses(&Method::POST, &headers(pairs)), "{pairs:?}");
        }
    }

    #[test]
    fn the_host_header_of_http_1_names_this_server() {
        for (host, origin, refused) in [
            ("api.example", "https://api.example", false),
            ("API.example:443", "https://api.example", false),
            ("api.example:8443", "https://api.example:8443", false),
            ("api.example", "http://api.example", true),
            ("api.example", "https://api.example:8443", true),
        ] {
            let found = headers(&[SESSION, ("host", host), ("origin", origin)]);
            assert_eq!(rule().refuses(&Method::POST, &found), refused, "{host} {origin}");
        }
    }

    #[test]
    fn without_the_cookie_nothing_changes() {
        for cookie in ["", "__Host-session2=x", "a=__Host-session"] {
            let found = headers(&[("cookie", cookie), ("origin", "https://evil.example")]);
            assert!(!rule().refuses(&Method::POST, &found), "{cookie}");
        }
    }
}
