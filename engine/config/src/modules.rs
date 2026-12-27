//! `[modules]` in `vector.toml`: which installed modules run, their settings
//! sections, the entries that name a module by `kind`, and the secrets they read
//! from the vault.

use toml::{Table, Value as Toml};
use v2_core::{StartupError, refuse};

use crate::file::{Config, FILE};
use crate::redact;

type Result<T> = std::result::Result<T, StartupError>;

/// The section that names the modules to load.
pub const SECTION: &str = "modules";

/// A section, or a sub-table of one, that names a module with `kind`. `[db]` with
/// `kind = "postgres"` is the entry `""`; `[db.logs]` is the entry `logs`.
#[derive(Clone)]
pub struct EntryKind {
    /// The top-level section, such as `db`.
    pub section: String,
    /// The entry name, or `""` for the section itself.
    pub entry: String,
    /// The module that gives the entry, such as `postgres`.
    pub kind: String,
    /// The values of the entry, without its sub-entries.
    pub table: Table,
}

impl EntryKind {
    /// The path of the entry in `vector.toml`, such as `db.logs`.
    #[must_use]
    pub fn path(&self) -> String {
        if self.entry.is_empty() {
            self.section.clone()
        } else {
            format!("{}.{}", self.section, self.entry)
        }
    }
}

impl Config {
    /// The modules of `[modules] use`, in the order written. Nothing is loaded
    /// when there is no section, so an app without modules pays nothing.
    ///
    /// # Errors
    /// The section has a key other than `use`, or a name is not a module name.
    pub fn module_names(&mut self) -> Result<Vec<String>> {
        let Some(section) = self.values(SECTION) else {
            return Ok(Vec::new());
        };
        self.claim(SECTION);
        if let Some(key) = section.keys().find(|key| *key != "use") {
            refuse!("{FILE} [modules] has {key}, but only use is known. Remove it.");
        }
        let Some(value) = section.get("use") else {
            return Ok(Vec::new());
        };
        let Toml::Array(items) = value else {
            refuse!("{FILE} [modules] use must be a list of names, such as [\"csv\"]");
        };
        let mut names: Vec<String> = Vec::with_capacity(items.len());
        for item in items {
            let Toml::String(name) = item else {
                refuse!("{FILE} [modules] use must hold only names, such as \"csv\"");
            };
            if !is_module_name(name) {
                refuse!("{FILE} [modules] use has {name}; a module name uses lowercase letters, digits and _");
            }
            if names.contains(name) {
                refuse!("{FILE} [modules] use lists {name} twice");
            }
            names.push(name.clone());
        }
        Ok(names)
    }

    /// Every section and sub-table with a `kind`. Each one is claimed, so it is not
    /// refused as unused; the start checks that a module is in use for each kind.
    pub fn entry_kinds(&mut self) -> Vec<EntryKind> {
        let mut names: std::collections::BTreeSet<String> = self.base.keys().cloned().collect();
        let changed = self.all_changes.get(&self.flavor).and_then(Toml::as_table);
        names.extend(changed.into_iter().flat_map(|table| table.keys().cloned()));
        let mut found = Vec::new();
        for section in names {
            // `[shape] kind` and such are the engine's own words, not a module.
            if crate::file::RESERVED.contains(&section.as_str()) {
                continue;
            }
            let Some(table) = self.values(&section) else {
                continue;
            };
            // `[cache] kind = "redis"` is the shared server, not the module `redis`.
            if section == SHARED && is_shared(&table) {
                continue;
            }
            if let Some(Toml::String(kind)) = table.get("kind") {
                let own = table.iter().filter(|(_, value)| !value.is_table()).map(|(k, v)| (k.clone(), v.clone())).collect();
                found.push(EntryKind {
                    section: section.clone(),
                    entry: String::new(),
                    kind: kind.clone(),
                    table: own,
                });
            }
            for (entry, value) in &table {
                let Toml::Table(sub) = value else {
                    continue;
                };
                if let Some(Toml::String(kind)) = sub.get("kind") {
                    found.push(EntryKind {
                        section: section.clone(),
                        entry: entry.clone(),
                        kind: kind.clone(),
                        table: sub.clone(),
                    });
                }
            }
            if found.iter().any(|one| one.section == section) {
                self.claim(&section);
            }
        }
        found
    }

