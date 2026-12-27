//! `vector2 remove NAME...`: refuses while the app's code imports the module or
//! another installed module needs it. Then it uninstalls the wheels and edits
//! the two files, last. The needs of a removed module stay: remove them
//! yourself if you do not want them.

use std::path::Path;

use super::env::{Env, dist_of, installed_names, is_dep_of};
use super::installer::{self, Tool};
use super::scan;
use crate::catalog;
use crate::edit::file;
use crate::edit::project::{self, DEPENDENCIES, DEV_USE, USE};

pub fn remove(env: &Env, names: &[String]) -> Result<(), String> {
    if names.is_empty() {
        return Err("name the module to remove, for example: vector2 remove csv".into());
    }
    for name in names {
        if catalog::installable(name).is_none() {
            return Err(format!("unknown module {name}. Run: vector2 list. Nothing was changed"));
        }
    }
    let in_use = env.in_use()?;
    let targets: Vec<String> = names
        .iter()
        .filter(|name| env.installed(name) || in_use.iter().any(|u| u == *name))
        .cloned()
        .collect();
    if targets.is_empty() {
        println!("{} not installed. Nothing was changed", names.join(", "));
        return Ok(());
    }
    for name in &targets {
        refuse_if_imported(env, name)?;
        refuse_if_needed(env, name, &targets, &in_use)?;
    }
    let py_text = file::read_optional(&env.pyproject())?;
    let cfg_text = file::read_optional(&env.config())?;
    let py_new = without(py_text.as_deref(), &targets, &DEPENDENCIES, |name, value| is_dep_of(value, name))?;
    let cfg_new = without(cfg_text.as_deref(), &targets, &USE, |name, value| value == name)?;
    let cfg_new = without(cfg_new.as_deref(), &targets, &DEV_USE, |name, value| value == name)?;
    let tool = installer::detect();
    let dists: Vec<String> = targets.iter().filter(|n| env.installed(n)).map(|n| dist_of(n)).collect();
    if !dists.is_empty() {
        println!("uninstalling with {}...", if tool == Tool::Uv { "uv" } else { "pip" });
        installer::uninstall(tool, env, &dists)
            .map_err(|error| format!("uninstall failed, nothing was changed.\n{error}"))?;
    }
    if py_new != py_text {
        write_or_delete(&env.pyproject(), py_new.as_deref())?;
    }
    if cfg_new != cfg_text {
        write_or_delete(&env.config(), cfg_new.as_deref()).map_err(|error| {
            format!(
                "{error}\nthe module was uninstalled, but vector.toml still lists it: run vector2 install {}",
                targets.join(" ")
            )
        })?;
    }
    for name in &targets {
        println!("removed {name}");
        let needs = needs_of(name);
        if !needs.is_empty() {
            println!("its needs stay: {}. Remove them with vector2 remove if you do not use them", needs.join(", "));
        }
    }
    Ok(())
}

/// The text with every target removed from one list. `None` means the file
/// must go (it was created by install and is empty now).
fn without(
    text: Option<&str>,
    targets: &[String],
    spot: &crate::edit::spot::Spot,
    same: impl Fn(&str, &str) -> bool,
) -> Result<Option<String>, String> {
    let Some(text) = text else {
        return Ok(None);
    };
    let mut now = text.to_string();
    for name in targets {
        now = match project::remove(&now, spot, &|value| same(name, value))? {
            Some(next) => next,
            None => return Ok(None),
        };
    }
    Ok(Some(now))
}

fn write_or_delete(path: &Path, after: Option<&str>) -> Result<(), String> {
    match after {
        Some(text) => file::write_atomic(path, text),
        None => file::delete(path),
    }
}

fn refuse_if_imported(env: &Env, name: &str) -> Result<(), String> {
    let found = scan::imports(&env.folder, name);
    if found.is_empty() {
        return Ok(());
    }
    Err(format!(
        "{name} is still imported by your code: {}. Remove those imports first. Nothing was changed",
        found.join(", ")
    ))
}

/// Another installed module that needs `name`, or a service only `name` gives.
fn refuse_if_needed(env: &Env, name: &str, targets: &[String], in_use: &[String]) -> Result<(), String> {
    let Some(module) = catalog::installable(name) else {
        return Ok(());
    };
    for other in installed_names(env) {
        let Some(other_name) = other.name else { continue };
        if other_name == name || targets.iter().any(|t| t == other_name) {
            continue;
        }
        for need in other.needs {
            if *need == module.id() {
                return Err(format!(
                    "{other_name} needs {name}. Remove {other_name} first. Nothing was changed"
                ));
            }
            let only_here = catalog::is_service(need)
                && module.gives.contains(need)
                && !gives_elsewhere(env, need, name, targets, in_use);
            if only_here {
                return Err(format!(
                    "{other_name} needs the service {need}, which only {name} gives. Nothing was changed"
                ));
            }
        }
    }
    Ok(())
}

/// Whether another module that stays installed or in use gives the service.
fn gives_elsewhere(env: &Env, service: &str, name: &str, targets: &[String], in_use: &[String]) -> bool {
    catalog::MODULES
        .iter()
        .filter_map(|m| m.name.map(|n| (n, m)))
        .filter(|(n, _)| *n != name && !targets.iter().any(|t| t == n))
        .filter(|(n, _)| env.installed(n) || in_use.iter().any(|u| u == n))
        .any(|(_, m)| m.gives.contains(&service))
}

fn needs_of(name: &str) -> Vec<&'static str> {
    catalog::installable(name)
        .map(|m| m.needs.iter().copied().filter(|n| !catalog::is_service(n)).collect())
        .unwrap_or_default()
}
