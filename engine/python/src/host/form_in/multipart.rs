//! `multipart/form-data` (RFC 7578) as it arrives, in any pieces. Strict: a body
//! that no browser or client would send is refused, not guessed at.

use memchr::memmem;

/// The headers of one part.
const MOST_HEAD: usize = 8 * 1024;
const MOST_NAME: usize = 200;
const MOST_FILENAME: usize = 1024;

/// The body is not a form. The text says where.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Bad(pub(super) &'static str);

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Head {
    pub name: String,
    pub filename: Option<String>,
    pub content_type: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Event {
    Part(Head),
    Data(Vec<u8>),
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Start,
    /// Just after a delimiter: a new part, or the end of the form.
    Delimited,
    Head,
    Body,
    Done,
}

pub(super) struct Parser {
    /// `\r\n--boundary`
    delimiter: Vec<u8>,
    buffer: Vec<u8>,
    state: State,
}

/// The boundary of a `Content-Type: multipart/form-data; boundary=...`.
pub(super) fn boundary(value: &str) -> Option<&str> {
    let found = value.split(';').skip(1).find_map(|part| {
        let (name, value) = part.split_once('=')?;
        name.trim().eq_ignore_ascii_case("boundary").then_some(value.trim())
    })?;
    let found = found.strip_prefix('"').and_then(|inside| inside.strip_suffix('"')).unwrap_or(found);
    let fits = (1..=70).contains(&found.len())
        && found.bytes().all(|b| b.is_ascii_alphanumeric() || b"'()+_,-./:=? ".contains(&b))
        && !found.ends_with(' ');
    fits.then_some(found)
}

impl Parser {
    pub(super) fn new(boundary: &str) -> Self {
        Self { delimiter: format!("\r\n--{boundary}").into_bytes(), buffer: Vec::new(), state: State::Start }
    }

    pub(super) fn push(&mut self, piece: &[u8]) {
        if self.state != State::Done {
            self.buffer.extend_from_slice(piece);
        }
    }

    /// The next thing in what was pushed. None: push more.
    pub(super) fn next(&mut self) -> Result<Option<Event>, Bad> {
        loop {
            match self.state {
                State::Done => return Ok(None),
                State::Start => {
                    let first = &self.delimiter[2..];
                    let seen = first.len().min(self.buffer.len());
                    if self.buffer[..seen] != first[..seen] {
                        return Err(Bad("does not start with its boundary"));
                    }
                    if seen < first.len() {
                        return Ok(None);
                    }
                    self.buffer.drain(..seen);
                    self.state = State::Delimited;
                }
                State::Delimited => {
                    let Some(next) = self.buffer.get(..2) else { return Ok(None) };
                    if next == b"--" {
                        self.state = State::Done;
                        self.buffer = Vec::new();
                        return Ok(None);
                    }
                    if next != b"\r\n" {
                        return Err(Bad("has a boundary that is not followed by a new line"));
                    }
                    self.buffer.drain(..2);
                    self.state = State::Head;
                }
                State::Head => {
                    let window = &self.buffer[..self.buffer.len().min(MOST_HEAD)];
                    let Some(end) = memmem::find(window, b"\r\n\r\n") else {
                        return match self.buffer.len() < MOST_HEAD {
                            true => Ok(None),
                            false => Err(Bad("has a part with headers that are too long")),
                        };
                    };
                    let head = head(&self.buffer[..end])?;
                    self.buffer.drain(..end + 4);
                    self.state = State::Body;
                    return Ok(Some(Event::Part(head)));
                }
                State::Body => {
                    return Ok(match memmem::find(&self.buffer, &self.delimiter) {
                        Some(0) => {
                            self.buffer.drain(..self.delimiter.len());
                            self.state = State::Delimited;
                            Some(Event::End)
                        }
                        Some(at) => Some(Event::Data(self.buffer.drain(..at).collect())),
                        None => {
                            // The end may be the start of a delimiter, so it waits.
                            let sure = self.buffer.len().saturating_sub(self.delimiter.len() - 1);
                            (sure > 0).then(|| Event::Data(self.buffer.drain(..sure).collect()))
                        }
                    });
                }
            }
        }
    }

    /// Whether the form was closed.
    pub(super) fn complete(&self) -> bool {
        self.state == State::Done
    }
}

fn head(bytes: &[u8]) -> Result<Head, Bad> {
    let text = std::str::from_utf8(bytes).map_err(|_| Bad("has a header that is not UTF-8"))?;
    let mut found = Head::default();
    let mut disposed = false;
    for line in text.split("\r\n") {
        if line.bytes().any(|b| matches!(b, b'\r' | b'\n' | 0)) {
            return Err(Bad("has a header with a line break or a NUL"));
        }
        let Some((name, value)) = line.split_once(':') else { return Err(Bad("has a header without a colon")) };
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-disposition") {
            if disposed {
                return Err(Bad("has a part with two Content-Disposition headers"));
            }
            disposed = true;
            disposition(value, &mut found)?;
        } else if name.eq_ignore_ascii_case("content-type") {
            if found.content_type.replace(value.to_owned()).is_some() {
                return Err(Bad("has a part with two Content-Type headers"));
            }
        } else if name.eq_ignore_ascii_case("content-transfer-encoding") {
            return Err(Bad("uses Content-Transfer-Encoding, which RFC 7578 forbids"));
        }
    }
    if !disposed || found.name.is_empty() {
        return Err(Bad("has a part without a name"));
    }
    Ok(found)
}

