//! The module entry: the settings the engine gives, the check at startup, the
//! driver of one entry and the `db` command. `export_db!` makes the module.

use std::path::{Path, PathBuf};

use v2_db::backend::CommandError;
use v2_db::model::Catalog;
use v2_sdk::{Args, Error, Host, Settings, Val};

use crate::driver::MongoDriver;
use crate::settings::Settings as Entry;

/// Every `[db]` and `[db.NAME]` entry as the engine passes them, and the folder
/// of the app. A relative `ca` starts in that folder.
pub struct MongoSettings {
    entries: Vec<(String, Vec<(String, String)>)>,
    folder: PathBuf,
}

impl Settings for MongoSettings {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        let folder = PathBuf::from(args.folder()?);
        if !folder.is_absolute() {
            return Err(refused("the folder of the app must be absolute; update vector2api"));
        }
        let mut entries: Vec<(String, Vec<(String, String)>)> = Vec::new();
        for (name, inner) in args.entries()? {
            if entries.iter().any(|(seen, _)| seen == name) {
                return Err(refused(&format!("[db.{name}] is written twice; keep one")));
            }
            entries.push((name.to_owned(), pairs_of(&inner)?));
        }
        let settings = Self { entries, folder };
        // Every entry is read, so a wrong one is refused before the engine starts.
        Entry::from_entries(&settings.entries, &settings.folder).map_err(|text| refused(&text))?;
        Ok(settings)
    }
}

impl MongoSettings {
    /// The pairs of one entry, `""` for `[db]`.
    pub(crate) fn pairs(&self, entry: &str) -> Option<&[(String, String)]> {
        self.entries.iter().find(|(name, _)| name == entry).map(|(_, pairs)| pairs.as_slice())
    }

    /// One entry, checked; `""` is `[db]`.
    pub(crate) fn entry(&self, name: &str) -> Result<Entry, String> {
        let (_, pairs) = self
            .entries
            .iter()
            .find(|(found, _)| found == name)
            .ok_or_else(|| format!("no database entry named \"{name}\" in the settings"))?;
        Entry::parse(name, pairs, &self.folder)
    }

    pub(crate) fn folder(&self) -> &Path {
        &self.folder
    }
}

/// The module backend: what `export_db!` needs.
pub struct MongoBackend;

impl v2_db::Backend for MongoBackend {
    type Settings = MongoSettings;
    type Driver = MongoDriver;
    const NAME: &'static str = "mongodb";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    // A second claim of a key does not wait here, and this was not proven.
    const ONCE: bool = false;
    const REFERS: bool = true;

    fn check(settings: &MongoSettings) -> Result<(), Error> {
        Entry::from_entries(&settings.entries, settings.folder())
            .map(|_| ())
            .map_err(|text| refused(&text))
    }

    /// Answers at once: nothing connects until the first request.
    fn encryption_keys(settings: &MongoSettings, entry: &str) -> Option<(String, Option<String>)> {
        v2_db::seal::from_pairs(settings.pairs(entry)?)
    }

    fn cache_bytes(settings: &MongoSettings, entry: &str) -> Option<String> {
        v2_db::cache::setting(settings.pairs(entry)?)
    }

    fn open(settings: &MongoSettings, entry: &str) -> Result<MongoDriver, Error> {
        let config = settings.entry(entry).map_err(|text| refused(&text))?;
        // A wrong `ca` stops the start, and not the first request.
        crate::client::options(&config).map_err(|text| refused(&text))?;
        Ok(MongoDriver::new(config))
    }

    fn open_for_host(settings: &MongoSettings, entry: &str, host: Host) -> Result<MongoDriver, Error> {
        Ok(Self::open(settings, entry)?.logged(host, entry))
    }

    async fn command(
        settings: &MongoSettings,
        entry: &str,
        catalog: &Catalog,
        folder: &str,
        words: Vec<String>,
        flavor: &str,
    ) -> Result<(i64, String), CommandError> {
        crate::migrate::run(settings, entry, catalog, folder, words, flavor).await
    }
}

/// A setting is wrong: the text says what to change, and it may be shown.
fn refused(text: &str) -> Error {
    Error::refused("bad_settings", text)
}

/// The pairs `[key, value]` of one entry. Text, numbers and booleans become text;
/// a null is left out (the default applies); a list or bytes is refused.
fn pairs_of(args: &Args<'_>) -> Result<Vec<(String, String)>, Error> {
    let Val::List(items) = args.to_val() else {
        return Err(refused("the entry must be a list of [key, value] pairs"));
    };
    let mut pairs = Vec::with_capacity(items.len());
    for item in items {
        let Val::List(mut pair) = item else {
            return Err(refused("each setting must be a [key, value] pair"));
        };
        if pair.len() != 2 {
            return Err(refused("each setting must be a [key, value] pair"));
        }
        let value = pair.pop().unwrap_or(Val::Null);
        let Val::Text(key) = pair.pop().unwrap_or(Val::Null) else {
            return Err(refused("a setting key must be text"));
        };
        let text = match value {
            Val::Null => continue,
            Val::Text(text) => text,
            Val::Int(number) => number.to_string(),
            Val::Float(number) => number.to_string(),
            Val::Bool(flag) => flag.to_string(),
            Val::Bytes(_) | Val::List(_) => {
                return Err(refused(&format!("the setting \"{key}\" must be text, a number or a boolean")));
            }
        };
        pairs.push((key, text));
    }
    Ok(pairs)
}
