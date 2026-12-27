//! The words of a document. The count of them is limited while they are read.

use super::Refusal;
use super::strings;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Token {
    /// `!`, `$`, `&`, `(`, `)`, `:`, `=`, `@`, `[`, `]`, `{`, `|`, `}`.
    Mark(u8),
    Spread,
    Name(String),
    Int(String),
    Float(String),
    Text(String),
}

pub(super) fn invalid(message: impl Into<String>) -> Refusal {
    Refusal::Invalid(message.into())
}

fn is_name_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn is_name_part(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// The end of the digits from `at`, at least one.
fn digits(bytes: &[u8], at: usize) -> Result<usize, Refusal> {
    let end = at + bytes[at.min(bytes.len())..].iter().take_while(|byte| byte.is_ascii_digit()).count();
    match end > at {
        true => Ok(end),
        false => Err(invalid("a number needs a digit here")),
    }
}

fn number(text: &str, at: usize) -> Result<(Token, usize), Refusal> {
    let bytes = text.as_bytes();
    let mut end = at + usize::from(bytes[at] == b'-');
    let first = end;
    end = digits(bytes, end)?;
    if bytes[first] == b'0' && end > first + 1 {
        return Err(invalid("a number cannot start with 0"));
    }
    let mut float = false;
    if bytes.get(end) == Some(&b'.') {
        end = digits(bytes, end + 1)?;
        float = true;
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(bytes.get(end + 1), Some(b'+' | b'-')));
        end = digits(bytes, end + 1 + sign)?;
        float = true;
    }
    if bytes.get(end).is_some_and(|&next| is_name_start(next) || next == b'.') {
        return Err(invalid("a number runs into the next word"));
    }
    let word = text[at..end].to_owned();
    Ok((if float { Token::Float(word) } else { Token::Int(word) }, end))
}

/// The tokens of `text`, `limit` at most.
pub(super) fn tokens(text: &str, limit: usize) -> Result<Vec<Token>, Refusal> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        match byte {
            b' ' | b'\t' | b'\r' | b'\n' | b',' => {
                at += 1;
                continue;
            }
            0xEF if text[at..].starts_with('\u{feff}') => {
                at += 3;
                continue;
            }
            b'#' => {
                at += bytes[at..].iter().position(|&end| end == b'\n' || end == b'\r').unwrap_or(bytes.len() - at);
                continue;
            }
            _ => {}
        }
        if found.len() >= limit {
            return Err(Refusal::TooLarge(format!("the document has more than {limit} tokens")));
        }
        let (token, end) = match byte {
            b'!' | b'$' | b'&' | b'(' | b')' | b':' | b'=' | b'@' | b'[' | b']' | b'{' | b'|' | b'}' => {
                (Token::Mark(byte), at + 1)
            }
            b'.' if bytes[at..].starts_with(b"...") => (Token::Spread, at + 3),
            b'"' => {
                let (value, end) = strings::read(text, at)?;
                (Token::Text(value), end)
            }
            b'-' | b'0'..=b'9' => number(text, at)?,
            byte if is_name_start(byte) => {
                let end = at + bytes[at..].iter().take_while(|&&part| is_name_part(part)).count();
                (Token::Name(text[at..end].to_owned()), end)
            }
            _ => return Err(invalid("a character that GraphQL does not know")),
        };
        found.push(token);
        at = end;
    }
    Ok(found)
}