/// `form-data; name="a"; filename="b"`. A browser writes a quote and a line
/// break in a name as `%22`, `%0D` and `%0A`; they stay as they are.
fn disposition(value: &str, into: &mut Head) -> Result<(), Bad> {
    let bad = Bad("has a Content-Disposition that cannot be read");
    let (kind, mut rest) = value.split_once(';').ok_or(Bad("has a part without a name"))?;
    if !kind.trim().eq_ignore_ascii_case("form-data") {
        return Err(Bad("has a part that is not form-data"));
    }
    let mut named = false;
    while !rest.trim().is_empty() {
        let (name, after) = rest.trim_start().split_once('=').ok_or(Bad(bad.0))?;
        let (text, left) = match after.strip_prefix('"') {
            Some(inside) => quoted(inside).ok_or(Bad(bad.0))?,
            None => {
                let end = after.find(';').unwrap_or(after.len());
                (after[..end].trim().to_owned(), &after[end..])
            }
        };
        rest = left.trim_start();
        rest = match rest.strip_prefix(';') {
            Some(next) => next,
            None if rest.is_empty() => "",
            None => return Err(bad),
        };
        let name = name.trim();
        if name.eq_ignore_ascii_case("name") {
            if named || text.len() > MOST_NAME {
                return Err(Bad("has a field name twice or one that is too long"));
            }
            named = true;
            into.name = text;
        } else if name.eq_ignore_ascii_case("filename")
            && (text.len() > MOST_FILENAME || into.filename.replace(text).is_some())
        {
            return Err(Bad("has a file name twice or one that is too long"));
        }
    }
    Ok(())
}

/// The text up to the closing quote, and what follows it.
fn quoted(inside: &str) -> Option<(String, &str)> {
    let mut text = String::new();
    let mut letters = inside.char_indices().peekable();
    while let Some((at, letter)) = letters.next() {
        match letter {
            '"' => return Some((text, &inside[at + 1..])),
            '\\' => match letters.next_if(|(_, next)| matches!(next, '"' | '\\')) {
                Some((_, next)) => text.push(next),
                None => text.push('\\'),
            },
            _ => text.push(letter),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const BODY: &[u8] = b"--XyZ\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\n1\r\n--Xy\r\n2\r\n--XyZ\r\n\
        content-disposition: form-data; name=\"f\"; filename=\"..\\..\\x \\\"y\\\".png\"\r\nContent-Type: image/png\r\n\r\n\
        \r\n\r\n--XyZ--\r\nepilogue";

    fn read(body: &[u8], step: usize) -> Result<Vec<Event>, Bad> {
        let mut parser = Parser::new("XyZ");
        let mut found: Vec<Event> = Vec::new();
        for piece in body.chunks(step) {
            parser.push(piece);
            while let Some(event) = parser.next()? {
                match (found.last_mut(), event) {
                    (Some(Event::Data(all)), Event::Data(more)) => all.extend(more),
                    (_, event) => found.push(event),
                }
            }
        }
        match parser.complete() {
            true => Ok(found),
            false => Err(Bad("has no end")),
        }
    }

    #[test]
    fn the_same_parts_come_out_however_the_body_is_cut() {
        let whole = read(BODY, BODY.len()).unwrap();
        assert_eq!(whole.len(), 6);
        assert_eq!(whole[1], Event::Data(b"1\r\n--Xy\r\n2".to_vec()));
        let Event::Part(file) = &whole[3] else { panic!() };
        assert_eq!(file.filename.as_deref(), Some("..\\..\\x \"y\".png"));
        for step in 1..40 {
            assert_eq!(read(BODY, step).as_ref(), Ok(&whole), "{step}");
        }
    }

    #[test]
    fn what_no_client_sends_is_refused() {
        let part = |head: &str| format!("--XyZ\r\n{head}\r\n\r\nx\r\n--XyZ--").into_bytes();
        for body in [
            b"".to_vec(),
            b"preamble\r\n--XyZ--".to_vec(),
            b"--XyZ\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nno end".to_vec(),
            b"--XyZx".to_vec(),
            part("Content-Type: text/plain"),
            part("Content-Disposition: attachment; name=\"a\""),
            part("Content-Disposition: form-data; name=\"a\"; name=\"b\""),
            part("Content-Disposition: form-data; name=\"a\0\""),
            part("Content-Disposition: form-data; name=\"a\nX: y\""),
            part("Content-Disposition: form-data; name=\"a"),
            part("Content-Disposition: form-data"),
            part(&format!("Content-Disposition: form-data; name=\"a\"\r\nX: {}", "y".repeat(9000))),
            part(&format!("Content-Disposition: form-data; name=\"{}\"", "n".repeat(300))),
        ] {
            assert!(read(&body, 7).is_err(), "{:?}", String::from_utf8_lossy(&body));
        }
        assert_eq!(boundary("multipart/form-data; boundary=\"ab c\""), Some("ab c"));
        for bad in ["multipart/form-data", "multipart/form-data; boundary=", "a; boundary=\r\n"] {
            assert_eq!(boundary(bad), None, "{bad}");
        }
    }
}
