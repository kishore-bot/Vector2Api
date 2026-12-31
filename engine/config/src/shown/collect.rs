//! Every setting of one flavor with where its value comes from. It reads the files
//! as the start does (`Config::values`), without the app, the network or the key.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use serde_json::Value as Json;
use toml::{Table, Value as Toml};
use v2_core::StartupError;

use super::{hidden, places};
use crate::file::{Config, FILE, json};
use crate::settings::LimitSettings;

/// The sections whose settings and defaults the engine knows itself.
pub(super) const ENGINE: [&str; 10] =
    ["app", "server", "limits", "cors", "compression", "security", "pools", "imports", "pulse", "shape"];
/// The environment variable that wins over a setting.
const ENVIRONMENT: [(&str, &str); 1] = [("server.loop", "VECTOR_LOOP")];

/// A value of a file and the line that has it.
#[derive(Debug, Clone)]
pub(super) struct Written {
    pub value: Json,
    pub line: usize,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Setting {
    /// None: the app or a module has it, and neither is started here.
    pub default: Option<Json>,
    pub file: Option<Written>,
    pub flavor: Option<Written>,
    pub environment: Option<(&'static str, String)>,
    /// `secrets.toml` has it for this flavor.
    pub vault: bool,
    /// What the files give after the flavor, and whether the flavor gave it.
    merged: Option<(Json, bool)>,
}

impl Setting {
    /// The value in use and where it comes from. The value is None for a secret.
    pub fn value(&self) -> (Option<Json>, String) {
        if let Some((name, value)) = &self.environment {
            return (Some(Json::String(value.clone())), format!("environment variable {name}"));
        }
        if self.vault {
            return (None, "vault (secrets.toml)".into());
        }
        if let Some((value, changed)) = &self.merged {
            let written = if *changed { &self.flavor } else { &self.file };
            let line = written.as_ref().map_or(0, |one| one.line);
            let place = match changed {
                true => format!("flavor, {FILE} line {line}"),
                false => format!("{FILE} line {line}"),
            };
            return (Some(value.clone()), place);
        }
        // In the file and not in use: the flavor gave the whole table again.
        if self.file.is_some() {
            return (Some(Json::Null), "not set: the flavor replaces the table that holds it".into());
        }
        match &self.default {
            Some(value) => (Some(value.clone()), "default".into()),
            None => (Some(Json::Null), "not in the files".into()),
        }
    }
}

/// By section, then by the name inside it.
pub(super) type Settings = BTreeMap<(String, String), Setting>;

/// The engine's own sections with their defaults, asked from the readers that the
/// start uses, over a file without values.
fn defaults(flavor: &str) -> Result<Vec<(String, String, Json)>, StartupError> {
    let mut config = Config::of_text("[compression]\n", flavor)?;
    config.app()?;
    config.server()?;
    config.limits(LimitSettings::default())?;
    config.cors()?;
    config.compression()?;
    config.security()?;
    config.pulse()?;
    config.shape()?;
    let mut found = Vec::new();
    for (section, ty) in &config.used {
        for field in ty.fields() {
            let value = field.default.as_deref().and_then(|raw| serde_json::from_slice(raw).ok());
            found.push((section.clone(), field.name.to_string(), value.unwrap_or(Json::Null)));
        }
    }
    Ok(found)
}

/// Every value of a table by its dotted name.
fn leaves(table: &Table, prefix: &str, found: &mut Vec<(String, Json)>) {
    for (key, value) in table {
        let name = match prefix {
            "" => key.clone(),
            _ => format!("{prefix}.{key}"),
        };
        match value {
            Toml::Table(inner) if !inner.is_empty() => leaves(inner, &name, found),
            // Not a finite number: the start refuses it, and it is shown as text.
            other => {
                let value = json(other.clone()).unwrap_or_else(|| Json::String(other.to_string()));
                found.push((name, value));
            }
        }
    }
}

fn written(table: Option<&Toml>, prefix: &str, lines: &HashMap<String, usize>) -> Vec<(String, Written)> {
    let mut found = Vec::new();
    if let Some(table) = table.and_then(Toml::as_table) {
        leaves(table, "", &mut found);
    }
    found
        .into_iter()
        .map(|(name, value)| {
            let line = lines.get(&format!("{prefix}.{name}")).copied().unwrap_or(0);
            (name, Written { value, line })
        })
        .collect()
}

/// Every secret of the files, of every flavor, is kept out of the messages.
pub(super) fn register_secrets(config: &Config) {
    for table in [&config.base, &config.all_changes] {
        let mut found = Vec::new();
        leaves(table, "", &mut found);
        for (name, value) in found {
            hidden::register(&name, &value);
        }
    }
}

pub(super) fn settings(folder: &Path, flavor: &str) -> Result<Settings, StartupError> {
    let config = Config::open(folder, flavor, true)?;
    register_secrets(&config);
    // Read once more for the lines only; a missing file has none.
    let lines = places::lines(&std::fs::read_to_string(folder.join(FILE)).unwrap_or_default());
    let mut all = Settings::new();
    for (section, key, value) in defaults(flavor)? {
        all.entry((section, key)).or_default().default = Some(value);
    }
    let changes = config.all_changes.get(flavor).and_then(Toml::as_table);
    let mut sections: Vec<&String> = config.base.keys().collect();
    sections.extend(changes.into_iter().flat_map(Table::keys));
    sections.sort();
    sections.dedup();
    for section in sections {
        for (key, one) in written(config.base.get(section), section, &lines) {
            all.entry((section.clone(), key)).or_default().file = Some(one);
        }
        let changed = changes.and_then(|changes| changes.get(section));
        for (key, one) in written(changed, &format!("flavors.{flavor}.{section}"), &lines) {
            all.entry((section.clone(), key)).or_default().flavor = Some(one);
        }
        let Some(values) = config.values(section) else {
            continue;
        };
        let mut merged = Vec::new();
        leaves(&values, "", &mut merged);
        for (key, value) in merged {
            // A flavor replaces a whole value of the section, also a sub-table.
            let top = key.split('.').next().unwrap_or(&key);
            let from_flavor = config.changes(section).is_some_and(|table| table.contains_key(top));
            all.entry((section.clone(), key)).or_default().merged = Some((value, from_flavor));
        }
    }
    for name in config.vault.iter().flat_map(crate::Vault::names) {
        if let Some((section, key)) = name.split_once('.') {
            all.entry((section.into(), key.into())).or_default().vault = true;
        }
    }
    for (path, variable) in ENVIRONMENT {
        let value = std::env::var(variable).ok().filter(|value| !value.is_empty());
        if let (Some(value), Some((section, key))) = (value, path.split_once('.')) {
            all.entry((section.into(), key.into())).or_default().environment = Some((variable, value));
        }
    }
    Ok(all)
}
