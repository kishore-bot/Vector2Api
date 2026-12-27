//! `vector.toml`: an opened CORS, a raised limit, a changed security setting,
//! also inside `[flavors.*]`.

use std::collections::BTreeMap;

use toml::Value;

use super::{CORS, RAISED, SETTING, UNREAD_SETTING};
use crate::change::FileChange;
use crate::finding::Finding;

/// Any change of a key in these sections is a matter for a person.
const SECURITY: [&str; 6] = ["security", "server", "pulse", "login", "oidc", "roles"];
/// Adding one of these only takes something away from a caller.
const TIGHTENS: [&str; 3] = ["tenant_inflight", "tenant_rate", "max_memory"];

fn flat(value: &Value, key: String, out: &mut BTreeMap<String, Value>) {
    match value {
        Value::Table(table) => {
            for (name, inner) in table {
                let dot = if key.is_empty() { "" } else { "." };
                flat(inner, format!("{key}{dot}{name}"), out);
            }
        }
        other => {
            out.insert(key, other.clone());
        }
    }
}

fn read(text: &str) -> Option<BTreeMap<String, Value>> {
    let table = text.parse::<toml::Table>().ok()?;
    let mut out = BTreeMap::new();
    flat(&Value::Table(table), String::new(), &mut out);
    Some(out)
}

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Integer(n) => Some(*n as f64),
        Value::Float(n) => Some(*n),
        _ => None,
    }
}

fn list(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(list)) => list.iter().map(Value::to_string).collect(),
        Some(other) => vec![other.to_string()],
        None => Vec::new(),
    }
}

/// The line of a key, for the message. 0 when it cannot be told.
fn line(text: &str, key: &str) -> u32 {
    let name = key.rsplit('.').next().unwrap_or(key);
    let found = text.lines().position(|line| {
        line.trim_start().strip_prefix(name).is_some_and(|rest| rest.trim_start().starts_with('='))
    });
    found.and_then(|at| u32::try_from(at + 1).ok()).unwrap_or(0)
}

pub fn check(file: &FileChange, out: &mut Vec<Finding>) {
    let path = &file.path;
    if path.rsplit('/').next() != Some("vector.toml") {
        return;
    }
    let Some(after) = read(file.text_after()) else {
        out.push(Finding::new(UNREAD_SETTING, path, 0, "vector.toml cannot be read"));
        return;
    };
    let before = read(file.text_before()).unwrap_or_default();
    let mut keys: Vec<&String> = before.keys().chain(after.keys()).collect();
    keys.sort();
    keys.dedup();
    for key in keys {
        let (old, new) = (before.get(key), after.get(key));
        if old == new {
            continue;
        }
        let at = line(file.text_after(), key);
        let mut push = |rule, text: String| out.push(Finding::new(rule, path, at, text));
        // `flavors.release.cors.origins` is `cors.origins` of one flavor.
        let plain = key.strip_prefix("flavors.").and_then(|rest| rest.split_once('.'));
        let plain = plain.map_or(key.as_str(), |(_, rest)| rest);
        let (section, name) = plain.split_once('.').unwrap_or((plain, ""));
        match section {
            "cors" if name == "origins" => {
                let had = list(old);
                if list(new).iter().any(|origin| !had.contains(origin)) {
                    push(CORS, format!("`{key}` lets another website call the app"));
                }
            }
            "cors" if name == "credentials" && new == Some(&Value::Boolean(true)) => {
                push(CORS, format!("`{key}`: other websites may now send cookies"));
            }
            "limits" => {
                let raised = match (old.and_then(number), new.and_then(number)) {
                    (Some(a), Some(b)) => b > a,
                    (None, Some(_)) if old.is_none() => !TIGHTENS.contains(&name),
                    _ => true,
                };
                if raised {
                    push(RAISED, format!("`{key}` was raised, set or removed"));
                }
            }
            "shape" if new.and_then(Value::as_str) == Some("monolith") => {
                push(SETTING, "`monolith` switches the borders between features off".into());
            }
            _ if SECURITY.contains(&section) => push(SETTING, format!("`{key}` changed")),
            _ => {}
        }
    }
}
