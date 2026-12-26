//! A request that may write and carries the session cookie must come from a
//! website that may use it. A browser sends the cookie by itself, so without this
//! a foreign page could write as the user.

use http::header::{COOKIE, HOST, ORIGIN};
use http::{HeaderMap, Method};

use crate::origin::one_header;

/// The rule of 1.0.0 for `[session]`: every method but GET and HEAD that has the
/// cookie needs exactly one `Origin`, of this server or of `[cors] origins`.
pub struct WriteRule {
    cookie: Box<str>,
    /// `*` names no website, so it is not kept.
    listed: Box<[Box<str>]>,
}

impl WriteRule {
    pub fn new(cookie: &str, listed: &[String]) -> Self {
        Self {
            cookie: cookie.into(),
            listed: listed
                .iter()
                .filter(|origin| *origin != "*")
                .map(|origin| origin.as_str().into())
                .collect(),
        }
    }

    /// True when the request must be answered with 403.
    pub fn refuses(&self, method: &Method, headers: &HeaderMap) -> bool {
        if *method == Method::GET || *method == Method::HEAD || !self.has_cookie(headers) {
            return false;
        }
        let Some(origin) = one_header(headers, ORIGIN) else {
            return true;
        };
        let origin = origin.as_bytes();
        let mut listed = self.listed.iter();
        if listed.any(|one| one.as_bytes().eq_ignore_ascii_case(origin)) || own_origin(origin, headers) {
            return false;
        }
        // HTTP/2 and HTTP/3 send no Host header. A browser says here that the page is
        // of this server, and a script of a page cannot set this header.
        one_header(headers, http::HeaderName::from_static("sec-fetch-site"))
            .is_none_or(|site| site.as_bytes() != b"same-origin")
    }

    /// HTTP/2 and HTTP/3 may send one cookie per header line.
    fn has_cookie(&self, headers: &HeaderMap) -> bool {
        headers.get_all(COOKIE).iter().any(|line| {
            line.as_bytes().split(|&byte| byte == b';').any(|part| {
                let name = part.split(|&byte| byte == b'=').next().unwrap_or(part);
                name.trim_ascii() == self.cookie.as_bytes()
            })
        })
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
