//! `application/x-www-form-urlencoded`: `name=value&name=value`, UTF-8.

use percent_encoding::percent_decode;

/// The most pairs of one body.
pub(super) const MOST_PAIRS: usize = 1000;

/// Each pair decoded. None: not written that way, not UTF-8, or too many.
pub(super) fn pairs(body: &[u8]) -> Option<Vec<(String, String)>> {
    let mut found = Vec::new();
    for pair in body.split(|&byte| byte == b'&').filter(|pair| !pair.is_empty()) {
        if found.len() == MOST_PAIRS {
            return None;
        }
        let at = pair.iter().position(|&byte| byte == b'=')?;
        found.push((decode(&pair[..at])?, decode(&pair[at + 1..])?));
    }
    Some(found)
}

fn decode(text: &[u8]) -> Option<String> {
    // Every `%` starts two hex digits.
    let mut rest = text;
    while let Some(at) = rest.iter().position(|&byte| byte == b'%') {
        let hex = rest.get(at + 1..at + 3)?;
        if !hex.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        rest = &rest[at + 3..];
    }
    let spaced: Vec<u8> = text.iter().map(|&byte| if byte == b'+' { b' ' } else { byte }).collect();
    percent_decode(&spaced).decode_utf8().ok().map(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairs_are_decoded_or_the_body_is_refused() {
        let found = pairs(b"a=1+2&b=%C3%A9%26&a=&&c=%2B").unwrap();
        let wanted = [("a", "1 2"), ("b", "é&"), ("a", ""), ("c", "+")];
        assert_eq!(found, wanted.map(|(name, value)| (name.to_owned(), value.to_owned())));
        for bad in [&b"a"[..], b"a=%", b"a=%2", b"a=%zz", b"a=%ff", b"\xff=1"] {
            assert!(pairs(bad).is_none(), "{bad:?}");
        }
        assert!(pairs("a=1&".repeat(1001).as_bytes()).is_none());
    }
}
