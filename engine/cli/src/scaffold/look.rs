//! What the app of a new feature has: a database, tenants, callers. Read from
//! `vector.toml` and the files; nothing of the app runs.

use std::fs;
use std::path::Path;

use toml::{Table, Value};

use super::toml_text;

const DATABASES: [&str; 6] = ["db", "sqlite", "postgres", "mysql", "mongodb", "neo4j"];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Has {
    pub database: bool,
    /// A table of the app says `tenant=True`.
    pub tenants: bool,
    pub testing: bool,
    /// The database of dev is not marked for tests, so the tests refuse it.
    pub unmarked: bool,
}

pub(super) fn look(root: &Path, config: Option<&str>) -> Has {
    let table = config.and_then(|text| toml_text::parse(text).ok()).unwrap_or_default();
    let modules = toml_text::dev_modules(&table);
    let database = modules.iter().any(|one| DATABASES.contains(&one.as_str()));
    Has {
        database,
        tenants: ["features", "core"].iter().any(|folder| tenant_table(&root.join(folder), 0)),
        testing: modules.iter().any(|one| one == "testing"),
        unmarked: database && !marked(&table),
    }
}

/// Whether a module in use says who calls (`[auth]` in its `module.toml`).
pub fn names_callers(root: &Path, package: &Path) -> bool {
    let config = fs::read_to_string(root.join("vector.toml")).unwrap_or_default();
    let table = toml_text::parse(&config).unwrap_or_default();
    toml_text::dev_modules(&table).iter().any(|name| {
        let manifest = fs::read_to_string(package.join(name).join("module.toml"));
        manifest.is_ok_and(|text| text.parse::<Table>().is_ok_and(|one| one.contains_key("auth")))
    })
}

/// The test client takes a database with `test` in its name, or `:memory:`.
fn marked(table: &Table) -> bool {
    let dev = table.get("flavors").and_then(|all| all.get("dev")?.get("db")?.get("name"));
    let base = table.get("db").and_then(|db| db.get("name"));
    dev.or(base)
        .and_then(Value::as_str)
        .is_some_and(|name| name == ":memory:" || name.to_ascii_lowercase().contains("test"))
}

fn tenant_table(folder: &Path, depth: u8) -> bool {
    let Ok(entries) = fs::read_dir(folder) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let path = entry.path();
        // `file_type` does not follow a link.
        let Ok(kind) = entry.file_type() else { return false };
        if kind.is_dir() {
            return depth < 4 && tenant_table(&path, depth + 1);
        }
        kind.is_file()
            && path.extension().is_some_and(|end| end == "py")
            && fs::read_to_string(&path).is_ok_and(|text| {
                text.lines().any(|line| line.starts_with("class ") && line.contains("tenant=True"))
            })
    })
}
