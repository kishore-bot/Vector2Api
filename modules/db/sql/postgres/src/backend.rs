//! The module entry: the settings the engine gives (`Args::entries()`), the check
//! at startup, and the driver of one entry. The macro `export_db!` in `lib.rs`
//! turns this into the module the SDK loads.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use v2_db::backend::CommandError;
use v2_db::fixed::DdlStep;
use v2_db::model::Catalog;
use v2_migrate::{CommandCall, Error as MigrateError};
use v2_sdk::{Args, Error, Host, Settings};

use crate::driver::PgDriver;
use crate::settings::Settings as PgSettings;

/// Every `[db]` and `[db.NAME]` entry, as the engine passes them: the name, and
/// the pairs of text (`""` is `[db]`).
pub struct PostgresSettings {
    entries: Vec<(String, Vec<(String, String)>)>,
    checked: BTreeMap<String, Arc<AtomicBool>>,
}

impl Settings for PostgresSettings {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        let folder = PathBuf::from(args.folder()?);
        let mut entries: Vec<(String, Vec<(String, String)>)> = Vec::new();
        for (name, inner) in args.entries()? {
            if entries.iter().any(|(seen, _)| seen == name) {
                return Err(Error::refused(
                    "bad_settings",
                    format!("[db.{name}] is written twice; keep one"),
                ));
            }
            // In a test the entry may have a database of its own.
            entries.push((name.to_owned(), under(&folder, crate::command::applied(name, pairs_of(&inner)?))));
        }
        // Every entry is read here, so a wrong one is refused before the server starts.
        let checked = PgSettings::from_entries(&entries)
            .map_err(|text| refused(&text))?
            .into_iter()
            .filter(|settings| settings.row_security)
            .map(|settings| (settings.entry, Arc::new(AtomicBool::new(false))))
            .collect();
        Ok(Self { entries, checked })
    }
}

impl PostgresSettings {
    /// The pairs of one entry, `""` for `[db]`.
    pub(crate) fn pairs(&self, entry: &str) -> Option<&[(String, String)]> {
        self.entries
            .iter()
            .find(|(name, _)| name == entry)
            .map(|(_, pairs)| pairs.as_slice())
    }
}

/// A relative `ca` is a file of the app, wherever the server was started.
fn under(folder: &Path, pairs: Vec<(String, String)>) -> Vec<(String, String)> {
    let join = |(key, value): (String, String)| {
        if key != "ca" || Path::new(&value).is_absolute() {
            return (key, value);
        }
        let found = folder.join(&value).to_string_lossy().into_owned();
        (key, found)
    };
    pairs.into_iter().map(join).collect()
}

/// The module backend: what `export_db!` needs.
pub struct PostgresBackend;

impl v2_db::Backend for PostgresBackend {
    type Settings = PostgresSettings;
    type Driver = PgDriver;
    const NAME: &'static str = "postgres";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const FIXED_SQL: bool = true;
    const AUDIT: bool = true;

    fn check(settings: &PostgresSettings) -> Result<(), Error> {
        PgSettings::from_entries(&settings.entries).map_err(|text| refused(&text))?;
        Ok(())
    }

    async fn test_database(
        settings: &PostgresSettings, step: &str, entry: &str, name: &str, flavor: &str,
    ) -> Result<(), Error> {
        let pairs = settings.pairs(entry).ok_or_else(|| Error::failed("unknown_entry", "no such PostgreSQL entry"))?;
        crate::command::test_database(entry, pairs, step, name, flavor).await
    }

    fn ready_entries(settings: &PostgresSettings) -> Vec<String> {
        settings.checked.keys().cloned().collect()
    }

    fn own_steps(settings: &PostgresSettings, entry: &str, catalog: &Catalog) -> Result<Vec<DdlStep>, Error> {
        if !settings.checked.contains_key(entry) {
            return Ok(Vec::new());
        }
        crate::rls::steps(catalog).map_err(|error| refused(&error.to_string()))
    }

