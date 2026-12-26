//! Header text: encoded words for a subject with non-ASCII text, folded lines for long
//! address lists, and RFC 2231 parameters for a file name that is not ASCII.
//! Lines stay under 78 characters where they can, and far under the 998 of RFC 5322.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

/// Raw bytes per encoded word. 39 bytes become 52 base64 characters; with
/// `=?UTF-8?B?` and `?=` that is 64, so a first line with `Subject: ` stays under 76.
const WORD_BYTES: usize = 39;
/// Characters of one `filename*N*` segment.
const SEGMENT: usize = 60;

/// A `Subject:` line with CRLF at the end. Non-ASCII text, and text that could look
/// like an encoded word, is encoded. A long subject is folded between encoded words.
pub(crate) fn subject_line(value: &str) -> String {
    let plain = value.is_ascii() && !value.contains("=?") && value.len() + 9 <= 76;
    if plain {
        return format!("Subject: {value}\r\n");
    }
    format!("Subject: {}\r\n", encoded_words(value).join("\r\n "))
}

/// One RFC 2047 word per chunk of at most 39 raw bytes, split on character boundaries.
fn encoded_words(value: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut chunk = String::new();
    for c in value.chars() {
        if chunk.len() + c.len_utf8() > WORD_BYTES {
            words.push(word(&chunk));
            chunk.clear();
        }
        chunk.push(c);
    }
    if !chunk.is_empty() || words.is_empty() {
        words.push(word(&chunk));
    }
    words
}

fn word(text: &str) -> String {
    format!("=?UTF-8?B?{}?=", STANDARD.encode(text.as_bytes()))
}

/// `Name: a, b, c` with CRLF at the end. A fold goes before an address that would pass
/// 76 characters. The addresses are plain ASCII (checked before), so a fold never
/// splits one.
pub(crate) fn address_line(name: &str, addresses: &[String]) -> String {
    let mut out = format!("{name}:");
    let mut width = out.len();
    for (index, address) in addresses.iter().enumerate() {
        if index > 0 {
            out.push(',');
            width += 1;
        }
        if width + 1 + address.len() > 76 {
            out.push_str("\r\n ");
            width = 1;
        } else {
            out.push(' ');
            width += 1;
        }
        out.push_str(address);
        width += address.len();
    }
    out.push_str("\r\n");
    out
}

/// The `param` and `param*` parameters of a Content-Type or Content-Disposition, for
/// a file name. `param="..."` is ASCII only (for old readers). `param*N*=` carries the
/// UTF-8 name, percent-encoded per RFC 2231, in segments that never split an escape.
pub(crate) fn filename_params(param: &str, file_name: &str) -> Vec<String> {
    let fallback: String = file_name
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut params = vec![format!("{param}=\"{fallback}\"")];
    let mut segments: Vec<String> = Vec::new();
    let mut current = String::new();
    for byte in file_name.bytes() {
        let token = if byte.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&byte) {
            (byte as char).to_string()
        } else {
            format!("%{byte:02X}")
        };
        if current.len() + token.len() > SEGMENT {
            segments.push(std::mem::take(&mut current));
        }
        current.push_str(&token);
    }
    if !current.is_empty() || segments.is_empty() {
        segments.push(current);
    }
    if segments.len() == 1 {
        params.push(format!("{param}*=utf-8''{}", segments[0]));
    } else {
        for (index, segment) in segments.iter().enumerate() {
            let head = if index == 0 { "utf-8''" } else { "" };
            params.push(format!("{param}*{index}*={head}{segment}"));
        }
    }
    params
}
