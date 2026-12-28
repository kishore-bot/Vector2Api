//! Login by cookie. The parser is in `v2-core`, below the router.

use std::sync::Arc;

use http::header::ORIGIN;
use http::{HeaderMap, Method};
use v2_core::Error;
use v2_core::cookies::{Twice, cookie_value};

use crate::origin::Origins;

const MAX_TOKEN: usize = 8192;

/// Whether a cookie name may be used for credentials: a browser takes such a name
/// only over HTTPS, so another page of the same site cannot plant it.
pub fn guarded_name(name: &str) -> bool {
    let rest = name
        .strip_prefix("__Host-")
        .or_else(|| name.strip_prefix("__Secure-"));
    rest.is_some_and(|rest| !rest.is_empty())
        && name.len() <= 256
        && name
            .bytes()
            .all(|b| b.is_ascii_graphic() && !b"()<>@,;:\\\"/[]?={}".contains(&b))
}

/// Login by cookie: the cookie that holds the token, and the websites that may
/// send it with a request that changes something.
pub struct CookieLogin {
    pub name: Box<str>,
    pub origins: Arc<Origins>,
}

impl CookieLogin {
    /// The token of the cookie. A browser sends a cookie by itself, so every
    /// method that may write needs exactly one allowed `Origin`.
    pub fn token<'a>(&self, method: &Method, headers: &'a HeaderMap) -> Result<&'a [u8], Error> {
        let found = cookie_value(headers, &self.name).map_err(|Twice| Error::UnknownCaller)?;
        let token = found
            .filter(|token| (1..=MAX_TOKEN).contains(&token.len()))
            .ok_or(Error::UnknownCaller)?;
        // A browser leaves Origin out only for a read of its own site. A WebSocket
        // handshake is a GET with an Origin, so a named one is always checked.
        let read = *method == Method::GET || *method == Method::HEAD;
        if (read && !headers.contains_key(ORIGIN)) || self.origins.allows(headers) {
            return Ok(token);
        }
        Err(Error::Forbidden)
    }
}

#[cfg(test)]
mod tests {
    use http::HeaderValue;

    use super::*;

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.append(*name, HeaderValue::from_static(value));
        }
        headers
    }

    #[test]
    fn a_cookie_writes_only_from_an_allowed_origin() {
        let login = CookieLogin {
            name: "__Host-access".into(),
            origins: Arc::new(Origins::new(&["https://a.example".to_owned()])),
        };
        let ask = |method, pairs: &[(&'static str, &'static str)]| {
            login.token(&method, &headers(pairs)).map(<[u8]>::to_vec)
        };
        let cookie = ("cookie", "x=1; __Host-access=abc");
        let good = ("origin", "https://a.example");
        assert_eq!(ask(Method::GET, &[cookie]), Ok(b"abc".to_vec()));
        assert_eq!(ask(Method::POST, &[cookie, good]), Ok(b"abc".to_vec()));
        assert_eq!(ask(Method::POST, &[cookie]), Err(Error::Forbidden));
        let foreign = [cookie, ("origin", "https://b.example")];
        assert_eq!(ask(Method::GET, &foreign), Err(Error::Forbidden));
        for bad in ["null", "https://b.example", "https://a.example.evil"] {
            let pairs = [cookie, ("origin", bad)];
            assert_eq!(ask(Method::DELETE, &pairs), Err(Error::Forbidden));
        }
        let twice = [cookie, good, good];
        assert_eq!(ask(Method::POST, &twice), Err(Error::Forbidden));
        let two = [cookie, ("cookie", "__Host-access=def"), good];
        assert_eq!(ask(Method::POST, &two), Err(Error::UnknownCaller));
        let other = [("cookie", "__Host-accessx=abc"), good];
        assert_eq!(ask(Method::POST, &other), Err(Error::UnknownCaller));
    }

    #[test]
    fn only_prefixed_names_hold_credentials() {
        for good in ["__Host-access", "__Secure-refresh"] {
            assert!(guarded_name(good), "{good}");
        }
        for bad in ["access", "__Host-", "__host-a", "__Host-a b", "__Host-a=b", "__Host-a;"] {
            assert!(!guarded_name(bad), "{bad}");
        }
    }
}