    async fn ready(settings: &PostgresSettings, entry: &str, catalog: &Catalog, steps: &[DdlStep]) -> Result<(), Error> {
        let Some(checked) = settings.checked.get(entry) else { return Ok(()) };
        let pairs = settings.pairs(entry).ok_or_else(|| Error::failed("unknown_entry", "no such PostgreSQL entry"))?;
        let runtime = PgSettings::parse(entry, pairs).map_err(|text| refused(&text))?;
        crate::rls::verify_start(&runtime, catalog, steps).await
            .map_err(|error| refused(&error.to_string()))?;
        checked.store(true, Ordering::Release);
        Ok(())
    }

    async fn command_with_ddl(
        settings: &PostgresSettings,
        entry: &str,
        catalog: &Catalog,
        ddl: &[DdlStep],
        folder: &str,
        words: Vec<String>,
        flavor: &str,
    ) -> Result<(i64, String), CommandError> {
        let call = CommandCall {
            folder: PathBuf::from(folder),
            entry: entry.to_owned(),
            words,
            flavor: flavor.to_owned(),
        };
        crate::command::run_command(settings, entry, catalog, ddl, call)
            .await
            .map_err(|error| {
                // The database text is for the log only; the shown text never has it.
                let detail = match &error {
                    MigrateError::Database(text) => Some(text.clone()),
                    _ => None,
                };
                CommandError { shown: error.to_string(), detail }
            })
    }

    async fn command(
        settings: &PostgresSettings,
        entry: &str,
        catalog: &Catalog,
        folder: &str,
        words: Vec<String>,
        flavor: &str,
    ) -> Result<(i64, String), CommandError> {
        Self::command_with_ddl(settings, entry, catalog, &[], folder, words, flavor).await
    }

    fn encryption_keys(settings: &PostgresSettings, entry: &str) -> Option<(String, Option<String>)> {
        v2_db::seal::from_pairs(settings.pairs(entry)?)
    }

    fn cache_bytes(settings: &PostgresSettings, entry: &str) -> Option<String> {
        v2_db::cache::setting(settings.pairs(entry)?)
    }

    fn open(settings: &PostgresSettings, entry: &str) -> Result<PgDriver, Error> {
        let Some((_, pairs)) = settings.entries.iter().find(|(name, _)| name == entry) else {
            return Err(Error::failed(
                "unknown_entry",
                format!("no database entry named \"{entry}\" in the settings"),
            ));
        };
        PgDriver::open(entry, pairs)
            .map(|driver| driver.check_before_use(settings.checked.get(entry).cloned()))
            .map_err(|text| refused(&text))
    }

    fn open_for_host(settings: &PostgresSettings, entry: &str, host: Host) -> Result<PgDriver, Error> {
        let pairs = settings.pairs(entry).ok_or_else(|| Error::failed("unknown_entry", "no such PostgreSQL entry"))?;
        let parsed = PgSettings::parse(entry, pairs).map_err(|text| refused(&text))?;
        PgDriver::with_host(&parsed, Some(host))
            .map(|driver| driver.check_before_use(settings.checked.get(entry).cloned()))
            .map_err(|text| refused(&text))
    }
}

/// A setting is wrong: the message says what to change, and it may be shown.
fn refused(text: &str) -> Error {
    Error::refused("bad_settings", text)
}

