//! What `vector.toml` says for the flavor of the package, and what of it cannot
//! work in a package.

use std::path::Path;

use toml::{Table, Value};
use v2_config::{BuildSettings, Config, EventLoop, LimitSettings, Shape, Vault};

use crate::platform::Platform;

const FILE: &str = v2_config::FILE;

/// Modules that talk to nobody outside of this computer. An app with another one is
/// not started by the build: it would reach the real servers of its flavor.
const QUIET: [&str; 28] = [
    "build", "compression", "context", "csv", "dashboard", "db", "evals", "events", "files", "flags", "format", "geo", "graphql", "guard", "jobs", "jsonrpc",
    "languages", "local", "locks", "login", "openapi", "profiler", "pulse", "sandbox", "sqlite", "static", "storage", "uploads",
];

#[derive(Debug)]
pub struct Settings {
    pub build: BuildSettings,
    /// `[modules] use` of the flavor.
    pub modules: Vec<String>,
    pub port: u16,
    pub cert: Option<String>,
    pub key: Option<String>,
    pub uvloop: bool,
    /// The seconds of a clean stop.
    pub drain: u64,
    /// `secrets.toml` has values of the flavor, so their key is needed.
    pub sealed: bool,
    /// `[cache]` names a server that several computers share.
    shared: bool,
    /// The entries with a SQLite file, such as `db`.
    pub sqlite: Vec<String>,
    /// The folder of local storage, in the folder of the app.
    pub files: Option<String>,
}

fn text(error: impl ToString) -> String {
    error.to_string()
}

/// A whole path on a computer of that kind.
fn is_whole(path: &str, platform: Platform) -> bool {
    match platform {
        Platform::Linux => path.starts_with('/'),
        Platform::Windows => path.starts_with("\\\\") || path.as_bytes().get(1) == Some(&b':'),
    }
}

/// `[section]` of the flavor, as it is written. `Config` makes whole paths of this
/// computer, which say nothing about the server.
fn written(all: &Table, section: &str, flavor: &str) -> Table {
    let table = |from: Option<&Value>| from.and_then(|one| one.get(section)).and_then(Value::as_table).cloned().unwrap_or_default();
    let mut found = all.get(section).and_then(Value::as_table).cloned().unwrap_or_default();
    found.extend(table(all.get("flavors").and_then(|flavors| flavors.get(flavor))));
    found
}

impl Settings {
    /// # Errors
    /// The file is wrong.
    pub fn read(folder: &Path, flavor: &str) -> Result<Self, String> {
        let mut config = Config::open(folder, flavor, true).map_err(text)?;
        let source = std::fs::read_to_string(folder.join(FILE)).unwrap_or_default();
        let all: Table = source.parse().map_err(|_| format!("{FILE} is not valid TOML"))?;
        let server = config.server().map_err(text)?;
        if config.shape().map_err(text)? == Some(Shape::Services) {
            return Err("vector2 build makes no package of a split app ([shape] kind = \"services\") yet: each service is a process of its own. \
                        Use the container: vector2 new container"
                .into());
        }
        let named = written(&all, "server", flavor);
        let word = |key: &str| named.get(key).and_then(Value::as_str).map(str::to_owned);
        let kinds = config.entry_kinds();
        let own = |kind: &'static str| kinds.iter().filter(move |entry| entry.kind == kind);
        let in_memory = |table: &Table| table.get("name").and_then(Value::as_str) == Some(":memory:");
        let files = own("local").map(|entry| entry.table.get("path").and_then(Value::as_str).unwrap_or(".vector/files").to_owned()).next();
        Ok(Self {
            build: config.build_settings().map_err(text)?,
            sqlite: own("sqlite").filter(|entry| !in_memory(&entry.table)).map(v2_config::EntryKind::path).collect(),
            files,
            shared: config.shared_server().map_err(text)?.is_some(),
            modules: config.module_names().map_err(text)?,
            port: server.port,
            cert: word("cert"),
            key: word("key"),
            uvloop: server.event_loop == EventLoop::Uvloop,
            drain: config.limits(LimitSettings::default()).map_err(text)?.drain.as_secs(),
            sealed: Vault::open(folder, flavor).map_err(text)?.names().next().is_some(),
        })
    }

