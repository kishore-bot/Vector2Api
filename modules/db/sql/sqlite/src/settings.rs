//! `[db]` and `[db.NAME]` with `kind = "sqlite"`: the keys, defaults and checks.
//! Every error names the key to change.

use std::path::{Component, Path, PathBuf};
use std::time::Duration;

/// Where the database is. `:memory:` is one connection that reads and writes share.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Memory,
    File(PathBuf),
}

/// One database entry, checked.
#[derive(Clone, Debug)]
pub struct Config {
    /// `""` for `[db]`, the name for `[db.NAME]`.
    pub entry: String,
    pub target: Target,
    /// Connections that read at the same time. Memory has one.
    pub readers: usize,
    /// How long a request waits for a free connection and for a lock.
    pub wait: Duration,
    /// The most that one statement may run.
    pub statement: Duration,
}

/// Keys of 1.0.0 or of the other databases that SQLite does not have.
const NOT_HERE: &[(&str, &str)] = &[
    ("host", "SQLite has no host: remove it, name is the file"),
    ("port", "SQLite has no port: remove it"),
    ("user", "SQLite has no users: remove it"),
    ("password", "SQLite has no password: remove it"),
    ("tls", "SQLite has no network connection: remove tls"),
    ("ca", "SQLite has no network connection: remove ca"),
    ("pool", "SQLite uses readers = N for the reading connections: use that instead of pool"),
    ("transaction_timeout", "a transaction is limited by the engine: remove transaction_timeout"),
    ("long_transaction", "remove long_transaction: this module does not have it"),
    ("migrate_user", "SQLite has no users: remove migrate_user"),
    ("migrate_password", "SQLite has no users: remove migrate_password"),
    ("migrate_lock_timeout", "SQLite locks the whole file: use migrate_wait and remove migrate_lock_timeout"),
];

impl Config {
    /// Reads one entry. `folder` is the folder of the app: relative names start there.
    ///
    /// # Errors
    /// A key is unknown or wrong. The message names the key and what to write.
    pub fn parse(entry: &str, pairs: &[(String, String)], folder: &Path) -> Result<Self, String> {
        let here = if entry.is_empty() { "[db]".to_owned() } else { format!("[db.{entry}]") };
        let get = |key: &str| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
        for (key, _) in pairs {
            let known = matches!(key.as_str(), "encryption_key" | "old_encryption_keys" | "cache_bytes" | "kind" | "name" | "readers" | "wait" | "statement_timeout" | "check" | "migrate" | "migrate_wait");
            if known {
                continue;
            }
            if let Some((_, why)) = NOT_HERE.iter().find(|(k, _)| k == key) {
                return Err(format!("{here}: {why}"));
            }
            return Err(format!("{here}: unknown key {key}; remove it"));
        }
        v2_db::cache::budget(get("cache_bytes")).map_err(|why| format!("{here}: {why}"))?;
        match get("kind") {
            Some("sqlite") => {}
            Some(other) => return Err(format!("{here}: kind = \"{other}\" is not SQLite; this module takes only sqlite")),
            None => return Err(format!("{here} needs kind = \"sqlite\"")),
        }
        let name = get("name").unwrap_or("");
        if name.is_empty() {
            return Err(format!("{here} needs name, the file, such as name = \"app.db\" or name = \":memory:\""));
        }
        let target = target_of(name, folder, &here)?;
        let readers = match (&target, get("readers")) {
            (Target::Memory, None) => 1,
            (Target::Memory, Some(_)) => {
                return Err(format!("{here}: ':memory:' has one connection; remove readers"));
            }
            (Target::File(_), value) => int(value.unwrap_or("4"), 1, 16, &here, "readers")?,
        };
        let wait = seconds(get("wait").unwrap_or("2"), 0.001, 60.0, &here, "wait")?;
        let statement = seconds(get("statement_timeout").unwrap_or("5"), 0.001, 3600.0, &here, "statement_timeout")?;
        Ok(Self {
            entry: entry.to_owned(),
            target,
            readers,
            wait,
            statement,
        })
    }
}

/// `:memory:`, an absolute path, or a path inside the folder of the app. A relative
/// path that climbs out with `..` is refused: write an absolute path for that.
fn target_of(name: &str, folder: &Path, here: &str) -> Result<Target, String> {
    if name == ":memory:" {
        return Ok(Target::Memory);
    }
    if name.starts_with(':') || name.contains('\0') {
        return Err(format!("{here}: name = {name:?} is not a file; only \":memory:\" starts with a colon"));
    }
    let path = Path::new(name);
    if path.is_absolute() {
        return Ok(Target::File(path.to_path_buf()));
    }
    if path.components().any(|part| matches!(part, Component::ParentDir)) {
        return Err(format!("{here}: name = {name:?} leaves the folder of the app; write an absolute path to use it"));
    }
    if folder.as_os_str().is_empty() {
        return Err(format!("{here}: the folder of the app is unknown; update vector2api"));
    }
    Ok(Target::File(folder.join(path)))
}

fn int(text: &str, low: i64, high: i64, here: &str, key: &str) -> Result<usize, String> {
    let value: i64 = text
        .parse()
        .map_err(|_| format!("{here}: {key} = {text} is not a whole number"))?;
    if !(low..=high).contains(&value) {
        return Err(format!("{here}: {key} must be from {low} to {high}, got {value}"));
    }
    usize::try_from(value).map_err(|_| format!("{here}: {key} is too large"))
}

fn seconds(text: &str, low: f64, high: f64, here: &str, key: &str) -> Result<Duration, String> {
    let value: f64 = text
        .parse()
        .map_err(|_| format!("{here}: {key} = {text} is not a number of seconds"))?;
    if !value.is_finite() || value < low || value > high {
        return Err(format!("{here}: {key} must be from {low} to {high} seconds, got {text}"));
    }
    Ok(Duration::from_secs_f64(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }

    #[test]
    fn a_relative_name_starts_in_the_folder_of_the_app() {
        let folder = Path::new("/app");
        let config = Config::parse("", &pairs(&[("kind", "sqlite"), ("name", "data/app.db")]), folder).unwrap();
        assert_eq!(config.target, Target::File(folder.join("data/app.db")));
        assert_eq!(config.readers, 4);
    }

    #[test]
    fn memory_has_one_connection() {
        let folder = Path::new("/app");
        let config = Config::parse("", &pairs(&[("kind", "sqlite"), ("name", ":memory:")]), folder).unwrap();
        assert_eq!(config.target, Target::Memory);
        assert_eq!(config.readers, 1);
        assert!(Config::parse("", &pairs(&[("kind", "sqlite"), ("name", ":memory:"), ("readers", "2")]), folder).is_err());
    }

    #[test]
    fn a_relative_name_cannot_leave_the_folder() {
        let folder = Path::new("/app");
        let refused = Config::parse("", &pairs(&[("kind", "sqlite"), ("name", "../other.db")]), folder);
        assert!(refused.unwrap_err().contains("absolute path"));
    }

    #[test]
    fn a_postgres_key_is_named_and_refused() {
        let folder = Path::new("/app");
        let refused = Config::parse("", &pairs(&[("kind", "sqlite"), ("name", "a.db"), ("host", "x")]), folder);
        assert!(refused.unwrap_err().contains("remove it"));
    }
}
