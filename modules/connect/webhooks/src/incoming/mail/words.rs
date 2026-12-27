//! Charsets and the encoded words of headers (RFC 2047), `=?utf-8?B?...?=`.
//! What cannot be decoded stays as it was written.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

/// The bytes 0x80 to 0x9F of windows-1252. The others are those of Latin-1.
const WINDOWS_1252: [char; 32] = [
    '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}',
    '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
];

/// None for a charset that is not read here, or bytes that are not of it.
pub(super) fn charset(name: &str, bytes: &[u8]) -> Option<String> {
    match name.to_ascii_lowercase().as_str() {
        "utf-8" => std::str::from_utf8(bytes).ok().map(str::to_owned),
        "us-ascii" => bytes.is_ascii().then(|| bytes.iter().map(|&byte| char::from(byte)).collect()),
        // Mail that says Latin-1 is nearly always windows-1252, as browsers know.
        "iso-8859-1" | "windows-1252" => Some(bytes.iter().map(|&byte| match byte {
            0x80..=0x9f => WINDOWS_1252[usize::from(byte - 0x80)],
            _ => char::from(byte),
        }).collect()),
        _ => None,
    }
}

/// A line break or a NUL that was hidden in an encoding becomes a space.
pub(super) fn visible(text: &str) -> String {
    text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

struct Word<'a> {
    charset: &'a str,
    bytes: Vec<u8>,
    /// How many bytes of the text it takes.
    len: usize,
}

/// The word at the start of `text`, when there is a whole one.
fn word(text: &str) -> Option<Word<'_>> {
    let rest = text.strip_prefix("=?")?;
    let (charset, rest) = rest.split_once('?')?;
    let (encoding, rest) = rest.split_once('?')?;
    // The encoded text has no `?` and no space, so the first `?` ends it.
    let end = rest.find(['?', ' ', '\t'])?;
    if !rest[end..].starts_with("?=") {
        return None;
    }
    let coded = &rest[..end];
    let bytes = match encoding {
        "B" | "b" => STANDARD.decode(coded).ok()?,
        "Q" | "q" => q(coded.as_bytes())?,
        _ => return None,
    };
    let len = text.len() - rest.len() + end + 2;
    // `charset*language` (RFC 2231): the language is not used.
    let charset = charset.split('*').next().unwrap_or_default();
    Some(Word { charset, bytes, len })
}

fn q(mut coded: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(coded.len());
    while let Some((&byte, rest)) = coded.split_first() {
        coded = rest;
        match byte {
            b'_' => out.push(b' '),
            b'=' => {
                out.push(hex(coded.get(..2)?)?);
                coded = &coded[2..];
            }
            _ => out.push(byte),
        }
    }
    Some(out)
}

/// The byte that two hex digits write.
pub(super) fn hex(digits: &[u8]) -> Option<u8> {
    let [high, low] = digits else { return None };
    let value = |digit: u8| char::from(digit).to_digit(16);
    u8::try_from(value(*high)? * 16 + value(*low)?).ok()
}

/// Words side by side of one charset, which together may hold one character.
struct Run<'a> {
    charset: &'a str,
    bytes: Vec<u8>,
    written: &'a str,
}

fn flush(run: &mut Option<Run<'_>>, out: &mut String) {
    if let Some(run) = run.take() {
        match charset(run.charset, &run.bytes) {
            Some(text) => out.push_str(&visible(&text)),
            None => out.push_str(run.written),
        }
    }
}

/// `value` with its encoded words decoded. The result is never longer than
/// three times `value`, which the header limit bounds.
pub(super) fn decode(value: &str) -> String {
    let mut out = String::new();
    let mut run: Option<Run<'_>> = None;
    // Where the last word ended, and where the search goes on.
    let (mut done, mut from) = (0, 0);
    while let Some(found) = value[from..].find("=?") {
        let at = from + found;
        let Some(next) = word(&value[at..]) else {
            from = at + 2;
            continue;
        };
        let between = &value[done..at];
        // Space between two words only folds the line: it is not text.
        let joined = run.is_some() && between.chars().all(|c| c == ' ' || c == '\t');
        if !joined {
            flush(&mut run, &mut out);
            out.push_str(between);
        }
        let end = at + next.len;
        match &mut run {
            Some(run) if run.charset.eq_ignore_ascii_case(next.charset) => {
                run.bytes.extend(next.bytes);
                run.written = &value[at - run.written.len() - between.len()..end];
            }
            _ => {
                flush(&mut run, &mut out);
                run = Some(Run { charset: next.charset, bytes: next.bytes, written: &value[at..end] });
            }
        }
        (done, from) = (end, end);
    }
    flush(&mut run, &mut out);
    out.push_str(&value[done..]);
    out
}
