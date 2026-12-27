//! Bytes in JSON: base64url (RFC 4648 section 5). Written without padding; read
//! with or without it.

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Writes the bytes as a quoted JSON string, in one pass.
pub fn write_bytes(out: &mut Vec<u8>, raw: &[u8]) {
    out.reserve(raw.len().div_ceil(3) * 4 + 2);
    out.push(b'"');
    encode_into(out, raw);
    out.push(b'"');
}

/// Writes the base64url text of the bytes, without quotes.
pub fn encode_into(out: &mut Vec<u8>, raw: &[u8]) {
    for chunk in raw.chunks(3) {
        let mut word = 0u32;
        for (place, byte) in chunk.iter().enumerate() {
            word |= u32::from(*byte) << (16 - 8 * place);
        }
        for place in 0..=chunk.len() {
            out.push(ALPHABET[(word >> (18 - 6 * place) & 63) as usize]);
        }
    }
}

/// How many bytes the text holds. None when it is not base64url.
#[must_use]
pub fn decoded_len(text: &str) -> Option<usize> {
    let body = text.trim_end_matches('=');
    let padding = text.len() - body.len();
    let rest = body.len() % 4;
    if rest == 1 || padding > 2 || (padding > 0 && !text.len().is_multiple_of(4)) {
        return None;
    }
    let known = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_';
    body.bytes().all(known).then(|| body.len() / 4 * 3 + rest.saturating_sub(1))
}

/// The bytes of a base64url text. None when it is not one.
#[must_use]
pub fn decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(decoded_len(text)?);
    let (mut word, mut bits) = (0u32, 0u32);
    for byte in text.bytes().take_while(|byte| *byte != b'=') {
        let value = ALPHABET.iter().position(|known| *known == byte)?;
        word = (word << 6) | u32::try_from(value).ok()?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(u8::try_from((word >> bits) & 0xff).ok()?);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::{decoded_len, write_bytes};

    #[test]
    fn bytes_are_written_without_padding() {
        let mut out = Vec::new();
        write_bytes(&mut out, &[0xfb, 0xff, 0x00, 0x01]);
        assert_eq!(out, b"\"-_8AAQ\"");
    }

    #[test]
    fn the_length_of_the_bytes_is_known_from_the_text() {
        assert_eq!(decoded_len(""), Some(0));
        assert_eq!(decoded_len("AQ"), Some(1));
        assert_eq!(decoded_len("AQ=="), Some(1));
        assert_eq!(decoded_len("-_8AAQ"), Some(4));
        assert_eq!(decoded_len("A"), None);
        assert_eq!(decoded_len("AQ+/"), None);
        assert_eq!(decoded_len("AQ="), None);
    }
}
