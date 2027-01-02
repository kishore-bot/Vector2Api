//! Every module that is installed or in `[modules] use`: its library is loaded,
//! which checks the contract. Nothing is opened.

use std::collections::BTreeSet;

use super::Facts;
use super::report::Report;
use super::system::engine_version;
use crate::catalog;
use crate::modules::{Env, dist_of};

pub(super) fn check(report: &mut Report, facts: &Facts, folder: &std::path::Path, used: &[String]) {
    let env = Env { python: String::new(), version: facts.python, folder: folder.to_path_buf(), package: facts.package.clone() };
    // A module that one in use needs by name is in use too, as at the start.
    let mut used: Vec<String> = used.to_vec();
    let mut at = 0;
    while at < used.len() {
        if let Ok(manifest) = v2_loader::read_manifest(&facts.package.join(&used[at])) {
            for need in manifest.needs {
                if !need.contains('/') && !used.contains(&need) {
                    used.push(need);
                }
            }
        }
        at += 1;
    }
    let mut names: BTreeSet<&str> = used.iter().map(String::as_str).collect();
    names.extend(catalog::MODULES.iter().filter_map(|m| m.name).filter(|name| env.installed(name)));
    let engine = engine_version(&facts.package);
    let mut sound = 0;
    for name in names {
        let check = format!("module {name}");
        let in_use = used.iter().any(|one| one == name);
        if let Err(error) = v2_loader::load(&facts.package, name) {
            // A module that no app setting asks for does not stop the app.
            match in_use {
                true => report.fault(check, error.to_string(), advice(env.installed(name), name)),
                false => report.warning(
                    check,
                    error.to_string(),
                    format!("{}. Or run: vector2 remove {name}", advice(env.installed(name), name)),
                ),
            }
            continue;
        }
        match (env.version_of(name), &engine) {
            (Some(module), Some(engine)) if module != *engine => report.warning(
                check,
                format!("version {module} beside the engine {engine}"),
                advice(true, name),
            ),
            _ => sound += 1,
        }
    }
    if sound > 0 {
        report.ok("modules", format!("{sound} load with the contract of this engine"));
    }
}

/// What brings a module back. `install` does nothing for one that is there.
fn advice(installed: bool, name: &str) -> String {
    match installed {
        // Not by the name alone: the modules are on no index.
        true => format!("Run: uv pip uninstall {}, then: vector2 install {name}", dist_of(name)),
        false => format!("Run: vector2 install {name}"),
    }
}

#[cfg(test)]
mod tests {
    use super::advice;

    #[test]
    fn an_installed_module_is_taken_out_first() {
        assert_eq!(advice(false, "csv"), "Run: vector2 install csv");
        assert_eq!(advice(true, "csv"), "Run: uv pip uninstall vector2api-csv, then: vector2 install csv");
    }
}
