//! `Content-Length` framing. A frame that is too long or a header that cannot
//! be read ends the connection: the next frame cannot be found any more.

use std::io::{self, BufRead, Read, Write};

pub const MAX_BODY: usize = 16 << 20;
const MAX_HEADER: u64 = 8 << 10;

fn bad(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why.to_string())
}

/// The body of the next frame, or None at a clean end.
pub fn read(from: &mut impl BufRead) -> io::Result<Option<Vec<u8>>> {
    let mut length = None;
    let mut head = from.by_ref().take(MAX_HEADER);
    let mut first = true;
    loop {
        let mut line = String::new();
        if head.read_line(&mut line)? == 0 {
            if first {
                return Ok(None);
            }
            return Err(bad("the header has no end"));
        }
        first = false;
        let Some(line) = line.strip_suffix('\n') else {
            return Err(bad("the header is too long or cut"));
        };
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            break;
        }
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| bad("a header without a colon"))?;
        if name.eq_ignore_ascii_case("content-length") {
            length = Some(
                value
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| bad("a wrong length"))?,
            );
        }
    }
    let length = length.ok_or_else(|| bad("no Content-Length"))?;
    if length > MAX_BODY {
        return Err(bad("the message is too long"));
    }
    let mut body = vec![0; length];
    from.read_exact(&mut body)?;
    Ok(Some(body))
}

pub fn write(to: &mut impl Write, body: &[u8]) -> io::Result<()> {
    write!(to, "Content-Length: {}\r\n\r\n", body.len())?;
    to.write_all(body)?;
    to.flush()
}

#[cfg(test)]
mod tests {
    use super::{read, write};

    #[test]
    fn a_written_frame_is_read_back() {
        let mut bytes = Vec::new();
        write(&mut bytes, b"{}").expect("write");
        write(&mut bytes, b"[1]").expect("write");
        let mut from = &bytes[..];
        assert_eq!(read(&mut from).expect("one"), Some(b"{}".to_vec()));
        assert_eq!(read(&mut from).expect("two"), Some(b"[1]".to_vec()));
        assert_eq!(read(&mut from).expect("end"), None);
    }

    #[test]
    fn broken_input_is_an_error_and_never_a_panic() {
        let long = format!("X: {}\r\n\r\n", "a".repeat(20_000));
        for bad in [
            "Content-Length: 5\r\n\r\nab",
            "Content-Length: x\r\n\r\n",
            "Content-Length: 99999999999\r\n\r\n",
            "Content-Type: a\r\n\r\n{}",
            "no colon\r\n\r\n",
            "Content-Length: 2\r\n",
            long.as_str(),
        ] {
            assert!(read(&mut bad.as_bytes()).is_err(), "{bad:.40}");
        }
    }
}
