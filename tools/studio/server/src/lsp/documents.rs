//! The open files as the editor has them (full text sync), and positions. LSP
//! counts UTF-16 units from 0; `vector2` counts characters from 1.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::uri;

#[derive(Default)]
pub struct Documents {
    open: HashMap<String, String>,
}

impl Documents {
    pub fn set(&mut self, address: String, text: String) {
        self.open.insert(address, text);
    }

    pub fn close(&mut self, address: &str) {
        self.open.remove(address);
    }

    pub fn text(&self, address: &str) -> Option<&str> {
        self.open.get(address).map(String::as_str)
    }

    /// The text of a file: the open one, else the one on disk when it is small.
    pub fn of_file(&self, path: &Path) -> Option<String> {
        let open = self.open.iter().find(|(address, _)| {
            uri::to_path(address).is_some_and(|other| uri::same(&other, path))
        });
        if let Some((_, text)) = open {
            return Some(text.clone());
        }
        let small = std::fs::metadata(path).is_ok_and(|found| found.len() < 2 << 20);
        small.then(|| std::fs::read_to_string(path).ok()).flatten()
    }

    /// The open text differs from the file on disk. `vector2` read the file, so
    /// its places do not fit such a text.
    pub fn unsaved(&self, path: &Path) -> bool {
        let Some(shown) = self.of_file(path) else {
            return false;
        };
        let saved = std::fs::read_to_string(path).unwrap_or_default();
        shown.trim_start_matches('\u{feff}') != saved.trim_start_matches('\u{feff}')
    }

    /// Whether an open file below `root` has changes that are not on disk.
    pub fn any_unsaved(&self, root: &Path) -> bool {
        let paths = self.open.keys().filter_map(|address| uri::to_path(address));
        paths
            .filter(|path| path.ancestors().any(|up| uri::same(up, root)))
            .any(|path| self.unsaved(&path))
    }

    pub fn path(address: &str) -> Option<PathBuf> {
        uri::to_path(address)
    }
}

/// `line` counts from 0.
pub fn line(text: &str, line: u32) -> Option<&str> {
    text.lines().nth(line as usize)
}

/// A place of `vector2` (both from 1) as an LSP position.
pub fn position(text: Option<&str>, at_line: u32, column: u32) -> Value {
    let zero_line = at_line.saturating_sub(1);
    let before = column.saturating_sub(1) as usize;
    let character = match text.and_then(|text| line(text, zero_line)) {
        Some(found) => found.chars().take(before).map(char::len_utf16).sum(),
        None => before,
    };
    json!({"line": zero_line, "character": character})
}

/// The name under an LSP position: letters, digits and `_`, with a `@` before
/// it when it has one.
pub fn word_at(line: &str, character: u32) -> Option<&str> {
    let mut units = 0;
    let mut at = line.len();
    for (index, found) in line.char_indices() {
        units += found.len_utf16();
        if units > character as usize {
            at = index;
            break;
        }
    }
    let is_word = |found: char| found.is_alphanumeric() || found == '_';
    let mut start = at;
    if line[at..].starts_with('@') {
        start = at + 1;
        at += 1;
    }
    start = line[..start].rfind(|c| !is_word(c)).map_or(0, |i| {
        i + line[i..].chars().next().map_or(1, char::len_utf8)
    });
    let end = line[at..]
        .find(|c| !is_word(c))
        .map_or(line.len(), |i| at + i);
    if start >= end {
        return None;
    }
    if line[..start].ends_with('@') {
        start -= 1;
    }
    Some(&line[start..end])
}

#[cfg(test)]
mod tests {
    use super::{position, word_at};

    #[test]
    fn columns_become_utf16_units() {
        let text = "a = '\u{1F600}' x";
        assert_eq!(position(Some(text), 1, 9)["character"], 9);
        assert_eq!(position(None, 3, 2)["line"], 2);
    }

    #[test]
    fn the_word_under_the_cursor() {
        assert_eq!(word_at("@query", 0), Some("@query"));
        assert_eq!(word_at("    @db", 6), Some("@db"));
        assert_eq!(word_at("pay: Payments", 7), Some("Payments"));
        assert_eq!(word_at("a  b", 2), None);
        assert_eq!(word_at("", 4), None);
    }
}
