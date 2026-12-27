//! Puts a feature into `App(...)` of `app.py`. Python's own parser says where
//! the call and the imports are (see `python/src/cli/scaffold.rs`); here only the
//! text changes, at those places.

/// Byte offsets in the text of `app.py`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spots {
    /// The end of the last argument of `App(...)` that is not `name=value`.
    pub after_arguments: Option<usize>,
    /// The start of the first `name=value` of the call.
    pub first_keyword: Option<usize>,
    /// The `)` that closes the call.
    pub close: usize,
    /// The end of the last import above the call. `None`: the file has none.
    pub after_imports: Option<usize>,
}

/// The text with `features.NAME` imported and `NAME` given to `App`.
pub fn wire(text: &str, spots: &Spots, name: &str) -> Result<String, String> {
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let (at, added) = match (spots.after_arguments, spots.first_keyword) {
        (Some(after), _) => (after, format!("{}{name}", separator(text, after, eol))),
        (None, Some(keyword)) => (keyword, format!("{name}, ")),
        (None, None) => (spots.close, name.to_owned()),
    };
    let import = format!("from features.{name} import {name}");
    let wrong = || "app.py cannot be changed safely".to_owned();
    let head = text.get(..at).ok_or_else(wrong)?;
    let tail = text.get(at..).ok_or_else(wrong)?;
    let called = format!("{head}{added}{tail}");
    Ok(match spots.after_imports {
        // The import stands above the call, so its place did not move.
        Some(end) if end <= at => {
            let line = called.get(end..).ok_or_else(wrong)?.find('\n');
            let next = line.map(|found| end + found + 1);
            match next {
                Some(next) => format!("{}{import}{eol}{}", &called[..next], &called[next..]),
                None => format!("{called}{eol}{import}{eol}"),
            }
        }
        Some(_) => return Err(wrong()),
        None => format!("{import}{eol}{called}"),
    })
}

/// `, ` in a call on one line; a new line with the same indent when the last
/// argument stands on a line of its own.
fn separator(text: &str, after: usize, eol: &str) -> String {
    let before = text.get(..after).unwrap_or_default();
    let line = &before[before.rfind('\n').map_or(0, |found| found + 1)..];
    let indent: String = line.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
    // An argument on the line of the call stays on it.
    if indent.is_empty() || line.contains("App(") {
        ", ".into()
    } else {
        format!(",{eol}{indent}")
    }
}
