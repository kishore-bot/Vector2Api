//! The parameters of `Content-Type` and `Content-Disposition`, with quoted
//! texts, and file names in the form of RFC 2231.

use super::words;

const MAX_PARAMS: usize = 32;
const MAX_PIECES: usize = 16;
const MAX_EXTENDED: usize = 1024;

/// `(name in small letters, value without its quotes)`.
fn all(header: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let Some((_, mut rest)) = header.split_once(';') else { return found };
    while found.len() < MAX_PARAMS {
        let Some(equals) = rest.find('=') else { break };
        // A piece without `=` before this one is left out.
        let name = rest[..equals].rsplit(';').next().unwrap_or_default().trim().to_ascii_lowercase();
        rest = rest[equals + 1..].trim_start();
        let mut value = String::new();
        if let Some(quoted) = rest.strip_prefix('"') {
            let mut end = quoted.len();
            let mut letters = quoted.char_indices();
            while let Some((at, letter)) = letters.next() {
                match letter {
                    '"' => {
                        end = at + 1;
                        break;
                    }
                    '\\' => value.extend(letters.next().map(|(_, next)| next)),
                    _ => value.push(letter),
                }
            }
            rest = &quoted[end..];
        } else {
            let end = rest.find(';').unwrap_or(rest.len());
            value.push_str(rest[..end].trim_end());
            rest = &rest[end..];
        }
        found.push((name, value));
        let Some(next) = rest.find(';') else { break };
        rest = &rest[next + 1..];
    }
    found
}

/// The parameter as it is written, such as a boundary or a charset.
pub(super) fn plain(header: &str, name: &str) -> Option<String> {
    all(header).into_iter().find(|(key, _)| key == name).map(|(_, value)| value)
}

/// A file name: `name*=` or `name*0=`, `name*1=` first, as RFC 6266 says, else
/// `name=`, in which many mailers put encoded words.
pub(super) fn file_name(header: &str, name: &str) -> Option<String> {
    let found = all(header);
    extended(&found, name).or_else(|| {
        found.iter().find(|(key, _)| key == name).map(|(_, value)| words::decode(value))
    })
}

fn percent(text: &str, out: &mut Vec<u8>) -> Option<()> {
    let mut rest = text.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        rest = tail;
        if byte == b'%' {
            out.push(words::hex(rest.get(..2)?)?);
            rest = &rest[2..];
        } else {
            out.push(byte);
        }
    }
    Some(())
}

/// None when there is no extended form, or it is broken: a piece twice or
/// missing, too many, too long, or bytes that are not of its charset.
fn extended(found: &[(String, String)], name: &str) -> Option<String> {
    let prefix = format!("{name}*");
    let mut pieces: Vec<(usize, bool, &str)> = Vec::new();
    for (key, value) in found {
        let Some(rest) = key.strip_prefix(&prefix) else { continue };
        let (number, coded) = match rest.strip_suffix('*') {
            _ if rest.is_empty() => (0, true),
            Some(number) => (number.parse().ok()?, true),
            None => (rest.parse().ok()?, false),
        };
        pieces.push((number, coded, value));
    }
    pieces.sort_by_key(|piece| piece.0);
    if pieces.is_empty() || pieces.len() > MAX_PIECES || pieces.iter().enumerate().any(|(at, piece)| at != piece.0) {
        return None;
    }
    let mut charset = "us-ascii";
    let mut bytes = Vec::new();
    for (at, coded, mut value) in pieces {
        if coded && at == 0 {
            // `charset'language'text`
            let (named, rest) = value.split_once('\'')?;
            (_, value) = rest.split_once('\'')?;
            if !named.is_empty() {
                charset = named;
            }
        }
        if coded {
            percent(value, &mut bytes)?;
        } else {
            bytes.extend_from_slice(value.as_bytes());
        }
        if bytes.len() > MAX_EXTENDED {
            return None;
        }
    }
    words::charset(charset, &bytes).map(|text| words::visible(&text))
}