    /// What lies in the package and must not: a key, and data that the next version
    /// would not have. For release and uat.
    ///
    /// # Errors
    /// The first such path, with the place where a whole one belongs.
    pub fn refuse_paths(&self, folder: &Path, name: &str, flavor: &str, platform: Platform) -> Result<(), String> {
        let (certs, data) = match platform {
            Platform::Linux => (format!("/run/credentials/{name}.service/"), format!("/var/lib/{name}/")),
            Platform::Windows => (format!("C:\\ProgramData\\{name}\\"), format!("C:\\ProgramData\\{name}\\")),
        };
        for (key, path, file) in [("key", &self.key, "server.key"), ("cert", &self.cert, "server.pem")] {
            if let Some(path) = path.as_deref().filter(|path| !is_whole(path, platform)) {
                return Err(format!(
                    "[server] {key} = {path:?} lies in the package, and keys and certificates never go in. Write its path on the server \
                     under [flavors.{flavor}.server], for example '{certs}{file}'"
                ));
            }
        }
        let mut config = Config::open(folder, flavor, true).map_err(text)?;
        for entry in config.entry_kinds().iter().filter(|entry| self.sqlite.contains(&entry.path())) {
            let file = entry.table.get("name").and_then(Value::as_str).unwrap_or_default();
            if !is_whole(file, platform) {
                let place = entry.path();
                return Err(format!(
                    "[{place}] name = {file:?} lies in the package and would be lost with the next version. Write a whole path under \
                     [flavors.{flavor}.{place}], for example '{data}{}'",
                    file.rsplit(['/', '\\']).next().unwrap_or("app.db")
                ));
            }
        }
        Ok(())
    }

    /// The first module, or `[cache]`, that talks to another computer.
    pub fn talks(&self) -> Option<&str> {
        if self.shared {
            return Some("[cache]");
        }
        self.modules.iter().map(String::as_str).find(|name| !QUIET.contains(name))
    }
}

/// `vector.toml` for the trial start: the certificate `cert` and `key`, one worker,
/// and an empty file of its own for each SQLite database.
pub fn for_trial(source: &str, flavor: &str, sqlite: &[String], folder: &Path) -> Result<String, String> {
    let mut all: Table = source.parse().map_err(|_| format!("{FILE} is not valid TOML"))?;
    let at = |name: &str| Value::String(folder.join(name).display().to_string());
    let mut set = |path: &str, key: &str, value: Value| -> Result<(), String> {
        let mut table = &mut all;
        for part in ["flavors", flavor].into_iter().chain(path.split('.')) {
            let next = table.entry(part).or_insert_with(|| Value::Table(Table::new()));
            table = next.as_table_mut().ok_or_else(|| format!("{FILE}: {path} must be a section"))?;
        }
        table.insert(key.to_owned(), value);
        Ok(())
    };
    set("server", "cert", at("trial.pem"))?;
    set("server", "key", at("trial.key"))?;
    set("server", "workers", Value::Integer(1))?;
    // Python, which asks it, knows no HTTP/3.
    set("server", "http_tcp", Value::Boolean(true))?;
    for (number, entry) in sqlite.iter().enumerate() {
        set(entry, "name", at(&format!("trial-{number}.db")))?;
    }
    toml::to_string(&all).map_err(text)
}

/// `vector.toml` with the changes of one flavor only. None: it has no other one. `check`
/// judges every flavor that a file names, and the others miss their secrets there.
///
/// # Errors
/// The file is not TOML.
pub fn config_of(source: &str, flavor: &str) -> Result<Option<String>, String> {
    let mut all: Table = source.parse().map_err(|_| format!("{FILE} is not valid TOML"))?;
    let Some(flavors) = all.get_mut("flavors").and_then(Value::as_table_mut) else { return Ok(None) };
    if flavors.keys().all(|name| name == flavor) {
        return Ok(None);
    }
    let own = flavors.remove(flavor);
    flavors.clear();
    flavors.extend(own.map(|own| (flavor.to_owned(), own)));
    let text = toml::to_string(&all).map_err(text)?;
    Ok(Some(format!("# Written by vector2 build, with the values of {flavor} only.\n{text}")))
}

