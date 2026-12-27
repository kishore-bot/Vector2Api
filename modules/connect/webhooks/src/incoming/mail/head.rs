//! The header block of a message or of a part: folded lines joined, names in
//! small letters, every size limited.

use super::Result;

const MAX_HEAD: usize = 32 * 1024;
const MAX_LINES: usize = 500;
/// One physical line, and one value after its folded lines are joined.
const MAX_LINE: usize = 998;
const MAX_VALUE: usize = 8 * 1024;

pub(super) struct Head(Vec<(String, String)>);

impl Head {
    /// A header that a message has once. Twice is refused: two readers of one
    /// message could believe different ones.
    pub(super) fn one<'a>(&'a self, name: &'a str) -> Result<Option<&'a str>> {
        let mut lines = self.all(name);
        let found = lines.next();
        if lines.next().is_some() {
            return Err("a single-value MIME header was repeated");
        }
        Ok(found)
    }

    /// Every value of this name, in the order of the message.
    pub(super) fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> {
        self.0.iter().filter(move |(key, _)| key == name).map(|(_, value)| value.as_str())
    }
}

/// The headers, and what follows the empty line.
pub(super) fn split(raw: &[u8]) -> Result<(Head, &[u8])> {
    if let Some(body) = raw.strip_prefix(b"\r\n").or_else(|| raw.strip_prefix(b"\n")) {
        return Ok((Head(Vec::new()), body));
    }
    let start = raw.iter().position(|&byte| byte == b'\n').ok_or("the MIME header is incomplete")?;
    let ending: &[u8] = if start > 0 && raw[start - 1] == b'\r' { b"\r\n\r\n" } else { b"\n\n" };
    let at = raw.windows(ending.len()).take(MAX_HEAD + 1).position(|segment| segment == ending)
        .ok_or("the MIME header is incomplete or too large")?;
    // Old senders put other bytes into headers. They are shown as U+FFFD.
    let text = String::from_utf8_lossy(&raw[..at]);
    let mut headers: Vec<(String, String)> = Vec::new();
    for (at, line) in text.lines().enumerate() {
        if at >= MAX_LINES || line.len() > MAX_LINE || line.chars().any(|c| c.is_control() && c != '\t') {
            return Err("the MIME header exceeds its limits");
        }
        if line.starts_with([' ', '\t']) {
            let Some((_, value)) = headers.last_mut() else { return Err("the MIME header cannot start folded") };
            value.push(' ');
            value.push_str(line.trim());
            if value.len() > MAX_VALUE {
                return Err("a MIME header value exceeds its limit");
            }
            continue;
        }
        let (name, value) = line.split_once(':').ok_or("a MIME header has no name")?;
        if name.is_empty() || !name.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err("a MIME header name is invalid");
        }
        headers.push((name.to_ascii_lowercase(), value.trim().into()));
    }
    Ok((Head(headers), &raw[at + ending.len()..]))
}
