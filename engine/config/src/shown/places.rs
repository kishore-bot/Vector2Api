//! The line of every key of `vector.toml`, by its path, such as
//! `flavors.dev.server.port`.

use std::collections::HashMap;

use toml::de::{DeTable, DeValue};

/// Empty for a text that is not TOML: the loader says so itself.
pub(super) fn lines(text: &str) -> HashMap<String, usize> {
    let mut found = HashMap::new();
    if let Ok(table) = DeTable::parse(text) {
        walk(table.get_ref(), "", text, &mut found);
    }
    found
}

fn walk(table: &DeTable<'_>, prefix: &str, text: &str, found: &mut HashMap<String, usize>) {
    for (key, value) in table {
        let path = match prefix {
            "" => key.get_ref().to_string(),
            _ => format!("{prefix}.{}", key.get_ref()),
        };
        let before = &text.as_bytes()[..key.span().start.min(text.len())];
        found.insert(path.clone(), before.iter().filter(|byte| **byte == b'\n').count() + 1);
        if let DeValue::Table(inner) = value.get_ref() {
            walk(inner, &path, text, found);
        }
    }
}
