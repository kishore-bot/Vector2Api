//! Cookies of a request: one parser for the router, the login and the modules.

use http::HeaderMap;
use http::header::COOKIE;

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
    fn spaces_around_a_name_do_not_hide_a_cookie() {
        let spaced = headers(&[("cookie", "a=1;  __Host-s =x")]);
        assert_eq!(cookie_value(&spaced, "__Host-s"), Ok(Some(&b"x"[..])));
        let twice = headers(&[("cookie", "__Host-s=x; __Host-s =y")]);
        assert_eq!(cookie_value(&twice, "__Host-s"), Err(Twice));
        let bare = headers(&[("cookie", "__Host-s")]);
        assert!(has_cookie(&bare, "__Host-s"));
        assert_eq!(cookie_value(&bare, "__Host-s"), Ok(None));
    }
}
