//! Every module that is installed or in `[modules] use`: its library is loaded,
//! which checks the contract. Nothing is opened.

use std::collections::BTreeSet;

use super::Facts;
use super::report::Report;
use super::system::engine_version;
use crate::catalog;
use crate::modules::Env;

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
                true => report.fault(check, error.to_string(), format!("Run: vector2 install {name}")),
                false => report.warning(
                    check,
                    error.to_string(),
                    format!("Run: vector2 install {name}, or vector2 remove {name}"),
                ),
            }
            continue;
        }
        match (env.version_of(name), &engine) {
            (Some(module), Some(engine)) if module != *engine => report.warning(
                check,
                format!("version {module} beside the engine {engine}"),
                format!("Run: vector2 install {name}"),
            ),
            _ => sound += 1,
        }
    }
    if sound > 0 {
        report.ok("modules", format!("{sound} load with the contract of this engine"));
    }
}
