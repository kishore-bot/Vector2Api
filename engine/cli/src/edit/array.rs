//! Finds the strings of a TOML array and adds or removes one of them as text.
//! Only the characters of the element move; comments and layout stay.

/// One string of the array: `start` is its opening quote, `end` is after its
/// closing quote, `value` is the text between the quotes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Elem {
    pub start: usize,
    pub end: usize,
    pub value: String,
}

/// An array of strings: the `[` and `]` positions and its elements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Array {
    pub open: usize,
    pub close: usize,
    pub elems: Vec<Elem>,
}

/// Reads the array that starts with `[` at `open`. Anything that is not a
/// string, a comma, a comment or a space is refused, so an edit never guesses.
pub fn scan(text: &str, open: usize) -> Result<Array, String> {
    let bytes = text.as_bytes();
    let mut elems = Vec::new();
    let mut at = open + 1;
    loop {
        let Some(&byte) = bytes.get(at) else {
            return Err("a list is not closed with ]. Fix the file by hand".into());
        };
        match byte {
            b' ' | b'\t' | b'\r' | b'\n' | b',' => at += 1,
            b'#' => at = text[at..].find('\n').map_or(text.len(), |n| at + n),
            b']' => {
                return Ok(Array {
                    open,
                    close: at,
                    elems,
                });
            }
            b'"' | b'\'' => {
                let quote = byte;
                let mut end = at + 1;
                loop {
                    match bytes.get(end) {
                        None | Some(b'\n') => {
                            return Err("a string in a list is not closed. Fix the file by hand".into());
                        }
                        Some(&b'\\') if quote == b'"' => end += 2,
                        Some(&found) if found == quote => break,
                        Some(_) => end += 1,
                    }
                }
                let value = &text[at + 1..end];
                if quote == b'"' && value.contains('\\') {
                    return Err("escapes in a module name are not supported. Write the name plainly".into());
                }
                elems.push(Elem {
                    start: at,
                    end: end + 1,
                    value: value.to_string(),
                });
                at = end + 1;
            }
            _ => {
                return Err("a list holds something other than strings. Fix the file by hand".into());
            }
        }
    }
}

/// The text with `value` added as the last element. The new element copies the
/// layout of the last one: on its own line when the list spans lines.
pub fn insert(text: &str, array: &Array, value: &str, eol: &str) -> String {
    let literal = format!("\"{value}\"");
    let Some(last) = array.elems.last() else {
        return format!("{}{literal}{}", &text[..array.open + 1], &text[array.open + 1..]);
    };
    let multi_line = text[array.open..last.start].contains('\n');
    let separator = if multi_line {
        let line_start = text[..last.start].rfind('\n').map_or(0, |at| at + 1);
        let indent: String = text[line_start..last.start]
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        format!(",{eol}{indent}")
    } else {
        ", ".to_string()
    };
    format!("{}{separator}{literal}{}", &text[..last.end], &text[last.end..])
}

/// The text without element `index`. It takes the separator that came with it,
/// so that removing what `insert` added gives the text back.
pub fn remove(text: &str, array: &Array, index: usize) -> String {
    let elem = &array.elems[index];
    // A comment between it and its neighbour is not part of the separator.
    let gap = match (index.checked_sub(1), array.elems.get(index + 1)) {
        (Some(before), _) => &text[array.elems[before].end..elem.start],
        (None, Some(next)) => &text[elem.end..next.start],
        (None, None) => "",
    };
    if gap.contains('#') {
        return remove_alone(text, elem);
    }
    let (from, to) = if index > 0 {
        (array.elems[index - 1].end, elem.end)
    } else if let Some(next) = array.elems.get(index + 1) {
        (elem.start, next.start)
    } else {
        (elem.start, elem.end)
    };
    format!("{}{}", &text[..from], &text[to..])
}

