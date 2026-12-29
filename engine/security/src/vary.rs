//! `Vary`: what an answer depends on, so that a cache keeps the right copy.

use http::header::VARY;
use http::{HeaderName, HeaderValue};

/// Adds `line` unless a `Vary` of the answer lists `token` (lower case) or `*`
/// already. Another line is added, so what others wrote stays.
pub fn add_vary(headers: &mut Vec<(HeaderName, HeaderValue)>, token: &str, line: HeaderValue) {
    let listed = headers.iter().any(|(name, value)| {
        *name == VARY
            && value.as_bytes().split(|&byte| byte == b',').any(|one| {
                let one = one.trim_ascii();
                one == b"*" || one.eq_ignore_ascii_case(token.as_bytes())
            })
    });
    if !listed {
        headers.push((VARY, line));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_listed_once() {
        let line = || HeaderValue::from_static("Origin");
        let mut headers = vec![(VARY, HeaderValue::from_static("authorization, cookie"))];
        add_vary(&mut headers, "origin", line());
        add_vary(&mut headers, "origin", line());
        assert_eq!(headers.len(), 2);
        let mut all = vec![(VARY, HeaderValue::from_static("*"))];
        add_vary(&mut all, "origin", line());
        assert_eq!(all.len(), 1);
    }
}
