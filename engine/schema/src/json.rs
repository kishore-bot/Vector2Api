//! Minimal JSON writer. Output is compact UTF-8.

use crate::Value;
use crate::types::{Data, Type};

pub fn write_value(out: &mut Vec<u8>, value: &Value) {
    match value {
        Value::Null => out.extend_from_slice(b"null"),
        Value::Bool(true) => out.extend_from_slice(b"true"),
        Value::Bool(false) => out.extend_from_slice(b"false"),
        Value::Int(n) => out.extend_from_slice(itoa::Buffer::new().format(*n).as_bytes()),
        Value::Float(x) => out.extend_from_slice(ryu::Buffer::new().format_finite(*x).as_bytes()),
        Value::Text(text) => write_str(out, text),
    }
}

/// Writes checked data. Object fields come in the order of the type. A field
/// that was left out gets its default, or stays out when it has none.
pub fn write_data(out: &mut Vec<u8>, ty: &Type, data: &Data) {
    if let Type::Union(members) = ty.unwrapped() {
        let kind = crate::types::data_kind(data);
        if let Some(member) = members.iter().find(|member| member.json_kind() == kind) {
            return write_data(out, member, data);
        }
    }
    match (data, ty.unwrapped()) {
        (Data::Value(value), _) => write_value(out, value),
        (Data::List(items), Type::List { item, .. }) => {
            out.push(b'[');
            for (i, data) in items.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write_data(out, item, data);
            }
            out.push(b']');
        }
        (Data::List(items), Type::Tuple(types)) => {
            out.push(b'[');
            for (i, (data, ty)) in items.iter().zip(types).enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write_data(out, ty, data);
            }
            out.push(b']');
        }
        (Data::Object(values), Type::Object(fields)) => {
            out.push(b'{');
            let mut first = true;
            for (field, data) in fields.iter().zip(values) {
                if data.is_none() && field.default.is_none() {
                    continue;
                }
                if !first {
                    out.push(b',');
                }
                first = false;
                write_str(out, &field.name);
                out.push(b':');
                match (data, &field.default) {
                    (Some(data), _) => write_data(out, &field.ty, data),
                    (None, Some(default)) => out.extend_from_slice(default),
                    (None, None) => {}
                }
            }
            out.push(b'}');
        }
        // `parse_json` made the data from this type, so this cannot happen.
        _ => out.extend_from_slice(b"null"),
    }
}

/// Writes a quoted string. Runs of plain bytes are copied in one step.
pub fn write_str(out: &mut Vec<u8>, text: &str) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut rest = text.as_bytes();
    out.push(b'"');
    loop {
        let plain = plain_len(rest);
        out.extend_from_slice(&rest[..plain]);
        let Some(&b) = rest.get(plain) else {
            break;
        };
        rest = &rest[plain + 1..];
        let short = match b {
            b'"' => b'"',
            b'\\' => b'\\',
            b'\n' => b'n',
            b'\r' => b'r',
            b'\t' => b't',
            0x08 => b'b',
            0x0c => b'f',
            _ => {
                out.extend_from_slice(b"\\u00");
                out.push(HEX[usize::from(b >> 4)]);
                out.push(HEX[usize::from(b & 15)]);
                continue;
            }
        };
        out.extend_from_slice(&[b'\\', short]);
    }
    out.push(b'"');
}

/// How many bytes come before the first one that needs an escape.
///
/// Reads eight bytes at a time. In P06 this was three times as fast as the
/// C++26 kernel on text of 64 bytes and more.
fn plain_len(bytes: &[u8]) -> usize {
    const ONES: u64 = u64::MAX / 255;
    const HIGH: u64 = ONES << 7;
    // Not zero when a byte of `word` is below `limit`, which is at most 0x80.
    let below = |word: u64, limit: u64| word.wrapping_sub(ONES * limit) & !word & HIGH;
    let (words, _) = bytes.as_chunks::<8>();
    let found = words.iter().position(|chunk| {
        let word = u64::from_le_bytes(*chunk);
        let quote = word ^ (ONES * u64::from(b'"'));
        let backslash = word ^ (ONES * u64::from(b'\\'));
        below(word, 0x20) | below(quote, 1) | below(backslash, 1) != 0
    });
    let start = found.unwrap_or(words.len()) * 8;
    let tail = &bytes[start..];
    let special = |b: &u8| *b < 0x20 || *b == b'"' || *b == b'\\';
    start + tail.iter().position(special).unwrap_or(tail.len())
}

/// The same JSON with other names for some keys: `names` are pairs of the name
/// that is written and the name that stands for it. A key is a text before `:`;
/// values stay byte for byte. Keys are names of fields, so none has an escape.
#[must_use]
pub fn rename_keys(json: &[u8], names: &[(Box<str>, Box<str>)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(json.len() + 16);
    // `copied`: everything before it stands in `out`.
    let (mut at, mut copied) = (0, 0);
    while at < json.len() {
        if json[at] != b'"' {
            at += 1;
            continue;
        }
        let start = at + 1;
        at = start;
        while at < json.len() && json[at] != b'"' {
            at += if json[at] == b'\\' { 2 } else { 1 };
        }
        let end = at.min(json.len());
        at = end + 1;
        if json.get(at) != Some(&b':') {
            continue;
        }
        if let Some((_, other)) = names.iter().find(|one| one.0.as_bytes() == &json[start..end]) {
            out.extend_from_slice(&json[copied..start - 1]);
            write_str(&mut out, other);
            copied = at;
        }
    }
    out.extend_from_slice(&json[copied..]);
    out
}

#[cfg(test)]
mod renaming {
    use super::rename_keys;

    #[test]
    fn only_keys_change() {
        let names = [("first_name".into(), "firstName".into()), ("a".into(), "b\"".into())];
        let json = br#"{"first_name":"first_name","x":["a",{"a":"\":"}],"a":1}"#;
        let made = rename_keys(json, &names);
        assert_eq!(made, br#"{"firstName":"first_name","x":["a",{"b\"":"\":"}],"b\"":1}"#);
        assert_eq!(rename_keys(b"[1]", &names), b"[1]");
    }
}
