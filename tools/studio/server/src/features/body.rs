//! The first line of a function that runs when it is called: where a breakpoint of
//! "Debug" stands. A line of the `def` itself runs only once, at the start.

/// How brackets, texts and comments leave a line.
#[derive(Default)]
struct Inside {
    brackets: usize,
    /// The quotes of a text over several lines.
    text: Option<&'static str>,
}

impl Inside {
    /// Reads a line. True: it ends with the `:` of a `def`.
    fn read(&mut self, line: &str) -> bool {
        let mut rest = line;
        let mut colon = false;
        while let Some(letter) = rest.chars().next() {
            if let Some(quotes) = self.text {
                let Some(end) = rest.find(quotes) else { return false };
                self.text = None;
                rest = &rest[end + quotes.len()..];
                continue;
            }
            if let Some(quotes) = ["\"\"\"", "'''"].into_iter().find(|quotes| rest.starts_with(quotes)) {
                self.text = Some(quotes);
                rest = &rest[3..];
                colon = false;
                continue;
            }
            rest = &rest[letter.len_utf8()..];
            match letter {
                '#' => return colon,
                '"' | '\'' => {
                    // To the same quote that no backslash stands before.
                    let mut escaped = false;
                    let end = rest.char_indices().find(|(_, one)| {
                        let found = *one == letter && !escaped;
                        escaped = *one == '\\' && !escaped;
                        found
                    });
                    rest = end.map_or("", |(at, one)| &rest[at + one.len_utf8()..]);
                }
                '(' | '[' | '{' => self.brackets += 1,
                ')' | ']' | '}' => self.brackets = self.brackets.saturating_sub(1),
                _ => {}
            }
            if !letter.is_whitespace() {
                colon = letter == ':' && self.brackets == 0;
            }
        }
        colon
    }
}

/// `line` (from 0) holds the `def`. None: the body stands on the same line, or
/// there is none.
pub fn first_line(text: &str, line: u32) -> Option<u32> {
    let mut lines = (0u32..).zip(text.lines()).skip(usize::try_from(line).ok()?);
    let mut inside = Inside::default();
    lines.by_ref().find(|(_, words)| inside.read(words))?;
    let mut first = true;
    while let Some((at, words)) = lines.next() {
        let words = words.trim();
        if words.is_empty() || words.starts_with('#') {
            continue;
        }
        let described = first && (words.starts_with(['"', '\'']) || words.starts_with("r\""));
        if !described {
            return Some(at);
        }
        // A docstring is no line that runs.
        first = false;
        inside.read(words);
        while inside.text.is_some() {
            inside.read(lines.next()?.1);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::first_line;

    #[test]
    fn the_first_line_that_runs_is_found() {
        assert_eq!(first_line("async def a(self):\n    return 1\n", 0), Some(1));
        let long = "def a(\n    self,\n    x: dict[str, int] = {'a:': 1},  # why:\n) -> int:  # so\n\n    # look\n    y = 1\n";
        assert_eq!(first_line(long, 0), Some(6));
        let described = "def a(self) -> str:\n    \"\"\"One.\n\n    Two: (\n    \"\"\"\n    return 'x'\n";
        assert_eq!(first_line(described, 0), Some(5));
        assert_eq!(first_line("def a():\n    'one'\n    b()\n", 0), Some(2));
        assert_eq!(first_line("x = 1\ndef a(b='\\':('):\n    c()\n", 1), Some(2));
        assert_eq!(first_line("def a():\n    \"\"\"Only.\"\"\"\n", 0), None);
        assert_eq!(first_line("", 3), None);
    }
}