/// The pairs `[key, value]` of one entry. Text, numbers and booleans become text;
/// a null is left out. The replicas list uses one validated endpoint per line.
fn pairs_of(args: &Args<'_>) -> Result<Vec<(String, String)>, Error> {
    let v2_sdk::Val::List(items) = args.to_val() else {
        return Err(refused("the entry must be a list of [key, value] pairs"));
    };
    let mut pairs = Vec::with_capacity(items.len());
    for item in items {
        let v2_sdk::Val::List(mut pair) = item else {
            return Err(refused("each setting must be a [key, value] pair"));
        };
        if pair.len() != 2 {
            return Err(refused("each setting must be a [key, value] pair"));
        }
        let value = pair.pop().unwrap_or(v2_sdk::Val::Null);
        let v2_sdk::Val::Text(key) = pair.pop().unwrap_or(v2_sdk::Val::Null) else {
            return Err(refused("a setting key must be text"));
        };
        let text = match value {
            v2_sdk::Val::Null => continue,
            v2_sdk::Val::List(items) if key == "replicas" => {
                let mut endpoints = Vec::with_capacity(items.len().min(32));
                if items.len() > 32 {
                    return Err(refused("replicas takes at most 32 endpoints"));
                }
                for item in items {
                    match item {
                        v2_sdk::Val::Text(text) if !text.is_empty() && text.len() <= 260 && !text.chars().any(char::is_control) => endpoints.push(text),
                        _ => return Err(refused("replicas needs a list of host or host:port values")),
                    }
                }
                endpoints.join("\n")
            }
            _ if key == "replicas" => return Err(refused("replicas needs a list of host or host:port values")),
            v2_sdk::Val::Text(text) => text,
            v2_sdk::Val::Int(number) => number.to_string(),
            v2_sdk::Val::Float(number) => number.to_string(),
            v2_sdk::Val::Bool(flag) => flag.to_string(),
            v2_sdk::Val::Bytes(_) | v2_sdk::Val::List(_) => {
                return Err(refused(&format!("the setting \"{key}\" must be text, a number or a boolean")));
            }
        };
        pairs.push((key, text));
    }
    Ok(pairs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use v2_db::Backend as _;
    use v2_db::driver::Driver as _;

    fn settings() -> PostgresSettings {
        let pairs = vec![
            ("kind".to_owned(), "postgres".to_owned()),
            ("host".to_owned(), "localhost".to_owned()),
            ("name".to_owned(), "app".to_owned()),
            ("user".to_owned(), "app".to_owned()),
            ("tls".to_owned(), "off".to_owned()),
        ];
        PostgresSettings {
            entries: vec![(String::new(), pairs)],
            checked: BTreeMap::new(),
        }
    }

    #[test]
    fn only_this_module_says_that_it_runs_fixed_sql() {
        const { assert!(PostgresBackend::FIXED_SQL) };
    }

    #[test]
    fn a_row_security_entry_requires_the_runtime_check() {
        let mut config = settings();
        let pairs = &mut config.entries[0].1;
        pairs.push(("row_security".into(), "true".into()));
        let checked = Arc::new(AtomicBool::new(false));
        config.checked.insert(String::new(), checked);
        let driver = PostgresBackend::open(&config, "").expect("local configuration");
        assert!(driver.tenant_scoped());
        assert_eq!(PostgresBackend::ready_entries(&config), [""]);

        let pairs = &mut config.entries[0].1;
        pairs.push(("replicas".into(), "localhost:5433".into()));
        assert!(PostgresBackend::check(&config).is_err());
    }

    #[test]
    fn a_relative_ca_starts_at_the_folder_of_the_app() {
        let pair = |value: &str| vec![("ca".to_owned(), value.to_owned()), ("name".to_owned(), "certs/a".to_owned())];
        let folder = Path::new("/srv/app");
        let found = under(folder, pair("certs/ca.pem"));
        assert_eq!(Path::new(&found[0].1), folder.join("certs/ca.pem"));
        assert_eq!(found[1].1, "certs/a");
        assert_eq!(under(folder, pair("/etc/ca.pem")), pair("/etc/ca.pem"));
    }

    #[test]
    fn check_accepts_a_local_entry() {
        assert!(PostgresBackend::check(&settings()).is_ok());
    }

    #[test]
    fn open_refuses_an_entry_that_is_not_in_the_settings() {
        match PostgresBackend::open(&settings(), "logs") {
            Err(error) => assert_eq!(error.code(), "unknown_entry"),
            Ok(_) => panic!("an unknown entry must be refused"),
        }
    }

    #[test]
    fn pairs_finds_the_entry_by_name() {
        assert!(settings().pairs("").is_some());
        assert!(settings().pairs("logs").is_none());
    }
}
