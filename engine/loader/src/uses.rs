//! `uses` in module.toml: the services of other modules that a module asks. All of
//! them are settled before a module opens, so a missing one and a circle are
//! startup errors, and a module looks nothing up by name.
//!
//! ```toml
//! uses = ["ai.embed/1", "db.changes/1?", { service = "db.run/1", entry = "database" }]
//! ```
//! `?` says that the service may be missing. `entry` names the setting of the
//! module whose value picks the entry (`database = "logs"`); without the setting
//! the entry is "".

use toml::Value;

use crate::doors;
use crate::error::LoadError;
use crate::library::Loaded;
use crate::registry::Registry;
use crate::settings::{self, Section};

/// One service that a module uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UseSpec {
    pub service: String,
    /// The setting of the module that names the entry.
    pub entry: Option<String>,
    /// The module opens also when no module gives the service.
    pub optional: bool,
}

/// Reads `uses`: texts, or tables with `service` and `entry`.
pub(crate) fn parse(value: Option<&Value>, place: &str) -> Result<Vec<UseSpec>, LoadError> {
    let fail = |message: &str| LoadError::Manifest {
        place: place.into(),
        message: format!("{message} Write uses = [\"db.run/1\"] or [{{ service = \"db.run/1\", entry = \"database\" }}]."),
    };
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let items = value.as_array().ok_or_else(|| fail("uses must be a list."))?;
    items
        .iter()
        .map(|item| {
            let (service, entry) = match item {
                Value::String(service) => (service.as_str(), None),
                Value::Table(table) => {
                    if table.keys().any(|key| key != "service" && key != "entry") {
                        return Err(fail("a use has only service and entry."));
                    }
                    let service = table.get("service").and_then(Value::as_str);
                    let entry = match table.get("entry") {
                        None => None,
                        Some(entry) => Some(entry.as_str().ok_or_else(|| fail("entry must be a text."))?),
                    };
                    (service.ok_or_else(|| fail("a use needs a service."))?, entry)
                }
                _ => return Err(fail("a use is a text or a table.")),
            };
            let (service, optional) = match service.strip_suffix('?') {
                Some(service) => (service, true),
                None => (service, false),
            };
            if !service.contains('/') {
                return Err(fail("a use names a service with its version."));
            }
            Ok(UseSpec { service: service.into(), entry: entry.map(str::to_owned), optional })
        })
        .collect()
}

/// What the `uses` of all modules settle to.
pub(crate) struct Resolved {
    /// For each module, the number of each use; `None` for one that is missing.
    pub targets: Vec<Vec<Option<u32>>>,
    /// For each module, the modules that must open before it.
    pub after: Vec<Vec<usize>>,
}

/// Finds the module for each use, among all modules in use but the one that asks.
pub(crate) fn resolve(
    modules: &[Loaded],
    sections: &[(String, Section)],
    registry: &Registry,
) -> Result<Resolved, LoadError> {
    // The place of each provider in `modules`: those with a library, in order.
    let providers: Vec<usize> = (0..modules.len()).filter(|&at| modules[at].module.is_some()).collect();
    let mut targets = vec![Vec::new(); modules.len()];
    let mut after = vec![Vec::new(); modules.len()];
    for (at, module) in modules.iter().enumerate() {
        if module.module.is_none() {
            continue;
        }
        let name = &module.manifest.name;
        let section = sections.iter().find(|(section, _)| section == name).map(|(_, section)| section);
        for used in &module.manifest.uses {
            let missing = || LoadError::Uses { name: name.clone(), service: used.service.clone() };
            if let Some(number) = doors::number_of(&used.service) {
                targets[at].push(Some(number));
                continue;
            }
            let others = |provider: usize| providers[provider] != at;
            let given = registry
                .targets
                .iter()
                .any(|target| target.name == used.service && others(target.provider));
            if !given {
                if !used.optional {
                    return Err(missing());
                }
                targets[at].push(None);
                continue;
            }
            let entry = entry_of(used, section).ok_or_else(|| LoadError::Refused {
                name: name.clone(),
                message: format!(
                    "the setting {} names the entry for {}, so it must be a text",
                    used.entry.as_deref().unwrap_or_default(),
                    used.service
                ),
            })?;
            let found = registry
                .pick(&used.service, entry, others)
                .map_err(|message| LoadError::Refused { name: name.clone(), message })?
                .ok_or_else(missing)?;
            after[at].push(providers[registry.targets[found].provider]);
            targets[at].push(Some(registry.number_of(found)));
        }
    }
    Ok(Resolved { targets, after })
}

/// The entry that the settings of the module name for this use.
fn entry_of<'a>(used: &UseSpec, section: Option<&'a Section>) -> Option<&'a str> {
    let Some(key) = &used.entry else {
        return Some("");
    };
    match section.and_then(|section| section.get(key)) {
        None => Some(""),
        Some(settings::Value::Text(entry)) => Some(entry),
        Some(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{UseSpec, parse};
    use crate::error::LoadError;

    fn read(text: &str) -> Result<Vec<UseSpec>, LoadError> {
        let table: toml::Table = text.parse().expect("toml");
        parse(table.get("uses"), "module.toml")
    }

    #[test]
    fn reads_names_optional_ones_and_entries() {
        let found = read("uses = [\"ai.embed/1\", \"db.changes/1?\", { service = \"db.run/1\", entry = \"database\" }]")
            .expect("valid");
        assert_eq!(found[0], UseSpec { service: "ai.embed/1".into(), entry: None, optional: false });
        assert!(found[1].optional);
        assert_eq!(found[1].service, "db.changes/1");
        assert_eq!(found[2].entry.as_deref(), Some("database"));
        assert_eq!(read("").expect("none"), []);
    }

    #[test]
    fn refuses_what_is_no_use() {
        for text in [
            "uses = \"a/1\"",
            "uses = [1]",
            "uses = [\"db\"]",
            "uses = [{ entry = \"x\" }]",
            "uses = [{ service = \"a/1\", other = 1 }]",
            "uses = [{ service = \"a/1\", entry = 1 }]",
        ] {
            assert!(read(text).is_err(), "{text}");
        }
    }
}
