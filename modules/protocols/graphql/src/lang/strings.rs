//! Quoted and block strings, with their escapes.

use super::Refusal;
use super::lexer::invalid;

/// The value of the string that starts at `at`, and where it ends.
pub(super) fn read(text: &str, at: usize) -> Result<(String, usize), Refusal> {
    match text[at..].strip_prefix("\"\"\"") {
        Some(rest) => block(rest, at + 3),
        None => quoted(&text[at + 1..], at + 1),
    }
}

fn open() -> Refusal {
    invalid("a string is not closed")
}

fn quoted(rest: &str, start: usize) -> Result<(String, usize), Refusal> {
    let mut value = String::new();
    let mut chars = rest.char_indices();
    while let Some((at, one)) = chars.next() {
        match one {
            '"' => return Ok((value, start + at + 1)),
            '\n' | '\r' => return Err(open()),
            '\\' => value.push(escape(&mut chars)?),
            one => value.push(one),
        }
    }
    Err(open())
}

fn hex(chars: &mut std::str::CharIndices<'_>, count: usize) -> Result<u32, Refusal> {
    let mut number = 0;
    for _ in 0..count {
        let digit = chars.next().and_then(|(_, one)| one.to_digit(16)).ok_or_else(|| invalid("a wrong \\u escape"))?;
        number = number * 16 + digit;
    }
    Ok(number)
}

fn escape(chars: &mut std::str::CharIndices<'_>) -> Result<char, Refusal> {
    let wrong = || invalid("a wrong escape in a string");
    Ok(match chars.next().ok_or_else(open)?.1 {
        one @ ('"' | '\\' | '/') => one,
        'b' => '\u{8}',
        'f' => '\u{c}',
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        'u' => return unicode(chars),
        _ => return Err(wrong()),
    })
}

/// `\uXXXX`, a surrogate pair of them, or `\u{...}`.
fn unicode(chars: &mut std::str::CharIndices<'_>) -> Result<char, Refusal> {
    let wrong = || invalid("a wrong \\u escape");
    let first = match chars.clone().next() {
        Some((_, '{')) => {
            chars.next();
            let mut number: u32 = 0;
            let mut count = 0;
            loop {
                let (_, one) = chars.next().ok_or_else(wrong)?;
                if one == '}' && count > 0 {
                    return char::from_u32(number).ok_or_else(wrong);
                }
                let digit = one.to_digit(16).ok_or_else(wrong)?;
                number = number.checked_mul(16).ok_or_else(wrong)? + digit;
                count += 1;
            }
        }
        _ => hex(chars, 4)?,
    };
    if !(0xD800..0xDC00).contains(&first) {
        return char::from_u32(first).ok_or_else(wrong);
    }
    if chars.next().map(|one| one.1) != Some('\\') || chars.next().map(|one| one.1) != Some('u') {
        return Err(wrong());
    }
    let second = hex(chars, 4)?;
    if !(0xDC00..0xE000).contains(&second) {
        return Err(wrong());
    }
    char::from_u32(0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00)).ok_or_else(wrong)
}

/// A block string: the indent that all lines share is taken away, and the blank
/// lines at both ends.
fn block(rest: &str, start: usize) -> Result<(String, usize), Refusal> {
    let mut raw = String::new();
    let mut at = 0;
    loop {
        let left = &rest[at..];
        if left.starts_with("\"\"\"") {
            break;
        }
        if left.starts_with("\\\"\"\"") {
            raw.push_str("\"\"\"");
            at += 4;
            continue;
        }
        let one = left.chars().next().ok_or_else(open)?;
        raw.push(one);
        at += one.len_utf8();
    }
    Ok((block_value(&raw), start + at + 3))
}

fn block_value(raw: &str) -> String {
    let raw = raw.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = raw.split('\n').collect();
    let blank = |line: &str| line.bytes().all(|byte| byte == b' ' || byte == b'\t');
    let indent = lines
        .iter()
        .skip(1)
        .filter(|line| !blank(line))
        .map(|line| line.len() - line.trim_start_matches([' ', '\t']).len())
        .min()
        .unwrap_or(0);
    let cut = |(at, line): (usize, &&'_ str)| match at {
        0 => (*line).to_owned(),
        _ => line.get(indent..).unwrap_or_default().to_owned(),
    };
    let mut lines: Vec<String> = lines.iter().enumerate().map(cut).collect();
    while lines.last().is_some_and(|line| blank(line)) {
        lines.pop();
    }
    let first = lines.iter().position(|line| !blank(line)).unwrap_or(lines.len());
    lines[first..].join("\n")
}
