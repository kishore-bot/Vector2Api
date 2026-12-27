//! Secrets in files and in code. Only new ones are reported, and a finding
//! never holds the value.

use std::collections::HashSet;

use super::{LARGE, Python, SECRET_CODE, SECRET_FILE, SECRET_GUESS, SECRET_PLAIN, added};
use crate::change::FileChange;
use crate::credentials::{found, logins, secret_name, secret_value};
use crate::finding::Finding;
use crate::policy::Policy;

/// Files that are secrets by their name.
fn secret_file(path: &str, text: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let env = name == ".env"
        || (name.starts_with(".env.") && !name.ends_with("example") && !name.ends_with("sample"));
    env || matches!(name, "id_rsa" | "id_ed25519" | "id_ecdsa")
        || name.ends_with(".key")
        || path.contains(".vector/keys/")
        || (name.ends_with(".pem") && text.contains("PRIVATE KEY-----"))
}

type Finder = fn(&str) -> Vec<(usize, usize)>;

fn matches_of(text: &str, find: Finder) -> HashSet<&str> {
    text.lines()
        .flat_map(|line| find(line).into_iter().filter_map(move |(a, b)| line.get(a..b)))
        .collect()
}

pub fn file(change: &FileChange, out: &mut Vec<Finding>) {
    let Some(after) = &change.after else { return };
    let path = &change.path;
    let text = after.bytes.as_deref().map(String::from_utf8_lossy).unwrap_or_default();
    if change.before.is_none() && secret_file(path, &text) {
        out.push(Finding::new(SECRET_FILE, path, 0, "a file that holds a key or secrets is added"));
        return;
    }
    let old = change.text_before();
    if after.bytes.is_none() {
        out.push(Finding::new(LARGE, path, 0, "too large to check"));
    }
    let kinds: [(Finder, _, _); 2] = [
        (found, SECRET_CODE, "this looks like a real key"),
        (logins, SECRET_GUESS, "an address with a password in it"),
    ];
    for (find, rule, what) in kinds {
        let known = matches_of(old, find);
        for (at, line) in text.lines().enumerate() {
            if find(line).iter().any(|&(a, b)| line.get(a..b).is_some_and(|one| !known.contains(one))) {
                let line = u32::try_from(at + 1).unwrap_or(0);
                out.push(Finding::new(rule, path, line, what));
            }
        }
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    if name == "secrets.toml" {
        plain(path, &text, old, out);
    } else if name == "vector.toml" {
        settings(path, &text, old, out);
    }
}

fn strings(value: &toml::Value, key: &str, out: &mut Vec<(String, String)>) {
    match value {
        toml::Value::String(text) => out.push((key.to_owned(), text.clone())),
        toml::Value::Table(table) => table.iter().for_each(|(k, v)| strings(v, k, out)),
        toml::Value::Array(list) => list.iter().for_each(|v| strings(v, key, out)),
        _ => {}
    }
}

fn toml_strings(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Ok(table) = text.parse::<toml::Table>() {
        strings(&toml::Value::Table(table), "", &mut out);
    }
    out
}

/// `secrets.toml` belongs into Git only with encrypted values.
fn plain(path: &str, text: &str, old: &str, out: &mut Vec<Finding>) {
    let (before, after) = (toml_strings(old), toml_strings(text));
    for (name, value) in added(&before, &after, |one| one.clone()) {
        if !value.starts_with("v1:") && !value.starts_with("v2:") {
            let text = format!("`{name}` is not encrypted");
            out.push(Finding::new(SECRET_PLAIN, path, 0, text));
        }
    }
}

fn settings(path: &str, text: &str, old: &str, out: &mut Vec<Finding>) {
    let (before, after) = (toml_strings(old), toml_strings(text));
    for (name, value) in added(&before, &after, |one| one.clone()) {
        if secret_name(name) && secret_value(value) {
            let text = format!("`{name}` holds a fixed secret");
            out.push(Finding::new(SECRET_GUESS, path, 0, text));
        }
    }
}

/// A fixed text given to a name such as `password`, outside tests.
pub fn code(file: &Python, policy: &Policy, out: &mut Vec<Finding>) {
    let example = |folder: &String| {
        file.path.strip_prefix(folder.trim_end_matches('/')).is_some_and(|rest| rest.starts_with('/'))
    };
    if file.is_test() || policy.example_folders.iter().any(example) {
        return;
    }
    let key = |one: &crate::python::Assign| (one.name.clone(), one.value.clone());
    for one in added(&file.before.assigns, &file.after.assigns, key) {
        // A known shape is reported by the check of the whole file.
        if secret_name(&one.name) && secret_value(&one.value) && found(&one.value).is_empty() {
            let text = format!("`{}` is set to a fixed secret", one.name);
            out.push(Finding::new(SECRET_GUESS, &file.path, one.line, text));
        }
    }
}