    /// The settings of one module: its section with its name, such as `[csv]`.
    /// It counts as read, so `refuse_unused` does not refuse it. None when the
    /// file has no such section.
    pub fn module_section(&mut self, name: &str) -> Option<Table> {
        let values = self.values(name)?;
        self.claim(name);
        Some(values)
    }

    /// The keys of `[cache]`, when it names a Redis or Valkey server, with the
    /// password of the vault. Reading it claims nothing: see [`Config::claim_shared`].
    ///
    /// # Errors
    /// The password is written in `vector.toml`, or a value is a list or a table.
    pub fn shared_server(&self) -> Result<Option<Vec<(String, String)>>> {
        let Some(table) = self.values(SHARED).filter(is_shared) else {
            return Ok(None);
        };
        let mut pairs = Vec::with_capacity(table.len() + 1);
        for (key, value) in &table {
            let text = match value {
                Toml::String(text) => text.clone(),
                Toml::Integer(number) => number.to_string(),
                Toml::Float(number) => number.to_string(),
                Toml::Boolean(flag) => flag.to_string(),
                _ => refuse!("{FILE} [{SHARED}] {key} must be one value"),
            };
            if key != "password" {
                pairs.push((key.clone(), text));
            }
        }
        if let Some(password) = self.secret(SHARED, "password")? {
            pairs.push(("password".into(), password));
        }
        Ok(Some(pairs))
    }

    /// Something uses `[cache]`, so it is not refused as unused.
    pub fn claim_shared(&mut self) {
        self.claim(SHARED);
    }

    /// The entries of a module whose own section needs no `kind`: `[ai]` and each
    /// `[ai.NAME]`. Those with a `kind` are in `entry_kinds` already.
    pub fn own_entries(&mut self, name: &str) -> Vec<EntryKind> {
        let Some(table) = self.values(name) else {
            return Vec::new();
        };
        self.claim(name);
        let made = |entry: &str, table: Table| EntryKind {
            section: name.to_owned(),
            entry: entry.to_owned(),
            kind: name.to_owned(),
            table,
        };
        let mut found = Vec::new();
        let own: Table = table.iter().filter(|(_, value)| !value.is_table()).map(|(k, v)| (k.clone(), v.clone())).collect();
        if !own.is_empty() && !own.contains_key("kind") {
            found.push(made("", own));
        }
        for (entry, value) in &table {
            if let Toml::Table(sub) = value
                && !sub.contains_key("kind")
            {
                found.push(made(entry, sub.clone()));
            }
        }
        found
    }

    /// The values at a path such as `db` or `db.logs`.
    fn lookup(&self, path: &str) -> Option<Table> {
        let mut parts = path.split('.');
        let mut table = self.values(parts.next()?)?;
        for part in parts {
            table = table.get(part)?.as_table()?.clone();
        }
        Some(table)
    }

    /// The secret `path.name` from the vault. It may not also be written in
    /// `vector.toml`. The value is registered for redaction and never printed.
    ///
    /// # Errors
    /// The secret is written in `vector.toml`, or the vault cannot be read.
    pub fn secret(&self, path: &str, name: &str) -> Result<Option<String>> {
        let key = format!("{path}.{name}");
        if self.lookup(path).is_some_and(|table| table.contains_key(name)) {
            refuse!(
                "{FILE} has {key} in the open. Remove it, and store the secret with `vector2 \
                 secrets set {key} --flavor {}`",
                self.flavor
            );
        }
        let Some(vault) = &self.vault else {
            return Ok(None);
        };
        if !vault.has(&key) {
            return Ok(None);
        }
        if self.sealed {
            // Long enough for any limit that a secret has; nothing is read.
            return Ok(Some("x".repeat(64)));
        }
        let value = vault.get(&key)?;
        redact::hide(&value);
        Ok(Some(value))
    }
}