/// `secrets.toml` with the sealed values of one flavor. None: it has none of it. The
/// server has only that key, and `check` there would call all others unreadable.
///
/// # Errors
/// The file is not TOML.
pub fn secrets_of(source: &str, flavor: &str) -> Result<Option<String>, String> {
    let all: Table = source.parse().map_err(|_| format!("{} is not valid TOML", v2_config::SECRETS_FILE))?;
    let Some(own) = all.get(flavor).and_then(Value::as_table).filter(|own| !own.is_empty()) else { return Ok(None) };
    let text = toml::to_string(&Table::from_iter([(flavor.to_owned(), Value::Table(own.clone()))])).map_err(text)?;
    Ok(Some(format!("# The sealed values of {flavor}, put here by vector2 build.\n{text}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(toml: &str, flavor: &str) -> (tempfile::TempDir, Result<Settings, String>) {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join(FILE), toml).unwrap();
        let found = Settings::read(folder.path(), flavor);
        (folder, found)
    }

    #[test]
    fn the_flavor_says_which_modules_and_paths() {
        let toml = "[modules]\nuse = [\"db\", \"sqlite\", \"testing\"]\n[db]\nkind = \"sqlite\"\nname = \"shop.db\"\n\
                    [flavors.release.modules]\nuse = [\"db\", \"sqlite\"]\n[flavors.release.server]\ncert = \"/c.pem\"\nkey = \"certs/server.key\"\nport = 443\n";
        let (folder, found) = read(toml, "release");
        let mut found = found.unwrap();
        assert_eq!((found.modules.len(), found.port, found.sqlite.len()), (2, 443, 1));
        let refused = |found: &Settings, platform| found.refuse_paths(folder.path(), "shop", "release", platform).unwrap_err();
        let why = refused(&found, Platform::Linux);
        assert!(why.contains("keys and certificates never go in") && why.contains("/run/credentials/shop.service/server.key"), "{why}");
        found.key = Some("/run/x.key".into());
        let why = refused(&found, Platform::Linux);
        assert!(why.contains("would be lost") && why.contains("[flavors.release.db]") && why.contains("/var/lib/shop/shop.db"), "{why}");
        assert!(refused(&found, Platform::Windows).contains("/run/x.key"), "no whole path on Windows");
    }

    #[test]
    fn an_unknown_key_of_build_is_refused() {
        assert!(read("[build]\nimage = true\n", "release").1.unwrap_err().contains("image"));
    }

    #[test]
    fn only_an_app_that_talks_to_nobody_is_started() {
        let of = |names: &str| read(&format!("[modules]\nuse = [{names}]\n"), "release").1.unwrap();
        assert_eq!(of("\"db\", \"sqlite\", \"build\"").talks(), None);
        assert_eq!(of("\"db\", \"postgres\"").talks(), Some("postgres"));
    }

    #[test]
    fn the_changes_of_other_flavors_stay_out() {
        let source = "[a]\nx = 1 # said\n[flavors.dev.a]\nx = 2\n[flavors.release.a]\nx = 3\n";
        let all: Table = config_of(source, "release").unwrap().unwrap().parse().unwrap();
        assert_eq!((all["a"]["x"].as_integer(), all["flavors"]["release"]["a"]["x"].as_integer(), all["flavors"].get("dev")), (Some(1), Some(3), None));
        assert_eq!(config_of("[a]\nx = 1 # said\n[flavors.uat.a]\nx = 2\n", "uat").unwrap(), None, "the file stays as it is");
    }

    #[test]
    fn the_shared_server_and_a_split_app_are_seen() {
        let shared = read("[cache]\nkind = \"redis\"\nhost = \"redis.internal\"\n", "release").1.unwrap();
        assert_eq!(shared.talks(), Some("[cache]"));
        assert!(read("[shape]\nkind = \"services\"\n", "release").1.unwrap_err().contains("split app"));
    }

    #[test]
    fn only_the_sealed_values_of_the_flavor_go_in() {
        let source = "[dev]\n\"session.key\" = \"v2:a:DEV\"\n[release]\n\"session.key\" = \"v2:b:REL\"\n";
        let text = secrets_of(source, "release").unwrap().unwrap();
        assert!(text.contains("\"session.key\" = \"v2:b:REL\"") && !text.contains("DEV"), "{text}");
        assert_eq!(secrets_of(source, "uat").unwrap(), None);
    }

    #[test]
    fn the_trial_changes_only_its_own_copy() {
        let toml = "[db]\nkind = \"sqlite\"\nname = \"/var/lib/shop/real.db\"\n[flavors.release.server]\nkey = \"/real.key\"\n";
        let text = for_trial(toml, "release", &["db".into()], Path::new("/tmp/t")).unwrap();
        let (_folder, found) = read(&text, "release");
        let found = found.unwrap();
        assert!(found.key.unwrap().ends_with("trial.key"));
        let all: Table = text.parse().unwrap();
        assert!(written(&all, "db", "release")["name"].as_str().unwrap().ends_with("trial-0.db"));
    }
}
