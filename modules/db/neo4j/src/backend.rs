//! The module entry: the settings the engine gives, the check at startup, the
//! driver of one entry, and the `db` command. `export_db!` in `lib.rs` makes the
//! module.

use std::path::PathBuf;

use v2_db::backend::CommandError;
use v2_db::model::Catalog;
use v2_sdk::{Args, Error, Settings, Val};

use crate::server::driver::NeoDriver;
use crate::server::settings::Settings as NeoSettings;

/// Every `[db]` and `[db.NAME]` entry as the engine passes them, and the folder of
/// the app. A relative `ca` starts in that folder.
pub struct Neo4jSettings {
    entries: Vec<(String, Vec<(String, String)>)>,
    folder: PathBuf,
}

impl Settings for Neo4jSettings {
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

impl Neo4jSettings {
    /// Every entry is read, so a wrong one is refused before the engine starts.
    fn check(&self) -> Result<(), Error> {
        for (name, pairs) in &self.entries {
            NeoSettings::parse(name, pairs, &self.folder).map_err(|text| refused(&text))?;
        }
        Ok(())
    }

    /// The pairs of one entry, `""` for `[db]`.
    pub(crate) fn pairs(&self, entry: &str) -> Option<&[(String, String)]> {
        self.entries.iter().find(|(name, _)| name == entry).map(|(_, pairs)| pairs.as_slice())
    }

    pub(crate) fn entry(&self, entry: &str) -> Result<NeoSettings, Error> {
        let Some((_, pairs)) = self.entries.iter().find(|(name, _)| name == entry) else {
            return Err(Error::failed(
                "unknown_entry",
                format!("no database entry named \"{entry}\" in the settings"),
            ));
        };
        NeoSettings::parse(entry, pairs, &self.folder).map_err(|text| refused(&text))
    }
}

/// The module backend: what `export_db!` needs.
pub struct Neo4jBackend;

impl v2_db::Backend for Neo4jBackend {
    type Settings = Neo4jSettings;
    type Driver = NeoDriver;
    const NAME: &'static str = "neo4j";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    // A second claim of a key does not wait here, and this was not proven.
    const ONCE: bool = false;

    fn check(settings: &Neo4jSettings) -> Result<(), Error> {
        settings.check()
    }

    fn encryption_keys(settings: &Neo4jSettings, entry: &str) -> Option<(String, Option<String>)> {
        v2_db::seal::from_pairs(settings.pairs(entry)?)
    }

    fn cache_bytes(settings: &Neo4jSettings, entry: &str) -> Option<String> {
        v2_db::cache::setting(settings.pairs(entry)?)
    }

    fn open(settings: &Neo4jSettings, entry: &str) -> Result<NeoDriver, Error> {
        NeoDriver::new(&settings.entry(entry)?).map_err(|text| refused(&text))
    }

    async fn command(
        settings: &Neo4jSettings,
        entry: &str,
        catalog: &Catalog,
        folder: &str,
        words: Vec<String>,
        flavor: &str,
    ) -> Result<(i64, String), CommandError> {
        crate::migrate::run(settings, entry, catalog, folder, words, flavor).await
    }
}

/// A setting is wrong: the message says what to change, and it may be shown.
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
        let (Some(value), Some(Val::Text(key)), true) = (pair.pop(), pair.pop(), pair.is_empty()) else {
            return Err(refused("each setting must be a [key, value] pair"));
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
