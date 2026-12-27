//! `vector.toml`: an opened CORS, a raised limit, a changed security setting,
//! also inside `[flavors.*]`.

use std::collections::BTreeMap;

use toml::Value;

use super::{CORS, RAISED, SETTING, UNREAD_SETTING};
use crate::change::FileChange;
use crate::finding::Finding;

/// A change of any key is a matter for a person, also of the app's own
/// sections: any of them may name money, an address, a key, a folder or a
/// right. Only these are quiet: texts of the API description, how answers are
/// compressed and how often a queue is looked at. None of them decides who may
/// do what, or where data goes.
const HARMLESS: [&str; 8] = [
    "compression.codings", "compression.enabled", "compression.threshold", "events.poll_ms",
    "jobs.poll_ms", "openapi.description", "openapi.title", "openapi.version",
];
/// Adding one of these only takes something away from a caller.
const TIGHTENS: [&str; 3] = ["tenant_inflight", "tenant_rate", "max_memory"];

fn flat(value: &Value, key: String, out: &mut BTreeMap<String, Value>) {
    match value {
        // An empty section counts too: it can be enough to switch a thing on.
        Value::Table(table) if table.is_empty() && !key.is_empty() => {
            out.insert(key, value.clone());
        }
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
        // Nothing is raised, opened or switched off by an empty one of these.
        let empty = new.or(old).and_then(Value::as_table).is_some_and(toml::Table::is_empty);
        if HARMLESS.contains(&plain) || (empty && matches!(section, "cors" | "limits" | "shape")) {
            continue;
        }
        match section {
            "cors" if name == "origins" => {
                let had = list(old);
                if list(new).iter().any(|origin| !had.contains(origin)) {
                    push(CORS, format!("`{key}` lets another website call the app"));
                }
            }
            "cors" if name == "credentials" => {
                if new == Some(&Value::Boolean(true)) {
                    push(CORS, format!("`{key}`: other websites may now send cookies"));
                }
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
            "shape" if name == "kind" => {
                if new.and_then(Value::as_str) == Some("monolith") {
                    push(SETTING, "`monolith` switches the borders between features off".into());
                }
            }
            _ => push(SETTING, format!("`{key}` changed")),
        }
    }
}
