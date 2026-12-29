//! One reply of the relay: `code`, then lines. A reply is one or more lines; all but
//! the last have `-` after the code. Only ASCII is kept, and every limit is checked.

use crate::fault::Fault;

/// RFC 5321: a reply line is at most 512 bytes, with CRLF.
pub(crate) const MAX_LINE: usize = 512;
/// More lines than a relay ever sends in one reply (EHLO lists are short).
pub(crate) const MAX_LINES: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Reply {
    pub(crate) code: u16,
    /// The text after each code, ASCII only, for the EHLO keywords.
    pub(crate) lines: Vec<String>,
}

impl Reply {
    /// True for a 2xx reply.
    pub(crate) fn is_ok(&self) -> bool {
        (200..300).contains(&self.code)
    }

    /// True when an EHLO line starts with `keyword` (case-insensitive).
    pub(crate) fn has(&self, keyword: &str) -> bool {
        self.lines.iter().skip(1).any(|line| {
            line.split(' ')
                .next()
                .is_some_and(|word| word.eq_ignore_ascii_case(keyword))
        })
    }

    /// The mechanisms of an `AUTH` line of the EHLO reply.
    pub(crate) fn auth_mechanisms(&self) -> Vec<String> {
        self.lines
            .iter()
            .skip(1)
            .find(|line| line.len() >= 4 && line[..4].eq_ignore_ascii_case("AUTH"))
            .map(|line| {
                line[4..]
                    .split(' ')
                    .filter(|m| !m.is_empty())
                    .map(str::to_ascii_uppercase)
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// The code and the separator of one line: `Some((code, more))`, where `more` is true
/// for `-`. A line that is not a reply is `None`.
pub(crate) fn line_code(line: &[u8]) -> Option<(u16, bool)> {
    if line.len() < 3 || !line[..3].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let code = u16::from(line[0] - b'0') * 100
        + u16::from(line[1] - b'0') * 10
        + u16::from(line[2] - b'0');
    match line.get(3) {
        None | Some(b' ') => Some((code, false)),
        Some(b'-') => Some((code, true)),
        Some(_) => None,
    }
}

/// Builds a reply from its lines. The lines must all carry the same code, and ASCII only.
pub(crate) fn assemble(raw: &[Vec<u8>]) -> Result<Reply, Fault> {
    let mut code = None;
    let mut lines = Vec::with_capacity(raw.len());
    for line in raw {
        let Some((found, _)) = line_code(line) else {
            return Err(Fault::temporary("the relay sent a reply that is not SMTP"));
        };
        if code.is_some_and(|c| c != found) {
            return Err(Fault::temporary(
                "the relay sent replies with different codes",
            ));
        }
        code = Some(found);
        let text = line.get(4..).unwrap_or(&[]);
        if !text.is_ascii() {
            return Err(Fault::temporary(
                "the relay sent a reply with non-ASCII text",
            ));
        }
        lines.push(String::from_utf8_lossy(text).into_owned());
    }
    let Some(code) = code else {
        return Err(Fault::temporary("the relay sent an empty reply"));
    };
    Ok(Reply { code, lines })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_and_separator_are_read() {
        assert_eq!(line_code(b"250 ok"), Some((250, false)));
        assert_eq!(line_code(b"250-SIZE 10"), Some((250, true)));
        assert_eq!(line_code(b"250"), Some((250, false)));
        assert_eq!(line_code(b"25x ok"), None);
        assert_eq!(line_code(b"250ok"), None);
    }

    #[test]
    fn keywords_and_auth_mechanisms_are_found() {
        let reply = assemble(&[
            b"250-mail.example.com".to_vec(),
            b"250-STARTTLS".to_vec(),
            b"250 AUTH PLAIN LOGIN".to_vec(),
        ])
        .expect("a reply");
        assert!(reply.has("starttls"));
        assert_eq!(
            reply.auth_mechanisms(),
            vec!["PLAIN".to_owned(), "LOGIN".to_owned()]
        );
    }
}
