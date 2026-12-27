//! The input of `engine.call/1`: one JSON object by the names of the handler's
//! parameters, split into the path, the query and the body of a request. The
//! route then checks each part as it checks a request from outside.

use std::fmt;

use serde::de::{Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;

use crate::Type;

/// Where one parameter of a handler goes in a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Slot {
    /// A path value, by its place among the path values.
    Path(usize),
    Query,
    /// A field of a filter class: a query value of the parameter of this name.
    Filter(Box<str>),
    Body,
    /// The header of this name.
    Header(Box<str>),
    /// The cookie of this name.
    Cookie(Box<str>),
}

/// One parameter of a handler that a client sends.
#[derive(Debug, Clone)]
pub struct Named {
    pub name: String,
    pub slot: Slot,
    pub ty: Type,
    /// It has no default, so it must be sent.
    pub required: bool,
}

/// The request parts of one input object.
#[derive(Debug, PartialEq, Eq)]
pub struct Split {
    /// The path values, in the order of the path. Not encoded.
    pub path: Vec<Box<str>>,
    /// The query string, with names and values encoded.
    pub query: String,
    /// The body as it was written, or nothing when the route has none.
    pub body: Vec<u8>,
    /// Header names and values. A cookie is a `cookie` header of its own.
    pub headers: Vec<(String, String)>,
}

/// The members of the top object in their order, so a name written twice is seen.
struct Members<'a>(Vec<(String, &'a RawValue)>);

impl<'de: 'a, 'a> serde::Deserialize<'de> for Members<'a> {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct Read<'a>(std::marker::PhantomData<&'a ()>);
        impl<'de: 'a, 'a> Visitor<'de> for Read<'a> {
            type Value = Members<'a>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("one JSON object")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let mut members = Vec::new();
                while let Some(member) = map.next_entry::<String, &'a RawValue>()? {
                    members.push(member);
                }
                Ok(Members(members))
            }
        }
        from.deserialize_map(Read(std::marker::PhantomData))
    }
}

/// Splits one JSON object into the parts of its request. Nothing at all counts as
/// an empty object, for a route without parameters.
///
/// # Errors
/// The input is not one object, it names a parameter twice or one that the route
/// does not have, or a path value or the body is missing.
pub fn split(input: &[u8], params: &[Named]) -> Result<Split, String> {
    let members = if input.is_empty() {
        Vec::new()
    } else {
        serde_json::from_slice::<Members<'_>>(input)
            .map_err(|_| "the input must be one JSON object, with one member for each parameter".to_owned())?
            .0
    };
    for (at, (name, _)) in members.iter().enumerate() {
        if !params.iter().any(|param| param.name == *name) {
            return Err(format!("{} is not a parameter of this route", crate::shorten(name)));
        }
        if members[..at].iter().any(|(other, _)| other == name) {
            return Err(format!("{name} is given twice"));
        }
    }
    let paths = params.iter().filter(|param| matches!(param.slot, Slot::Path(_))).count();
    let mut path: Vec<Box<str>> = vec![Box::default(); paths];
    let mut query = String::new();
    let mut body = Vec::new();
    let mut headers = Vec::new();
    for param in params {
        let found = members.iter().find(|(name, _)| *name == param.name);
        // null stands for a query, header or cookie value that is left out, so its
        // default counts.
        let read = !matches!(param.slot, Slot::Path(_) | Slot::Body);
        let value = found
            .map(|(_, value)| value.get())
            .filter(|text| !read || param.required || *text != "null");
        let Some(value) = value else {
            if read {
                // A required one is named by the check of the request.
                continue;
            }
            return Err(format!("{} is missing", param.name));
        };
        match &param.slot {
            Slot::Path(at) => {
                let text = text_of(&param.name, value)?;
                // A request from outside has no empty path value either.
                if text.is_empty() {
                    return Err(format!("{} is empty, but it is part of the path", param.name));
                }
                if let Some(place) = path.get_mut(*at) {
                    *place = text.into();
                }
            }
            Slot::Query | Slot::Filter(_) => {
                for text in texts_of(param, value)? {
                    if !query.is_empty() {
                        query.push('&');
                    }
                    encode(&mut query, &param.name);
                    query.push('=');
                    encode(&mut query, &text);
                }
            }
            Slot::Header(name) => {
                let texts = texts_of(param, value)?;
                headers.extend(texts.into_iter().map(|text| (name.to_string(), text)));
            }
            Slot::Cookie(name) => {
                let text = text_of(&param.name, value)?;
                if text.contains(';') {
                    return Err(format!("{} goes in a cookie, which cannot hold ';'", param.name));
                }
                headers.push(("cookie".into(), format!("{name}={text}")));
            }
            Slot::Body => body = value.as_bytes().to_vec(),
        }
    }
    Ok(Split { path, query, body, headers })
}

/// One text for a single value, and one for each item of a list.
fn texts_of(param: &Named, value: &str) -> Result<Vec<String>, String> {
    if !matches!(param.ty.unwrapped(), Type::List { .. }) {
        return Ok(vec![text_of(&param.name, value)?]);
    }
    let items: Vec<&RawValue> = serde_json::from_str(value)
        .map_err(|_| format!("{} must be a list", param.name))?;
    items.iter().map(|item| text_of(&param.name, item.get())).collect()
}

/// The text that a path or a query would carry. A number keeps every digit.
fn text_of(name: &str, raw: &str) -> Result<String, String> {
    match raw.as_bytes().first() {
        Some(b'"') => serde_json::from_str(raw).map_err(|_| format!("{name} is not a valid JSON text")),
        Some(b'{' | b'[' | b'n') => Err(format!(
            "{name} must be a number, a text or a bool, because it is part of the address"
        )),
        _ => Ok(raw.to_owned()),
    }
}

/// Percent-encodes everything but the unreserved characters.
fn encode(out: &mut String, text: &str) {
    use std::fmt::Write;

    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Named, Slot, split};
    use crate::Type;

    fn params() -> [Named; 3] {
        let text = Type::Text { min_len: 0, max_len: 9, rule: None };
        [
            Named { name: "id".into(), slot: Slot::Path(0), ty: Type::Int { min: 0, max: 99 }, required: true },
            Named { name: "q".into(), slot: Slot::Query, ty: text, required: false },
            Named { name: "item".into(), slot: Slot::Body, ty: Type::Bool, required: true },
        ]
    }

    #[test]
    fn splits_path_query_and_body_by_name() {
        let parts = split(br#"{"id": 7, "q": "a b", "item": {"a":1,"a":2}}"#, &params()).expect("valid");
        assert_eq!(parts.path, ["7".into()]);
        assert_eq!(parts.query, "q=a%20b");
        assert_eq!(parts.body, br#"{"a":1,"a":2}"#, "the body is not written again");
        let parts = split(br#"{"id": "7", "q": null, "item": true}"#, &params()).expect("valid");
        assert_eq!(parts.query, "");
    }

    #[test]
    fn refuses_unknown_repeated_and_missing_names() {
        for input in [
            &br#"{"id": 7, "nope": 1, "item": true}"#[..],
            br#"{"id": 7, "id": 8, "item": true}"#,
            br#"{"item": true}"#,
            br#"{"id": 7}"#,
            br#"{"id": "", "item": true}"#,
            b"[1]",
        ] {
            assert!(split(input, &params()).is_err());
        }
        assert!(split(b"", &[]).is_ok());
    }
}
