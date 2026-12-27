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
    /// The end of the last argument of the call, of either kind.
    pub after_last: Option<usize>,
    /// The call has `tokens=`.
    pub has_tokens: bool,
    /// `app.py` imports `Caller` already.
    pub imports_caller: bool,
}

#[cfg(test)]
impl Spots {
    /// A call that ends at `close`, in a file without imports.
    pub(super) fn of(close: usize) -> Self {
        Self {
            after_arguments: None,
            first_keyword: None,
            close,
            after_imports: None,
            after_last: None,
            has_tokens: false,
            imports_caller: false,
        }
    }
}

/// The text with `features.NAME` imported and `NAME` given to `App`. With `token`
/// the call also gets a caller of dev who may use the feature.
pub fn wire(text: &str, spots: &Spots, name: &str, token: Option<&str>) -> Result<String, String> {
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let (at, added) = match (spots.after_arguments, spots.first_keyword) {
        (Some(after), _) => (after, format!("{}{name}", separator(text, after, eol))),
        (None, Some(keyword)) => (keyword, format!("{name}, ")),
        (None, None) => (spots.close, name.to_owned()),
    };
    let wrong = || "app.py cannot be changed safely".to_owned();
    let head = text.get(..at).ok_or_else(wrong)?;
    let tail = text.get(at..).ok_or_else(wrong)?;
    let mut called = format!("{head}{added}{tail}");
    let token = token.filter(|_| !spots.has_tokens);
    if let Some(token) = token {
        let end = match spots.after_last {
            Some(end) if end < at => end,
            Some(end) => end + added.len(),
            None => at + added.len(),
        };
        let tokens = format!(
            "tokens={{\"{token}\": Caller(\"dev\", \"dev\", (\"{name}:read\", \"{name}:write\"))}}"
        );
        let between = separator(called.get(..end).ok_or_else(wrong)?, end, eol);
        called.insert_str(end, &format!("{between}{tokens}"));
    }
    // `Caller` joins the line that imports `App` alone. Else it gets a line beside
    // the feature's: never above a docstring or `from __future__`.
    let mut import = format!("from features.{name} import {name}");
    let app_line = format!("from vector2 import App{eol}");
    let joins = called.starts_with(&app_line) || called.contains(&format!("\n{app_line}"));
    let caller = token.is_some() && !spots.imports_caller;
    if caller && !joins {
        import = format!("from vector2 import Caller{eol}{import}");
    }
    let mut out = match spots.after_imports {
        // The import stands above the call, so its place did not move.
        Some(end) if end <= at => {
            let line = called.get(end..).ok_or_else(wrong)?.find('\n');
            match line.map(|found| end + found + 1) {
                Some(next) => format!("{}{import}{eol}{}", &called[..next], &called[next..]),
                None => format!("{called}{eol}{import}{eol}"),
            }
        }
        Some(_) => return Err(wrong()),
        None => format!("{import}{eol}{called}"),
    };
    // Last, because it moves the places that were read from `text`.
    if caller
        && joins
        && let Some(found) = out.find(&app_line)
    {
        out.insert_str(found + app_line.len() - eol.len(), ", Caller");
    }
    Ok(out)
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
