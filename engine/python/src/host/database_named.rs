//! Whether each module that works with a database finds one in `vector.toml`.

use pyo3::prelude::*;
use v2_config::EntryKind;
use v2_loader::{Loaded, Section, Value};

use crate::errors::stop;

/// A module that works with a database finds it by an entry. Said here, so that
/// `vector2 check` knows it before the start fails.
pub(super) fn databases_named(
    loaded: &[Loaded],
    names: &[String],
    sections: &[(String, Section)],
    entries: &[EntryKind],
) -> PyResult<()> {
    for (module, (name, section)) in loaded.iter().zip(sections) {
        for used in module.manifest.uses.iter().filter(|one| !one.optional && one.service.starts_with("db.")) {
            let Some(key) = &used.entry else { continue };
            let wanted = match section.get(key) {
                None => "",
                Some(Value::Text(text)) => text.as_str(),
                Some(_) => continue,
            };
            let givers: Vec<&str> = loaded
                .iter()
                .zip(names)
                .filter(|(one, _)| one.manifest.gives.contains(&used.service))
                .map(|(_, name)| name.as_str())
                .collect();
            let there = entries.iter().any(|one| one.entry == wanted && givers.contains(&one.kind.as_str()));
            if let Some(kind) = givers.first().filter(|_| !there && wanted.is_empty()) {
                let more = if *kind == "sqlite" { " and name = \"app.db\"" } else { "" };
                stop!("the module {name} needs a database, and vector.toml names none. Add [db] with kind = \"{kind}\"{more}.");
            }
        }
    }
    Ok(())
}
