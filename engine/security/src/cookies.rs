//! Cookies of a request: one parser, and login by cookie.

use std::sync::Arc;

use http::header::{COOKIE, ORIGIN};
use http::{HeaderMap, Method};
use v2_core::Error;

use crate::origin::Origins;

const MAX_TOKEN: usize = 8192;

/// A cookie that was sent twice. Which one counts would be a guess.
#[derive(Debug, PartialEq, Eq)]
pub struct Twice;

/// The value of the cookie `name`. HTTP/2 and HTTP/3 may send one cookie per
/// header line.
pub fn cookie_value<'a>(headers: &'a HeaderMap, name: &str) -> Result<Option<&'a [u8]>, Twice> {
    let mut found = None;
    for (known, value) in cookies(headers) {
        if let Some(value) = value
            && known == name.as_bytes()
            && found.replace(value).is_some()
        {
            return Err(Twice);
        }
    }
    Ok(found)
}

/// Whether the request names the cookie at all, also without a value or twice.
pub fn has_cookie(headers: &HeaderMap, name: &str) -> bool {
    cookies(headers).any(|(known, _)| known == name.as_bytes())
}

/// Each cookie as its name without spaces around it, and its value if it has `=`.
fn cookies(headers: &HeaderMap) -> impl Iterator<Item = (&[u8], Option<&[u8]>)> {
    let lines = headers.get_all(COOKIE).into_iter();
    let parts = lines.flat_map(|line| line.as_bytes().split(|&byte| byte == b';'));
    parts.map(|part| match part.iter().position(|&byte| byte == b'=') {
        Some(at) => (part[..at].trim_ascii(), Some(part[at + 1..].trim_ascii_end())),
        None => (part.trim_ascii(), None),
    })
}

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
    fn spaces_around_a_name_do_not_hide_a_cookie() {
        let spaced = headers(&[("cookie", "a=1;  __Host-s =x")]);
        assert_eq!(cookie_value(&spaced, "__Host-s"), Ok(Some(&b"x"[..])));
        let twice = headers(&[("cookie", "__Host-s=x; __Host-s =y")]);
        assert_eq!(cookie_value(&twice, "__Host-s"), Err(Twice));
        let bare = headers(&[("cookie", "__Host-s")]);
        assert!(has_cookie(&bare, "__Host-s"));
        assert_eq!(cookie_value(&bare, "__Host-s"), Ok(None));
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
