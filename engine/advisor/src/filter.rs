//! What of a streamed answer is shown: not the thoughts of a model that writes
//! them as `<think>`, and not the block of a proposed change, which is shown only
//! after its check. Control characters go.

#[derive(Default)]
pub(crate) struct Filter {
    /// The start of a line that may still turn out to open or close a hidden part.
    held: String,
    /// The line is shown, so the rest of it is too.
    open: bool,
    hidden: Option<&'static str>,
}

const STARTS: [(&str, &str); 2] = [("```change", "```"), ("<think>", "</think>")];

impl Filter {
    pub fn push(&mut self, text: &str, out: &mut String) {
        for c in text.chars().filter(|c| *c == '\n' || *c == '\t' || !c.is_control()) {
            self.one(c, out);
        }
    }

    fn one(&mut self, c: char, out: &mut String) {
        if self.open {
            out.push(c);
            self.open = c != '\n';
            return;
        }
        self.held.push(c);
        if let Some(end) = self.hidden {
            let line = self.held.trim();
            let closes = if end == "```" { line == end && c == '\n' } else { line.ends_with(end) };
            if closes {
                self.hidden = None;
                self.held.clear();
            } else if c == '\n' {
                self.held.clear();
            }
            return;
        }
        let line = self.held.trim_start();
        if let Some((_, end)) = STARTS.iter().find(|(start, _)| line.starts_with(start)) {
            self.hidden = Some(end);
            self.held.clear();
        } else if c == '\n' || !STARTS.iter().any(|(start, _)| start.starts_with(line)) {
            out.push_str(&self.held);
            self.held.clear();
            self.open = c != '\n';
        }
    }

    pub fn finish(&mut self, out: &mut String) {
        if self.hidden.is_none() {
            out.push_str(&self.held);
        }
        self.held.clear();
    }
}

/// The JSON of each block of a proposed change.
pub(crate) fn changes(text: &str) -> Vec<&str> {
    let blocks = text.split("```change").skip(1);
    blocks.filter_map(|rest| rest.split_once("\n```").map(|(block, _)| block.trim())).take(3).collect()
}

#[cfg(test)]
mod tests {
    use super::{Filter, changes};

    #[test]
    fn thoughts_and_change_blocks_are_not_shown_in_any_cut() {
        let text = "<think>secret plan</think>\nHello `x`.\n```change\n{\"a\":1}\n```\n```python\ny\n```\n<b>";
        for size in [1, 3, 7, 1000] {
            let (mut filter, mut out) = (Filter::default(), String::new());
            let chars: Vec<char> = text.chars().collect();
            chars.chunks(size).for_each(|part| filter.push(&part.iter().collect::<String>(), &mut out));
            filter.finish(&mut out);
            assert!(!out.contains("secret plan") && !out.contains("\"a\""), "{out}");
            assert!(out.contains("Hello `x`.") && out.contains("```python\ny\n```") && out.ends_with("<b>"), "{out}");
        }
        assert_eq!(changes(text), ["{\"a\":1}"]);
    }
}