/// The text without the element and its comma. Its line goes with it when
/// nothing else is left there; a comment on it stays.
fn remove_alone(text: &str, elem: &Elem) -> String {
    let rest = &text[elem.end..];
    let after_space = rest.len() - rest.trim_start_matches([' ', '\t']).len();
    let mut to = elem.end;
    if rest[after_space..].starts_with(',') {
        to += after_space + 1;
    }
    let start = text[..elem.start].rfind('\n').map_or(0, |at| at + 1);
    let end = text[to..].find('\n').map_or(text.len(), |at| to + at + 1);
    if !text[start..elem.start].trim().is_empty() {
        return format!("{}{}", &text[..elem.start], &text[to..]);
    }
    let left = text[to..end].trim();
    if left.is_empty() {
        format!("{}{}", &text[..start], &text[end..])
    } else {
        let comment = to + text[to..end].len() - text[to..end].trim_start().len();
        format!("{}{}", &text[..elem.start], &text[comment..])
    }
}

#[cfg(test)]
mod tests {
    use super::{insert, remove, scan};

    fn add(text: &str, value: &str) -> String {
        let array = scan(text, text.find('[').unwrap()).unwrap();
        insert(text, &array, value, "\n")
    }

    fn drop_value(text: &str, value: &str) -> String {
        let array = scan(text, text.find('[').unwrap()).unwrap();
        let index = array.elems.iter().position(|e| e.value == value).unwrap();
        remove(text, &array, index)
    }

    #[test]
    fn empty_and_one_line_lists() {
        assert_eq!(add("x = []\n", "a"), "x = [\"a\"]\n");
        assert_eq!(add("x = [\"a\"]\n", "b"), "x = [\"a\", \"b\"]\n");
        assert_eq!(drop_value("x = [\"a\", \"b\"]\n", "b"), "x = [\"a\"]\n");
        assert_eq!(drop_value("x = [\"a\", \"b\"]\n", "a"), "x = [\"b\"]\n");
    }

    #[test]
    fn multi_line_list_keeps_its_layout_and_comments() {
        let text = "x = [\n    \"a\", # keep\n]\n";
        let grown = add(text, "b");
        assert_eq!(grown, "x = [\n    \"a\",\n    \"b\", # keep\n]\n");
        assert_eq!(drop_value(&grown, "b"), text);
    }

    #[test]
    fn last_element_without_comma_round_trips() {
        let text = "x = [\n    \"a\"\n]";
        let grown = add(text, "b");
        assert_eq!(drop_value(&grown, "b"), text);
    }

    #[test]
    fn a_comment_beside_another_line_stays() {
        let text = "x = [\n    \"a\", # about a\n    \"b\",\n]\n";
        assert_eq!(drop_value(text, "b"), "x = [\n    \"a\", # about a\n]\n");
        // Also without a comma after the last one.
        let text = "x = [\n    \"a\", # about a\n    \"b\"\n]\n";
        assert_eq!(drop_value(text, "b"), "x = [\n    \"a\", # about a\n]\n");
        let text = "x = [\n    \"a\",\n    # about b\n    \"b\",\n]\n";
        assert_eq!(drop_value(text, "a"), "x = [\n    # about b\n    \"b\",\n]\n");
        // What stands beside the removed one is not taken away either.
        let text = "x = [\n    \"a\", # one\n    \"b\", # two\n]\n";
        assert_eq!(drop_value(text, "b"), "x = [\n    \"a\", # one\n    # two\n]\n");
        let text = "x = [\r\n    \"a\", # about a\r\n    \"b\",\r\n]\r\n";
        assert_eq!(drop_value(text, "b"), "x = [\r\n    \"a\", # about a\r\n]\r\n");
    }

    #[test]
    fn scan_refuses_what_it_does_not_understand() {
        assert!(scan("x = [1]", 4).is_err());
        assert!(scan("x = [\"a\"", 4).is_err());
        assert!(scan("x = [\"a\\\"\"]", 4).is_err());
        assert_eq!(scan("x = ['a', \"b\"]", 4).unwrap().elems.len(), 2);
    }
}
