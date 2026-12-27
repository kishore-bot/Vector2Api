//! The module entry: the settings the engine gives, the check at startup, the driver
//! of one entry, and the `db` command. `export_db!` in `lib.rs` turns this into the
//! module that the SDK loads.

use std::path::PathBuf;

use v2_db::backend::CommandError;
use v2_db::model::Catalog;
use v2_sdk::{Args, Error, Settings};

use crate::driver::MyDriver;
use crate::settings::Settings as MySettings;

/// Every `[db]` and `[db.NAME]` entry, as the engine passes them: the name, and the
/// pairs of text (`""` is `[db]`). Also the folder of the app and the flavor.
pub struct MySqlSettings {
    entries: Vec<(String, Vec<(String, String)>)>,
    folder: PathBuf,
    flavor: String,
}

impl Settings for MySqlSettings {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        let folder = PathBuf::from(args.folder()?);
        let flavor = args.flavor()?.to_owned();
        let mut entries: Vec<(String, Vec<(String, String)>)> = Vec::new();
        for (name, inner) in args.entries()? {
            if entries.iter().any(|(seen, _)| seen == name) {
                return Err(Error::refused(
                    "bad_settings",
                    format!("[db.{name}] is written twice; keep one"),
                ));
            }
            entries.push((name.to_owned(), pairs_of(&inner)?));
        }
        // Every entry is read here, so a wrong one is refused before the server starts.
        for (name, pairs) in &entries {
            MySettings::parse(name, pairs, &folder, &flavor).map_err(|text| refused(&text))?;
        }
        Ok(Self { entries, folder, flavor })
    }
}

impl MySqlSettings {
    /// One entry, read with the folder and the flavor of the app.
    pub(crate) fn entry(&self, name: &str) -> Option<Result<MySettings, String>> {
        self.pairs(name)
            .map(|pairs| MySettings::parse(name, pairs, &self.folder, &self.flavor))
    }

    /// The pairs of one entry, `""` for `[db]`.
    pub(crate) fn pairs(&self, entry: &str) -> Option<&[(String, String)]> {
        self.entries
            .iter()
            .find(|(name, _)| name == entry)
            .map(|(_, pairs)| pairs.as_slice())
    }
}

/// The module backend: what `export_db!` needs.
pub struct MySqlBackend;

impl v2_db::Backend for MySqlBackend {
    type Settings = MySqlSettings;
    type Driver = MyDriver;
    const NAME: &'static str = "mysql";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");

    fn check(settings: &MySqlSettings) -> Result<(), Error> {
        for (name, pairs) in &settings.entries {
            MySettings::parse(name, pairs, &settings.folder, &settings.flavor).map_err(|text| refused(&text))?;
        }
        Ok(())
    }

    async fn command(
        settings: &MySqlSettings,
        entry: &str,
        catalog: &Catalog,
        folder: &str,
        words: Vec<String>,
        flavor: &str,
    ) -> Result<(i64, String), CommandError> {
        // The entry is read with the folder and the flavor of the settings.
        crate::command::run(settings, entry, catalog, folder, words, flavor).await
    }

    fn encryption_keys(settings: &MySqlSettings, entry: &str) -> Option<(String, Option<String>)> {
        v2_db::seal::from_pairs(settings.pairs(entry)?)
    }

    fn cache_bytes(settings: &MySqlSettings, entry: &str) -> Option<String> {
        v2_db::cache::setting(settings.pairs(entry)?)
    }

    fn open(settings: &MySqlSettings, entry: &str) -> Result<MyDriver, Error> {
        let Some(pairs) = settings.pairs(entry) else {
            return Err(Error::failed(
                "unknown_entry",
                format!("no database entry named \"{entry}\" in the settings"),
            ));
        };
        MyDriver::open(entry, pairs, &settings.folder, &settings.flavor).map_err(|text| refused(&text))
    }
}

/// A setting is wrong: the message says what to change, and it may be shown.
fn refused(text: &str) -> Error {
    Error::refused("bad_settings", text)
}

/// The pairs `[key, value]` of one entry. Text, numbers and booleans become text;
/// a null is left out (the default applies); a list or bytes is refused.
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
