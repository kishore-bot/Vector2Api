//! The module entry: the settings the engine gives, the check at startup, the driver
//! of one entry, and the `db` command. `export_db!` in `lib.rs` makes the module.

use std::path::{Path, PathBuf};

use v2_db::backend::CommandError;
use v2_db::model::Catalog;
use v2_sdk::{Args, Error, Settings, Val};

use crate::driver::SqliteDriver;
use crate::settings::Config;

/// Every `[db]` and `[db.NAME]` entry as the engine passes them, and the folder of
/// the app. Relative file names start in that folder.
pub struct SqliteSettings {
    entries: Vec<(String, Vec<(String, String)>)>,
    folder: PathBuf,
}

impl Settings for SqliteSettings {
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
        settings.check()?;
        Ok(settings)
    }
}

impl SqliteSettings {
    /// The `[db]` entry of an app in `folder`, without the engine.
    #[cfg(test)]
    pub(crate) fn for_test(pairs: Vec<(String, String)>, folder: PathBuf) -> Self {
        Self { entries: vec![(String::new(), pairs)], folder }
    }

    /// Every entry is read, so a wrong one is refused before the engine starts.
    fn check(&self) -> Result<(), Error> {
        for (name, pairs) in &self.entries {
            Config::parse(name, pairs, &self.folder).map_err(|text| refused(&text))?;
        }
        Ok(())
    }

    /// The pairs of one entry, `""` for `[db]`.
    pub(crate) fn pairs(&self, entry: &str) -> Option<&[(String, String)]> {
        self.entries
            .iter()
            .find(|(name, _)| name == entry)
            .map(|(_, pairs)| pairs.as_slice())
    }

    pub(crate) fn folder(&self) -> &Path {
        &self.folder
    }
}

/// The module backend: what `export_db!` needs.
pub struct SqliteBackend;

impl v2_db::Backend for SqliteBackend {
    type Settings = SqliteSettings;
    type Driver = SqliteDriver;
    const NAME: &'static str = "sqlite";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");

    fn check(settings: &SqliteSettings) -> Result<(), Error> {
        settings.check()
    }

    fn encryption_keys(settings: &SqliteSettings, entry: &str) -> Option<(String, Option<String>)> {
        v2_db::seal::from_pairs(settings.pairs(entry)?)
    }

    fn cache_bytes(settings: &SqliteSettings, entry: &str) -> Option<String> {
        v2_db::cache::setting(settings.pairs(entry)?)
    }

    fn open(settings: &SqliteSettings, entry: &str) -> Result<SqliteDriver, Error> {
        let Some(pairs) = settings.pairs(entry) else {
            return Err(Error::failed(
                "unknown_entry",
                format!("no database entry named \"{entry}\" in the settings"),
            ));
        };
        let config = Config::parse(entry, pairs, settings.folder()).map_err(|text| refused(&text))?;
        Ok(SqliteDriver::new(&config))
    }

    async fn command(
        settings: &SqliteSettings,
        entry: &str,
        catalog: &Catalog,
        folder: &str,
        words: Vec<String>,
        flavor: &str,
    ) -> Result<(i64, String), CommandError> {
        crate::command::run(settings, entry, catalog, folder, words, flavor).await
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
