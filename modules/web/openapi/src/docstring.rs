//! A docstring as summary, description and examples. An example is a line
//! `Example request:` or `Example response:`, followed by indented JSON.

use serde_json::Value;

#[derive(Default)]
pub(crate) struct Doc {
    pub(crate) summary: String,
    pub(crate) description: String,
    pub(crate) request: Option<Value>,
    pub(crate) response: Option<Value>,
}

/// Words of a member name whose value must not be copied out of an example.
const SECRET: [&str; 6] = ["password", "secret", "token", "apikey", "authorization", "credential"];

fn hide(value: &mut Value) {
    match value {
        Value::Object(members) => {
            for (name, member) in members {
                let plain = name.to_ascii_lowercase().replace(['_', '-'], "");
                if SECRET.iter().any(|word| plain.contains(word)) {
                    *member = Value::from("<secret>");
                } else {
                    hide(member);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(hide),
        _ => {}
    }
}

/// The indented lines at the start of `lines`, and how many they are.
fn block(lines: &[&str]) -> (String, usize) {
    let count = lines.iter().take_while(|line| line.is_empty() || line.starts_with(char::is_whitespace)).count();
    (lines[..count].join("\n"), count)
}

pub(crate) fn read(about: &str) -> Doc {
    let lines: Vec<&str> = about.lines().collect();
    let mut doc = Doc::default();
    let mut text = Vec::new();
    let mut at = 0;
    while at < lines.len() {
        let request = match lines[at].trim().to_ascii_lowercase().as_str() {
            "example request:" => Some(true),
            "example response:" | "example:" => Some(false),
            _ => None,
        };
        let Some(request) = request else {
            text.push(lines[at]);
            at += 1;
            continue;
        };
        let (json, count) = block(&lines[at + 1..]);
        // Not JSON, so it may hold anything: left out rather than shown.
        if let Ok(mut value) = serde_json::from_str::<Value>(&json) {
            hide(&mut value);
            if request {
                doc.request = Some(value);
            } else {
                doc.response = Some(value);
            }
        }
        at += 1 + count;
    }
    doc.summary = text.first().map_or("", |line| line.trim()).to_owned();
    doc.description = text.get(1..).unwrap_or_default().join("\n").trim().to_owned();
    doc
}
