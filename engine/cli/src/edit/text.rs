//! Line positions in a file's text. Every edit works on byte offsets, so the
//! bytes that are not ours stay as they were.

/// One line: where it starts, where its text ends (before the line break), and
/// where the next line starts (equal to the end of the text if there is no
/// line break).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line {
    pub start: usize,
    pub end: usize,
    pub next: usize,
}

/// The line break of the file: CRLF when the file uses it, else LF.
pub fn eol_of(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

pub fn lines(text: &str) -> Vec<Line> {
    let mut out = Vec::new();
    let mut start = 0;
    for piece in text.split_inclusive('\n') {
        let next = start + piece.len();
        let content = piece.trim_end_matches('\n').trim_end_matches('\r');
        out.push(Line {
            start,
            end: start + content.len(),
            next,
        });
        start = next;
    }
    out
}

/// The text of a line, without its line break.
pub fn slice<'a>(text: &'a str, line: &Line) -> &'a str {
    &text[line.start..line.end]
}

/// Removes one line. A last line without a line break also takes the break
/// before it, so that a file without a final newline stays without one.
pub fn cut(text: &str, line: &Line) -> String {
    let (from, to) = if line.next == text.len() && line.end == line.next {
        (break_before(text, line.start), line.next)
    } else {
        (line.start, line.next)
    };
    format!("{}{}", &text[..from], &text[to..])
}

/// Where the line break before `start` begins; `start` when there is none.
pub fn break_before(text: &str, start: usize) -> usize {
    let before = &text[..start];
    if before.ends_with("\r\n") {
        start - 2
    } else if before.ends_with('\n') {
        start - 1
    } else {
        start
    }
}

/// Whether the text before `start` ends with a blank line.
pub fn blank_before(text: &str, start: usize) -> bool {
    let before = &text[..start];
    before.ends_with("\n\n") || before.ends_with("\r\n\r\n")
}

#[cfg(test)]
mod tests {
    use super::{cut, eol_of, lines};

    #[test]
    fn lines_know_their_breaks() {
        let found = lines("a\r\nbb\nc");
        assert_eq!(found.len(), 3);
        assert_eq!((found[0].start, found[0].end, found[0].next), (0, 1, 3));
        assert_eq!((found[2].start, found[2].end, found[2].next), (6, 7, 7));
        assert_eq!(eol_of("a\r\nb"), "\r\n");
        assert_eq!(eol_of("a\nb"), "\n");
    }

    #[test]
    fn cut_of_a_last_line_takes_the_break_before_it() {
        let text = "a\nb";
        let last = lines(text)[1];
        assert_eq!(cut(text, &last), "a");
        let text = "a\r\nb\r\n";
        let last = lines(text)[1];
        assert_eq!(cut(text, &last), "a\r\n");
    }
}
