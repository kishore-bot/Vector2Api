//! `vector2 install NAME...`: works out the needs, shows what it adds, installs
//! the wheels, and edits `pyproject.toml` and `vector.toml` last. When a step
//! fails, what was installed in this run is removed again.

use std::path::Path;

use super::env::{Env, UPDATE, dist_of};
use super::installer::{self, Tool, UV_HINT};
use super::needs;
use super::published::Published;
use crate::catalog::{self, Module};
use crate::edit::file;
use crate::edit::requirements;
use crate::edit::project::{self, DEPENDENCIES, DEV_USE, USE};
use crate::edit::spot::locate;

pub fn install(env: &Env, names: &[String], from: Option<&Path>) -> Result<(), String> {
    if names.is_empty() {
        return Err("name the module to install, for example: vector2 install csv".into());
    }
    if let Some(folder) = from
        && !folder.is_dir()
    {
        return Err(format!("--from {} is not a folder. Nothing was changed", folder.display()));
    }
    let roots = checked_roots(names)?;
    let in_use = env.in_use()?;
    let installed: Vec<String> =
        super::env::installed_names(env).iter().filter_map(|m| m.name.map(String::from)).collect();
    let plan = needs::plan_listed(&roots, catalog::MODULES, &installed, &in_use)?;
    // Two versions beside each other do not fit: nothing more is added to them.
    let behind = env.behind();
    if let Some(old) = behind.iter().find(|old| plan.iter().any(|module| module.name == Some(&old.name))) {
        return Err(format!("{}. {UPDATE}. Nothing was changed", old.text()));
    }
    let to_install: Vec<&Module> = plan
        .iter()
        .copied()
        .filter(|m| m.name.is_some_and(|name| !env.installed(name)))
        .collect();
    let to_use: Vec<&Module> = plan
        .iter()
        .copied()
        .filter(|m| m.name.is_some_and(|name| !in_use.iter().any(|u| u == name)))
        .collect();
    if to_install.is_empty() && to_use.is_empty() {
        println!("already installed: {}. Nothing was changed", roots.join(", "));
        return Ok(());
    }
    let published = if from.is_some() { None } else { Published::read(&env.package)? };
    let pinned = match (from, &published) {
        (None, Some(list)) => to_install
            .iter()
            .filter_map(|module| module.name)
            .map(|name| list.here(name))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|why| format!("{why}. Nothing was changed"))?,
        (None, None) if !to_install.is_empty() => {
            return Err("this vector2 is not a released one, so it knows no address of a module. \
                        Give the folder with the wheels: vector2 install NAME --from FOLDER. \
                        Nothing was changed"
                .into());
        }
        _ => Vec::new(),
    };
    print_plan(&to_install, &to_use);
    let py_text = file::read_optional(&env.pyproject())?;
    let cfg_text = file::read_optional(&env.config())?;
    let tool = installer::detect();
    if tool == Tool::Pip {
        println!("warning: uv was not found, using pip, which is slower. Install uv: https://docs.astral.sh/uv/");
    }
    let specs: Vec<String> = to_install.iter().filter_map(|m| m.name).map(dist_of).collect();
    if !specs.is_empty() {
        println!("installing with {}...", tool_name(tool));
        let done = match from {
            Some(folder) => installer::install(tool, env, &specs, folder),
            None => installer::install_pinned(tool, env, &pinned),
        };
        done.map_err(|error| {
            let hint = if tool == Tool::Pip { UV_HINT } else { "" };
            format!("install failed, nothing was changed.\n{error}\n{hint}").trim_end().to_string()
        })?;
    }
    match edit_files(env, &plan, py_text, cfg_text, &to_use, published.as_ref()) {
        Ok(()) => {
            report(env, &to_install, &to_use, published.is_some());
            name_other_lists(env, &to_use);
            name_the_database(env, &to_use);
            Ok(())
        }
        Err(error) => {
            let installed: Vec<String> = to_install.iter().filter_map(|m| m.name).map(dist_of).collect();
            if installed.is_empty() {
                return Err(error);
            }
            Err(after_undo(error, installer::uninstall(tool, env, &installed), &installed))
        }
    }
}

/// The failure of an install, and what became of what it had installed.
fn after_undo(error: String, undone: Result<(), String>, installed: &[String]) -> String {
    match undone {
        Ok(()) => format!("{error}\nthe install was undone"),
        Err(why) => format!(
            "{error}\nthe install could NOT be undone, still installed: {}. Uninstall them by hand.\n{why}",
            installed.join(", ")
        ),
    }
}

fn checked_roots(names: &[String]) -> Result<Vec<&str>, String> {
    names
        .iter()
        .map(|name| match catalog::installable(name) {
            Some(_) => Ok(name.as_str()),
            None => match catalog::any(name) {
                Some(part) => Err(format!(
                    "{name} is a part of {}, not installable on its own. Nothing was changed",
                    part.folder
                )),
                None => Err(format!("unknown module {name}. Run: vector2 list")),
            },
        })
        .collect()
}

