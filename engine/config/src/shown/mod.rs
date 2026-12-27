//! `vector2 config show|explain|diff|check`: what each setting is for a flavor and
//! where it comes from. Nothing of the app is started, nothing is asked over the
//! network, and no secret is printed.

mod checking;
mod collect;
mod hidden;
mod places;

#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::Value as Json;

use crate::redact::{self, REDACTED};
use collect::{ENGINE, Setting, Settings, Written, settings};
use hidden::shown;

/// One action of `vector2 config`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigAction {
    Show { flavor: String },
    Explain { key: String, flavor: String },
    Diff { first: String, second: String },
    Check { flavor: Option<String>, json: bool },
}

/// Runs one action in `folder`. Gives the text and whether the exit code is 1, or
/// the message for `error: ...`.
pub fn run(action: &ConfigAction, folder: &Path) -> Result<(String, bool), String> {
    let failed = |error: v2_core::StartupError| redact::redact(&error.to_string()).into_owned();
    let text = match action {
        ConfigAction::Show { flavor } => show(&settings(folder, flavor).map_err(failed)?, flavor),
        ConfigAction::Explain { key, flavor } => explain(&settings(folder, flavor).map_err(failed)?, key, flavor)?,
        ConfigAction::Diff { first, second } => {
            let one = settings(folder, first).map_err(failed)?;
            let other = settings(folder, second).map_err(failed)?;
            diff(&one, &other, first, second)
        }
        ConfigAction::Check { flavor, json } => return Ok(checking::check(folder, flavor.as_deref(), *json)),
    };
    Ok((text, false))
}

fn value_text(path: &str, setting: &Setting) -> (String, String) {
    let (value, source) = setting.value();
    let text = value.map_or_else(|| REDACTED.into(), |value| shown(path, &value));
    (text, source)
}

/// What is said above a section.
fn note(section: &str) -> &'static str {
    match section {
        "limits" => "  (App(limits=...) in the code can change a default; the app is not started here)",
        "security" => "  (hsts_seconds not set: none in dev, one year in uat and release)",
        _ if ENGINE.contains(&section) => "",
        _ => "  (of the app or a module: only what the files say, their defaults are not known here)",
    }
}

fn show(all: &Settings, flavor: &str) -> String {
    let mut lines = vec![format!("flavor {flavor}")];
    let mut current = "";
    for ((section, key), setting) in all {
        if section != current {
            current = section;
            lines.push(format!("\n[{section}]{}", note(section)));
        }
        let (value, source) = value_text(&format!("{section}.{key}"), setting);
        lines.push(format!("  {key} = {value}  ({source})"));
    }
    lines.join("\n")
}

fn explain(all: &Settings, key: &str, flavor: &str) -> Result<String, String> {
    let Some((section, name)) = key.split_once('.').filter(|(section, name)| !section.is_empty() && !name.is_empty())
    else {
        return Err("write the setting as section.key, for example: server.port".into());
    };
    let Some(setting) = all.get(&(section.to_owned(), name.to_owned())) else {
        return Err(format!(
            "there is no setting {key} in the files or the engine's sections. See them with `vector2 config show \
             --flavor {flavor}`"
        ));
    };
    let (value, source) = value_text(key, setting);
    let written = |one: &Option<Written>| {
        one.as_ref().map_or_else(
            || "not set".into(),
            |one| format!("{}  (vector.toml line {})", shown(key, &one.value), one.line),
        )
    };
    let default = setting.default.as_ref().map_or_else(
        || "not known here: the app or its module has it, and neither is started".into(),
        |value| shown(key, value),
    );
    let environment = setting.environment.as_ref().map_or_else(
        || "no environment variable changes this setting now".into(),
        |(variable, value)| format!("{variable} = {}", shown(key, &Json::String(value.clone()))),
    );
    let vault = if setting.vault { "set for this flavor, the value is never shown" } else { "not set" };
    Ok(format!(
        "{key} = {value}  (from {source}, flavor {flavor})\n  default:  {default}\n  file:     {}\n  flavor:   {}\n  \
         env:      {environment}\n  vault:    {vault}",
        written(&setting.file),
        written(&setting.flavor),
    ))
}

/// The settings whose value differs. Two secrets are never compared by their text.
fn diff(one: &Settings, other: &Settings, first: &str, second: &str) -> String {
    let keys: BTreeSet<_> = one.keys().chain(other.keys()).collect();
    let none = Setting::default();
    let mut lines = Vec::new();
    for key in keys {
        let (left, right) = (one.get(key).unwrap_or(&none), other.get(key).unwrap_or(&none));
        let path = format!("{}.{}", key.0, key.1);
        let (before, after) = (left.value().0, right.value().0);
        if left.vault && right.vault {
            lines.push(format!("{path}: each flavor has its own secret, the values are not compared"));
            continue;
        }
        if left.vault == right.vault && same(before.as_ref(), after.as_ref()) {
            continue;
        }
        let (left, right) = (value_text(&path, left).0, value_text(&path, right).0);
        if left == REDACTED && right == REDACTED {
            lines.push(format!("{path}: differs (both hidden)"));
        } else {
            lines.push(format!("{path}: {left} -> {right}"));
        }
    }
    if lines.is_empty() {
        return format!("{first} and {second} have the same settings");
    }
    format!("{first} -> {second}\n{}", lines.join("\n"))
}

/// `10` and `10.0` are the same setting.
fn same(one: Option<&Json>, other: Option<&Json>) -> bool {
    match (one, other) {
        (Some(Json::Number(a)), Some(Json::Number(b))) => a.as_f64() == b.as_f64(),
        _ => one == other,
    }
}