/// The section of the server that workers and machines share.
const SHARED: &str = "cache";

fn is_shared(table: &Table) -> bool {
    matches!(table.get("kind").and_then(Toml::as_str), Some("redis" | "valkey"))
}

fn is_module_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    matches!(bytes.next(), Some(b'a'..=b'z'))
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

#[cfg(test)]
mod tests {
    use crate::file::Config;

    #[test]
    fn no_section_means_no_modules() {
        let mut config = Config::of_text("[app]\nname = \"x\"\n", "dev").expect("valid");
        assert!(config.module_names().expect("ok").is_empty());
    }

    #[test]
    fn the_names_and_their_section_are_read() {
        let text = "[modules]\nuse = [\"csv\", \"postgres\"]\n\n[csv]\nsize = 3\n";
        let mut config = Config::of_text(text, "dev").expect("valid");
        assert_eq!(config.module_names().expect("ok"), ["csv", "postgres"]);
        assert!(config.module_section("csv").is_some());
        assert!(config.refuse_unused().is_ok(), "the module section counts as read");
    }

    #[test]
    fn a_bad_name_or_a_second_key_is_refused() {
        let mut bad = Config::of_text("[modules]\nuse = [\"Csv\"]\n", "dev").expect("valid");
        assert!(bad.module_names().is_err());
        let mut extra = Config::of_text("[modules]\nuse = []\nmax = 1\n", "dev").expect("valid");
        assert!(extra.module_names().is_err());
    }

    #[test]
    fn entries_are_the_sections_and_sub_tables_with_a_kind() {
        let text = "[db]\nkind = \"postgres\"\nhost = \"a\"\n\n[db.logs]\nkind = \"postgres\"\nhost = \"b\"\n";
        let mut config = Config::of_text(text, "dev").expect("valid");
        let entries = config.entry_kinds();
        let names: Vec<String> = entries.iter().map(super::EntryKind::path).collect();
        assert_eq!(names, ["db", "db.logs"]);
        assert!(config.refuse_unused().is_ok());
    }

    #[test]
    fn the_shared_server_is_no_module_and_keeps_its_password_in_the_vault() {
        let text = "[cache]\nkind = \"redis\"\nhost = \"a\"\nport = 1\n";
        let mut config = Config::of_text(text, "dev").expect("valid");
        assert!(config.entry_kinds().is_empty());
        let pairs = config.shared_server().expect("ok").expect("there");
        assert!(pairs.contains(&("port".to_owned(), "1".to_owned())));
        assert!(config.refuse_unused().is_err(), "nothing claimed it yet");
        config.claim_shared();
        assert!(config.refuse_unused().is_ok());
        let open = "[cache]\nkind = \"redis\"\npassword = \"plain\"\n";
        assert!(Config::of_text(open, "dev").expect("valid").shared_server().is_err());
    }

    #[test]
    fn the_shape_is_no_entry_and_a_module_may_have_entries_of_its_own() {
        let text = "[shape]\nkind = \"modular\"\n[ai]\nmodel = \"a\"\n[ai.fast]\nmodel = \"b\"\n[ai.old]\nkind = \"ai\"\n";
        let mut config = Config::of_text(text, "dev").expect("valid");
        let path = super::EntryKind::path;
        assert_eq!(config.entry_kinds().iter().map(path).collect::<Vec<_>>(), ["ai.old"]);
        assert_eq!(config.own_entries("ai").iter().map(path).collect::<Vec<_>>(), ["ai", "ai.fast"]);
        assert!(config.own_entries("none").is_empty());
    }

    #[test]
    fn a_secret_written_in_the_file_is_refused() {
        let text = "[db]\nkind = \"postgres\"\npassword = \"plain\"\n";
        let config = Config::of_text(text, "dev").expect("valid");
        assert!(config.secret("db", "password").is_err());
    }
}
