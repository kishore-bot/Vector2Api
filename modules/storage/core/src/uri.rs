//! URI encoding as the signing rules of the providers ask for: every byte except
//! `A-Z a-z 0-9 - . _ ~` becomes `%XX` in upper case. `/` stays when asked.

const HEX: &[u8; 16] = b"0123456789ABCDEF";

/// `text` encoded for a URI. `keep_slash` leaves `/` as it is, for a path.
pub fn encode(text: &str, keep_slash: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        let plain = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') || (keep_slash && byte == b'/');
        if plain {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_like_the_rules_say() {
        assert_eq!(encode("a b/c~d", false), "a%20b%2Fc~d");
        assert_eq!(encode("a b/c", true), "a%20b/c");
        assert_eq!(encode("é", false), "%C3%A9");
    }
}
