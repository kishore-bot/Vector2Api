//! One route as `engine.routes/1` gives it: `[number, name, method, path, read,
//! stream, public, allow, about, input, output]`.

use v2_sdk::Val;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Row<'a> {
    pub number: i64,
    pub name: &'a str,
    pub read: bool,
    pub stream: bool,
    pub public: bool,
    pub allow: Option<&'a str>,
    pub about: &'a str,
    pub input: &'a str,
    pub output: Option<&'a str>,
}

/// The rows of the answer, or `None` when it is not the list the engine documents.
pub(crate) fn rows(answer: &Val) -> Option<Vec<Row<'_>>> {
    let Val::List(items) = answer else {
        return None;
    };
    items.iter().map(row).collect()
}

fn row(item: &Val) -> Option<Row<'_>> {
    let Val::List(fields) = item else {
        return None;
    };
    let [number, name, _method, _path, read, stream, public, allow, about, input, output] = fields.as_slice()
    else {
        return None;
    };
    let flag = |value: &Val| match value {
        Val::Bool(flag) => Some(*flag),
        _ => None,
    };
    let Val::Int(number) = number else {
        return None;
    };
    Some(Row {
        number: *number,
        name: text(name)?,
        read: flag(read)?,
        stream: flag(stream)?,
        public: flag(public)?,
        allow: optional(allow)?,
        about: text(about)?,
        input: text(input)?,
        output: optional(output)?,
    })
}

fn text(value: &Val) -> Option<&str> {
    match value {
        Val::Text(text) => Some(text),
        _ => None,
    }
}

/// A text or NULL; `None` for any other value.
fn optional(value: &Val) -> Option<Option<&str>> {
    match value {
        Val::Null => Some(None),
        other => text(other).map(Some),
    }
}
