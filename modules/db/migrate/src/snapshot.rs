//! The shape of a schema: per table the columns (SQL type text), the rules
//! (constraints) and the indexes. The same shape as 1.0.0 `Snapshot`.
//! The model and the live database write the same text but differ in quotes,
//! so comparisons ignore `"`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub type Snapshot = BTreeMap<String, Table>;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Table {
    pub columns: BTreeMap<String, String>,
    pub rules: BTreeMap<String, String>,
    pub indexes: BTreeMap<String, String>,
}

/// What follows this in a text is not compared: the name that an index or a rule of
/// MongoDB and Neo4j is made with, which a server may have chosen otherwise.
pub const NAMED: char = '\u{1f}';

/// Equal when the quotes around names are ignored: the database quotes a name only
/// when it must. A quote inside a text in `'...'`, such as a default, counts.
#[must_use]
pub fn same_text(left: &str, right: &str) -> bool {
    counted(left) == counted(right)
}

fn counted(text: &str) -> String {
    let text = text.split(NAMED).next().unwrap_or(text);
    let (mut name, mut value) = (false, false);
    text.chars()
        .filter(|&c| {
            if c == '\'' && !name {
                value = !value;
            } else if c == '"' && !value {
                name = !name;
                return false;
            }
            true
        })
        .collect()
}

/// Differs, where a missing value is different from any text.
#[must_use]
pub fn differs(left: Option<&String>, right: Option<&String>) -> bool {
    match (left, right) {
        (Some(a), Some(b)) => !same_text(a, b),
        (None, None) => false,
        _ => true,
    }
}

fn same_map(left: &BTreeMap<String, String>, right: &BTreeMap<String, String>) -> bool {
    left.len() == right.len()
        && left.iter().all(|(name, text)| matches!(right.get(name), Some(other) if same_text(text, other)))
}

/// True when both snapshots describe the same tables, columns, rules and indexes.
#[must_use]
pub fn same(left: &Snapshot, right: &Snapshot) -> bool {
    left.len() == right.len()
        && left.iter().all(|(name, table)| match right.get(name) {
            Some(other) => {
                same_map(&table.columns, &other.columns)
                    && same_map(&table.rules, &other.rules)
                    && same_map(&table.indexes, &other.indexes)
            }
            None => false,
        })
}

/// One line for each difference, for the drift message.
#[must_use]
pub fn difference(before: &Snapshot, after: &Snapshot) -> String {
    let mut lines = Vec::new();
    let tables = before.keys().chain(after.keys()).collect::<std::collections::BTreeSet<_>>();
    for name in tables {
        let (Some(old), Some(new)) = (before.get(name), after.get(name)) else {
            let word = if after.contains_key(name) { "add" } else { "remove" };
            lines.push(format!("{word} {name}"));
            continue;
        };
        let sections = [
            ("columns", &old.columns, &new.columns),
            ("rules", &old.rules, &new.rules),
            ("indexes", &old.indexes, &new.indexes),
        ];
        for (section, left, right) in sections {
            let keys = left.keys().chain(right.keys()).collect::<std::collections::BTreeSet<_>>();
            for key in keys {
                if differs(left.get(key), right.get(key)) {
                    let was = left.get(key).map_or("absent", String::as_str);
                    let now = right.get(key).map_or("absent", String::as_str);
                    lines.push(format!("{name}.{section}.{key}: {was} -> {now}").replace(NAMED, " "));
                }
            }
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_quotes_around_names_are_ignored() {
        assert!(same_text(r#"UNIQUE ("Name")"#, "UNIQUE (Name)"));
        assert!(same_text(r#"text DEFAULT 'it''s'::"Kind""#, "text DEFAULT 'it''s'::Kind"));
        // An apostrophe inside a quoted name starts no text.
        assert!(same_text(r#"("o'brien", "b")"#, "(o'brien, b)"));
        assert!(!same_text(r#"DEFAULT 'say "hi"'"#, "DEFAULT 'say hi'"));
    }
}
