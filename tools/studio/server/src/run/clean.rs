//! A line of an app is data: terminal codes and control characters are taken
//! out and a long line is cut before it is shown.

use std::io::{self, BufRead, Read};

pub const MAX_LINE: usize = 4096;

pub fn line(text: &str) -> String {
    let mut clean = String::new();
    let mut chars = text.chars();
    while let Some(found) = chars.next() {
        if found == '\u{1b}' {
            // ESC [ ... letter. Other forms lose only the ESC.
            let mut ahead = chars.clone();
            if ahead.next() == Some('[') {
                for part in ahead.by_ref() {
                    if ('@'..='~').contains(&part) {
                        break;
                    }
                }
                chars = ahead;
            }
        } else if found == '\t' || !found.is_control() {
            clean.push(found);
        }
        if clean.len() >= MAX_LINE {
            clean.push_str(" ...");
            break;
        }
    }
    clean
}

/// Calls `each` for every line. A line without an end never grows the memory.
pub fn lines(mut from: impl BufRead, mut each: impl FnMut(String) -> bool) -> io::Result<()> {
    loop {
        let mut bytes = Vec::new();
        let read = from.by_ref().take(1 << 20).read_until(b'\n', &mut bytes)?;
        if read == 0 {
            return Ok(());
        }
        let text = String::from_utf8_lossy(&bytes);
        if !each(text.trim_end_matches(['\n', '\r']).to_string()) {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_LINE, line};

    #[test]
    fn codes_and_long_lines_are_cut() {
        assert_eq!(line("\u{1b}[31mred\u{1b}[0m\u{7}\r"), "red");
        assert!(line(&"a".repeat(10_000)).len() < MAX_LINE + 8);
    }
}
