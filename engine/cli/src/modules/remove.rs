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
use crate::edit::requirements;
use crate::edit::project::{self, DEPENDENCIES, DEV_USE, RELEASE_USE, UAT_USE, USE};

pub fn remove(env: &Env, names: &[String]) -> Result<(), String> {
    if names.is_empty() {
        return Err("name the module to remove, for example: vector2 remove csv".into());
    }
    // Also one that this engine has no more.
    let known = env.modules();
    for name in names {
        if catalog::installable(name).is_none() && !known.iter().any(|(one, _)| one == name) {
            return Err(format!("unknown module {name}. Run: vector2 list. Nothing was changed"));
        }
    }
    let in_use = env.in_use()?;
    let cfg_text = file::read_optional(&env.config())?;
    let lists = cfg_text.as_deref().map(project::module_lists).transpose()?.unwrap_or_default();
    let listed = |name: &String| lists.iter().any(|(_, all)| all.contains(name));
    let targets: Vec<String> = names
        .iter()
        .filter(|name| env.installed(name) || listed(name))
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
    let py_new = without(py_text.as_deref(), &targets, &DEPENDENCIES, |name, value| is_dep_of(value, name))?;
    // It may stand in a group such as `dev` or in another list too.
    let dists: Vec<String> = targets.iter().map(|name| dist_of(name)).collect();
    let py_new = py_new.map(|text| requirements::take_out(&text, &dists)).transpose()?;
    let cfg_new = without(cfg_text.as_deref(), &targets, &USE, |name, value| value == name)?;
    let mut cfg_new = cfg_new;
    // A flavor with a list of its own would still ask for what is gone.
    for spot in [&DEV_USE, &UAT_USE, &RELEASE_USE] {
        cfg_new = without(cfg_new.as_deref(), &targets, spot, |name, value| value == name)?;
    }
    let left = cfg_new.as_deref().map(project::module_lists).transpose()?.unwrap_or_default();
    if let Some((table, _)) = left.iter().find(|(_, all)| targets.iter().any(|name| all.contains(name))) {
        return Err(format!(
            "[{table}] use is written in a way that vector2 cannot change. Take {} out by hand, then run this \
             again. Nothing was changed",
            targets.join(", ")
        ));
    }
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

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::remove;
    use crate::modules::Env;

    /// `vector2 new` writes testing and pulse into the group `dev`.
    #[test]
    fn a_removed_module_leaves_every_list_of_pyproject() {
        let folder = tempfile::tempdir().expect("a folder");
        let kept = "[project]\r\ndependencies = [\r\n    \"vector2api==2.0.0\",\r\n]\r\n\r\n[dependency-groups]\r\ndev = [\r\n    \"pytest==9\",\r\n";
        let lines = "    \"vector2api-csv @ https://x.org/vector2api_csv-2.0.0-a.whl ; sys_platform == 'linux'\",\r\n    \"vector2api_csv==2.0.0\",\r\n";
        fs::write(folder.path().join("pyproject.toml"), format!("{kept}{lines}]\r\n")).expect("written");
        fs::write(folder.path().join("vector.toml"), "[modules]\nuse = [\"db\", \"csv\"]\n").expect("written");
        let env = Env {
            python: String::new(),
            version: (3, 15),
            folder: folder.path().to_path_buf(),
            package: folder.path().join("no-package"),
        };
        remove(&env, &["csv".to_owned()]).expect("removed");
        assert_eq!(fs::read_to_string(folder.path().join("pyproject.toml")).expect("there"), format!("{kept}]\r\n"));
    }

    #[test]
    fn a_removed_module_leaves_the_lists_of_every_flavor() {
        for config in [
            "[modules]\nuse = [\"csv\", \"db\"]\n[flavors.uat.modules]\nuse = [\"csv\"]\n\
             [flavors.release.modules]\nuse = [\"db\", \"csv\"]\n",
            // Listed by a flavor only.
            "[modules]\nuse = [\"db\"]\n[flavors.release.modules]\nuse = [\"db\", \"csv\"]\n",
        ] {
            let folder = tempfile::tempdir().expect("a folder");
            fs::write(folder.path().join("vector.toml"), config).expect("written");
            let env = Env {
                python: PathBuf::from("/no/such/python").display().to_string(),
                version: (3, 15),
                folder: folder.path().to_path_buf(),
                package: folder.path().join("no-package"),
            };
            remove(&env, &["csv".to_owned()]).expect("removed");
            let after = fs::read_to_string(folder.path().join("vector.toml")).expect("there");
            assert!(!after.contains("csv") && after.contains("db"), "{after}");
        }
    }
}