/// A database module does nothing before `vector.toml` says which database.
fn name_the_database(env: &Env, to_use: &[&Module]) {
    let Some(kind) = to_use.iter().find(|one| one.gives.contains(&"db.run/1")).map(|one| one.id()) else {
        return;
    };
    let folder = env.config().parent().map(std::path::Path::to_path_buf).unwrap_or_default();
    let named = v2_config::Config::open(&folder, "dev", true).is_ok_and(|mut config| config.entry_kinds().iter().any(|one| one.section == "db"));
    if !named {
        let name = if kind == "sqlite" { "\nname = \"app.db\"" } else { "" };
        println!("next: name the database in vector.toml\n[db]\nkind = \"{kind}\"{name}");
    }
}

fn print_plan(to_install: &[&Module], to_use: &[&Module]) {
    for module in to_install {
        println!("will install {} ({})", module.id(), module.state.word());
    }
    for module in to_use {
        if !to_install.iter().any(|m| m.id() == module.id()) {
            println!("will add {} to vector.toml (already installed)", module.id());
        }
    }
}

fn tool_name(tool: Tool) -> &'static str {
    match tool {
        Tool::Uv => "uv",
        Tool::Pip => "pip",
    }
}

/// Writes the new texts of both files. The dependency needs the version that
/// the installed wheel has, so it is read after the install.
fn edit_files(
    env: &Env,
    plan: &[&Module],
    py_text: Option<String>,
    cfg_text: Option<String>,
    to_use: &[&Module],
    published: Option<&Published>,
) -> Result<(), String> {
    let mut py = py_text.clone();
    for module in plan {
        let Some(name) = module.name else { continue };
        if !env.installed(name) {
            continue;
        }
        let version = env.version_of(name).ok_or_else(|| {
            format!("{} was installed, but its version cannot be read. Run: vector2 info {name}", module.id())
        })?;
        // By address and hash, so that no other tool asks an index for the name.
        let specs = match published {
            Some(list) if list.version(name) == Some(version.as_str()) => list.lines(name),
            _ => vec![format!("{}=={version}", dist_of(name))],
        };
        // It may stand in the group `dev` or in another list.
        let current = py.as_deref().map(requirements::names).transpose()?.unwrap_or_default();
        if !current.contains(&requirements::plain_name(&dist_of(name))) {
            for spec in &specs {
                py = Some(project::add(py.as_deref(), &DEPENDENCIES, spec)?);
            }
        }
    }
    let cfg = new_config(cfg_text.as_deref(), to_use)?;
    let changed_py = py != py_text;
    let changed_cfg = cfg != cfg_text;
    if changed_py {
        write_or_delete(&env.pyproject(), py.as_deref())?;
    }
    let cfg_result = if changed_cfg {
        write_or_delete(&env.config(), cfg.as_deref())
    } else {
        Ok(())
    };
    if let Err(error) = cfg_result {
        if changed_py {
            let _ = write_or_delete(&env.pyproject(), py_text.as_deref());
        }
        return Err(error);
    }
    Ok(())
}

/// `vector.toml` with the modules in its lists.
fn new_config(text: Option<&str>, to_use: &[&Module]) -> Result<Option<String>, String> {
    let mut cfg = text.map(str::to_owned);
    for module in to_use {
        let Some(name) = module.name else { continue };
        let mut text = project::add(cfg.as_deref(), &USE, name)?;
        // A list of dev of its own would hide the new module in dev.
        if let Some(own) = locate(&text, &DEV_USE)?
            && !own.array.elems.iter().any(|one| one.value == name)
        {
            text = project::add(Some(&text), &DEV_USE, name)?;
        }
        cfg = Some(text);
    }
    // A list written in another way, such as `modules.use =`, is not found, and
    // a second table would make the file invalid.
    if let Some(new) = &cfg
        && cfg.as_deref() != text
    {
        let names: Vec<&str> = to_use.iter().filter_map(|module| module.name).collect();
        let lists = project::module_lists(new).unwrap_or_default();
        let listed = |name: &&str| lists.iter().any(|(table, all)| table == "modules" && all.iter().any(|one| one == name));
        if !names.iter().all(listed) {
            return Err(format!(
                "vector.toml writes its list of modules in a way that vector2 cannot change. \
                 Add {} to [modules] use by hand",
                names.join(", ")
            ));
        }
    }
    Ok(cfg)
}

/// Says which lists of flavors lack the new module: what runs in uat or release
/// is chosen by hand.
fn name_other_lists(env: &Env, to_use: &[&Module]) {
    let Ok(Some(text)) = file::read_optional(&env.config()) else { return };
    let names: Vec<&str> = to_use.iter().filter_map(|module| module.name).collect();
    for (table, all) in project::module_lists(&text).unwrap_or_default() {
        // The list of dev was edited too, when it is written in a way that can be.
        if table == "modules" {
            continue;
        }
        let missing: Vec<&str> = names.iter().copied().filter(|name| !all.iter().any(|one| one == name)).collect();
        if !missing.is_empty() {
            println!("note: [{table}] use is a list of its own. Add {} there if that flavor needs it", missing.join(", "));
        }
    }
}

