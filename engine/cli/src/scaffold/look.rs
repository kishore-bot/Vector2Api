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
        // Of the folder of the app itself only the files: `.venv` lies there too.
        tenants: tenant_table(root, DEEPEST)
            || ["features", "core"].iter().any(|folder| tenant_table(&root.join(folder), 0)),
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

/// Folders below `features` or `core` that are read.
const DEEPEST: u8 = 4;

fn tenant_table(folder: &Path, depth: u8) -> bool {
    let Ok(entries) = fs::read_dir(folder) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let path = entry.path();
        // `file_type` does not follow a link.
        let Ok(kind) = entry.file_type() else { return false };
        if kind.is_dir() {
            return depth < DEEPEST && tenant_table(&path, depth + 1);
        }
        kind.is_file()
            && path.extension().is_some_and(|end| end == "py")
            && fs::read_to_string(&path).is_ok_and(|text| names_tenant(&text))
    })
}

/// Whether the head of a class gives `tenant=` anything but `False` or `None`. The
/// head may go over several lines and hold comments, texts and brackets.
fn names_tenant(text: &str) -> bool {
    let mut from = 0;
    text.split_inclusive('\n').any(|line| {
        let start = from;
        from += line.len();
        let class = line.trim_start().strip_prefix("class").is_some_and(|rest| rest.starts_with([' ', '\t', '\\']));
        class && head(&text[start..]).is_some_and(|value| !["False", "None"].contains(&value))
    })
}

/// The value of `tenant=` in the brackets of the class that `text` begins with.
fn head(text: &str) -> Option<&str> {
    let mut rest = &text[text.find(['(', ':'])?..];
    let mut depth = 0;
    // What came before the next character: a name may not begin in the middle of one.
    let mut before = ' ';
    while let Some(c) = rest.chars().next() {
        let mut step = c.len_utf8();
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            '#' => step = rest.find('\n').unwrap_or(rest.len()),
            '"' | '\'' => step = quoted(rest, c),
            't' if depth == 1 && !(before.is_alphanumeric() || before == '_' || before == '.') => {
                let value = rest.strip_prefix("tenant").map(str::trim_start).and_then(|rest| rest.strip_prefix('='));
                if let Some(value) = value.map(str::trim_start).filter(|value| !value.starts_with('=')) {
                    let end = value.find(|c: char| c == ',' || c == ')' || c == '#' || c.is_whitespace());
                    return Some(&value[..end.unwrap_or(value.len())]);
                }
            }
            _ => {}
        }
        if depth == 0 {
            return None;
        }
        before = c;
        rest = &rest[step..];
    }
    None
}

/// The length of the text that begins here, with its quotes.
fn quoted(rest: &str, quote: char) -> usize {
    let long = quote.to_string().repeat(3);
    let end = if rest.starts_with(&long) { &long[..] } else { &long[..1] };
    let mut at = end.len();
    while at < rest.len() {
        if rest[at..].starts_with(end) {
            return at + end.len();
        }
        let c = rest[at..].chars().next().map_or(1, char::len_utf8);
        let next = rest[at + c..].chars().next().map_or(0, char::len_utf8);
        at += if rest[at..].starts_with('\\') { c + next } else { c };
    }
    rest.len()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{look, names_tenant};

    #[test]
    fn a_tenant_in_the_file_of_the_app_or_deep_in_a_feature_counts() {
        for file in ["app.py", "features/orders/tables/model.py", "core/model.py"] {
            let root = tempfile::tempdir().expect("folder");
            let path = root.path().join(file);
            fs::create_dir_all(path.parent().expect("parent")).expect("made");
            assert!(!look(root.path(), None).tenants, "{file}");
            fs::write(&path, "class A(\n    Model,\n    tenant=True,\n): ...\n").expect("written");
            assert!(look(root.path(), None).tenants, "{file}");
        }
        let root = tempfile::tempdir().expect("folder");
        fs::create_dir_all(root.path().join(".venv/lib")).expect("made");
        fs::write(root.path().join(".venv/lib/a.py"), "class A(Model, tenant=True): ...\n").expect("written");
        assert!(!look(root.path(), None).tenants, "a library is not the app");
    }

    #[test]
    fn a_tenant_is_found_however_the_class_is_written() {
        for yes in [
            "class A(Model, tenant=True):\n    id: int = key()\n",
            "class A(Model, tenant = True, table=\"a\"): ...",
            "class A(\n    Model,\n    tenant=True,\n    audit=True,\n):\n    pass\n",
            "class A(Model, tenant=\"company\"):\n    pass\n",
            "class A(Model, table=\"a)\",  # tenant? (yes)\n        tenant=True):\n    pass\n",
            "class A(Base[int], tenant=TENANTS):\n    pass\n",
            "if True:\n    class A(Model, tenant=True):\n        pass\n",
            "x = \"é\"\nclass Ä(Model, table='it\\'s', tenant=True): pass",
            "class A(Model, table=\"\"\"a\"b)\"\"\", tenant=True): pass",
        ] {
            assert!(names_tenant(yes), "{yes}");
        }
    }

    #[test]
    fn other_uses_of_the_word_are_no_tenant() {
        for no in [
            "class A(Model):\n    tenant: str = \"x\"\n",
            "class A(Model, tenant=False):\n    pass\n",
            "class A(Model, tenant=None): pass",
            "class A(Model, x=f(tenant=True)):\n    pass\n",
            "class A(Model, no_tenant=True): pass",
            "class A(Model, table=\"tenant=True\"): pass",
            "class A:\n    def a(self, tenant=True): pass\n",
            "# class A(Model, tenant=True):\n",
            "classes = dict(tenant=True)\n",
            "class A(Model  # never closed, tenant=True",
            "class", "class ", "class A(", "class A(\"", "class A('\\",
        ] {
            assert!(!names_tenant(no), "{no}");
        }
    }
}
