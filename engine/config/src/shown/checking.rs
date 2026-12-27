//! `vector2 config check`: the rules of the engine for each flavor, without the app.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::json;
use toml::Value as Toml;
use v2_core::StartupError;

use super::collect::{ENGINE, register_secrets};
use crate::file::{Config, FILE};
use crate::redact;
use crate::rules::{self, CONFIG_INVALID, Finding};
use crate::settings::LimitSettings;

/// Reads every engine section as the start does, then asks the rules.
fn one(folder: &Path, flavor: &str) -> Result<Vec<Finding>, StartupError> {
    let mut config = Config::open(folder, flavor, true)?;
    register_secrets(&config);
    config.app()?;
    config.limits(LimitSettings::default())?;
    config.compression()?;
    config.security()?;
    config.pulse()?;
    config.shape()?;
    config.services()?;
    config.module_names()?;
    // The server, CORS and the vault are read by the rules themselves.
    rules::check(&mut config)
}

/// The sections that only the app or a module can judge.
fn not_checked(folder: &Path, flavors: &[String]) -> Vec<String> {
    let mut found = BTreeSet::new();
    for flavor in flavors {
        let Ok(config) = Config::open(folder, flavor, true) else {
            continue;
        };
        let changes = config.all_changes.get(flavor).and_then(Toml::as_table);
        for name in config.base.keys().chain(changes.into_iter().flat_map(|table| table.keys())) {
            if !ENGINE.contains(&name.as_str()) && name != "services" && name != crate::MODULES_SECTION {
                found.insert(name.clone());
            }
        }
    }
    found.into_iter().collect()
}

/// The text to print, and whether a rule is broken.
pub(super) fn check(folder: &Path, flavor: Option<&str>, as_json: bool) -> (String, bool) {
    // All: those that the files name, and dev.
    let flavors = match flavor {
        Some(flavor) => vec![flavor.to_owned()],
        None => Config::open(folder, "dev", true).map_or_else(|_| vec!["dev".into()], |config| config.flavors()),
    };
    let mut findings = Vec::new();
    for flavor in &flavors {
        match one(folder, flavor) {
            Ok(found) => findings.extend(found),
            Err(error) => findings.push(Finding {
                flavor: flavor.clone(),
                rule: CONFIG_INVALID.name,
                refused: true,
                setting: FILE.into(),
                place: FILE.into(),
                message: error.to_string(),
            }),
        }
    }
    for finding in &mut findings {
        finding.message = redact::redact(&finding.message).into_owned();
    }
    let failed = findings.iter().any(|finding| finding.refused);
    let skipped = not_checked(folder, &flavors);
    if as_json {
        let list: Vec<_> = findings
            .iter()
            .map(|one| {
                json!({
                    "flavor": one.flavor, "rule": one.rule, "level": if one.refused { "error" } else { "warning" },
                    "setting": one.setting, "place": one.place, "message": one.message,
                })
            })
            .collect();
        let text = json!({ "checked": flavors, "findings": list, "not_checked": skipped }).to_string();
        return (text, failed);
    }
    let mut lines: Vec<String> = findings.iter().map(ToString::to_string).collect();
    if findings.is_empty() {
        lines.push(format!("ok: no problem in the settings of {}", flavors.join(", ")));
    }
    if !skipped.is_empty() {
        lines.push(format!(
            "not checked here, only the app or a module knows them: [{}]. Run `vector2 check`",
            skipped.join("], [")
        ));
    }
    (lines.join("\n"), failed)
}
