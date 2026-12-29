//! Body bytes for the wire: base64 lines, and the SMTP data rules (no bare line
//! break, dot stuffing, the end line). Every body is base64, so no byte of the text
//! can start a line of its own; the check below still guards the header lines.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

/// The line that ends the data. Sent alone, after the data, as its own step.
pub(crate) const END: &[u8] = b".\r\n";

/// Base64 in lines of 76 characters, each ending with CRLF.
pub(crate) fn base64_lines(data: &[u8]) -> String {
    let encoded = STANDARD.encode(data);
    let mut out = String::with_capacity(encoded.len() + encoded.len() / 38 + 2);
    for chunk in encoded.as_bytes().chunks(76) {
        // Base64 is ASCII, so each chunk is valid UTF-8.
        out.push_str(std::str::from_utf8(chunk).unwrap_or(""));
        out.push_str("\r\n");
    }
    out
}

/// True when a LF has no CR before it, or a CR has no LF after it. A bare line break
/// in the data is how a message could hide a second message (SMTP smuggling).
pub(crate) fn has_bare_break(data: &[u8]) -> bool {
    data.iter().enumerate().any(|(index, &byte)| {
        (byte == b'\n' && (index == 0 || data[index - 1] != b'\r'))
            || (byte == b'\r' && data.get(index + 1) != Some(&b'\n'))
    })
}

/// The data with a dot added to every line that starts with one. It is closed with
/// CRLF if it is not already. The caller sends `END` after it.
pub(crate) fn dot_stuff(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 16);
    let mut line_start = true;
    for &byte in data {
        if line_start && byte == b'.' {
            out.push(b'.');
        }
        out.push(byte);
        line_start = byte == b'\n';
    }
    if !line_start {
        out.extend_from_slice(b"\r\n");
    }
    out
}