pub(super) fn write_or_delete(path: &Path, after: Option<&str>) -> Result<(), String> {
    match after {
        Some(text) => file::write_atomic(path, text),
        None => file::delete(path),
    }
}

fn report(env: &Env, to_install: &[&Module], to_use: &[&Module], published: bool) {
    for module in to_install {
        let version = env.version_of(module.name.unwrap_or("")).unwrap_or_default();
        println!("installed {} {version}", module.id());
    }
    for module in to_use {
        if !to_install.iter().any(|m| m.id() == module.id()) {
            println!("added {} to vector.toml", module.id());
        }
    }
    note_the_lock(env, published);
}

pub(super) fn note_the_lock(env: &Env, published: bool) {
    if env.folder.join("uv.lock").is_file() {
        let when = if published { "now" } else { "once the module is on your index" };
        println!("note: uv.lock was not changed. Run `uv lock` {when}");
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::install;
    use crate::catalog;
    use crate::modules::Env;

    /// `[ modules ]` is the same table; a list written as `modules.use =` or in
    /// `{}` is one that cannot be edited, and is then left alone.
    #[test]
    fn a_vector_toml_is_never_made_invalid() {
        let with = |config: &str| {
            let to_use = [catalog::installable("csv").expect("csv")];
            super::new_config(Some(config), &to_use)
        };
        let spaced = with("[ modules ]\nuse = [\"db\"]\n").expect("spaces").expect("text");
        assert_eq!(spaced, "[ modules ]\nuse = [\"db\", \"csv\"]\n");
        let spaced = with("[flavors . dev . modules]\nuse = [\"db\"]\n").expect("flavor").expect("text");
        assert!(spaced.contains("[flavors . dev . modules]\nuse = [\"db\", \"csv\"]"), "{spaced}");
        for config in ["modules.use = [\"db\"]\n", "modules = { use = [\"db\"] }\n", "[\"modules\"]\nuse = [\"db\"]\n"] {
            let why = with(config).expect_err(config);
            assert!(why.contains("Add csv"), "{why}");
        }
    }

    #[test]
    fn a_failed_undo_is_not_called_undone() {
        let dists = ["vector2api-csv".to_owned()];
        assert_eq!(super::after_undo("x".into(), Ok(()), &dists), "x\nthe install was undone");
        let said = super::after_undo("x".into(), Err("uv failed".into()), &dists);
        assert!(!said.contains("was undone"), "{said}");
        assert!(said.contains("still installed: vector2api-csv") && said.contains("uv failed"), "{said}");
    }

    /// `vector2 new` writes testing and pulse into the group `dev`.
    #[test]
    fn a_module_in_another_list_gets_no_second_line() {
        let top = tempfile::tempdir().expect("folder");
        let package = top.path().join("site/vector2");
        fs::create_dir_all(package.join("csv")).expect("made");
        fs::create_dir(top.path().join("site/vector2api_csv-2.0.0.dist-info")).expect("made");
        fs::write(package.join("csv/module.toml"), "").expect("written");
        let env = Env { python: String::new(), version: (3, 15), folder: top.path().to_path_buf(), package };
        let plan = [catalog::installable("csv").expect("csv")];
        for list in ["[dependency-groups]\ndev", "[project.optional-dependencies]\nmore"] {
            let text = format!("[project]\ndependencies = []\n{list} = [\"vector2api_csv==2.0.0\"]\n");
            fs::write(env.pyproject(), &text).expect("written");
            super::edit_files(&env, &plan, Some(text.clone()), None, &[], None).expect("edited");
            assert_eq!(fs::read_to_string(env.pyproject()).expect("there"), text);
        }
    }

    /// A failed install must leave both files exactly as they were.
    #[test]
    fn a_failed_install_leaves_the_files_alone() {
        let Some(module) = catalog::MODULES.iter().find(|m| m.name.is_some() && m.state != crate::catalog::State::Planned) else {
            return;
        };
        let Some(name) = module.name else { return };
        let folder = std::env::temp_dir().join(format!("v2-install-test-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let pyproject = "[project]\r\nname = \"app\"  # keep\r\ndependencies = []";
        let config = "[app]\nname = \"x\"\n";
        fs::write(folder.join("pyproject.toml"), pyproject).unwrap();
        fs::write(folder.join("vector.toml"), config).unwrap();
        let env = Env {
            python: PathBuf::from("/no/such/python").display().to_string(),
            version: (3, 15),
            folder: folder.clone(),
            package: folder.join("no-package"),
        };
        let result = install(&env, &[name.to_string()], None);
        assert!(result.is_err(), "the fake Python must make the install fail");
        assert_eq!(fs::read_to_string(folder.join("pyproject.toml")).unwrap(), pyproject);
        assert_eq!(fs::read_to_string(folder.join("vector.toml")).unwrap(), config);
        let _ = fs::remove_dir_all(&folder);
    }
}
