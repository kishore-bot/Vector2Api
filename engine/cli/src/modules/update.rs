//! `vector2 update [VERSION]`: the engine and all modules to one version. It has two
//! halves, because only the new engine knows the addresses and hashes of its modules:
//! the first installs the engine, then starts the new one for the second.

use std::path::Path;
use std::process::Command;

use super::age::{by_age, wheel_version};
use super::env::{Env, dist_of};
use super::install::{note_the_lock, write_or_delete};
use super::installer::{self, Tool, UV_HINT};
use super::published::Published;
use super::running::{self, Aside};
use crate::catalog::{self, Module, is_service};
use crate::edit::file;
use crate::edit::requirements::{self, ENGINE};

const NOTES: &str = "https://github.com/kishore-bot/Vector2Api/blob/release/CHANGELOG.md";

/// The first half. Gives the exit code.
pub(super) fn update(env: &Env, version: Option<&str>, from: Option<&Path>) -> Result<i32, String> {
    let current = env.engine_version().ok_or(NOT_RELEASED)?;
    let wanted = wanted(env, &current, version, from).map_err(|why| format!("{why}. Nothing was changed"))?;
    running::clear(env);
    let Some(spec) = wanted else {
        modules(env, from, false)?;
        return Ok(0);
    };
    let tool = installer::detect();
    if tool == Tool::Pip {
        println!("warning: uv was not found, using pip, which is slower. Install uv: https://docs.astral.sh/uv/");
    }
    println!("looking for the engine...");
    let aside = Aside::put(env).map_err(|why| format!("{why}. Nothing was changed"))?;
    let done = installer::upgrade_engine(tool, env, &spec, from);
    let now = env.engine_version();
    if now.as_ref() == Some(&current) {
        aside.back();
        done.map_err(|error| {
            let hint = if tool == Tool::Pip { UV_HINT } else { "" };
            format!("the engine was not updated, nothing was changed.\n{error}\n{hint}").trim_end().to_owned()
        })?;
        println!("engine {current} is the newest");
        modules(env, from, false)?;
        return Ok(0);
    }
    if let Err(error) = done {
        if now.is_none() {
            aside.back();
        }
        return Err(format!(
            "the engine could not be replaced and may be damaged. Install it again: uv pip install --reinstall {ENGINE}=={current}\n{error}"
        ));
    }
    println!("engine {current} -> {}", now.unwrap_or_default());
    second_half(env, from)
}

const NOT_RELEASED: &str = "this vector2 was not installed as a package, so it cannot be updated. Nothing was changed";

/// What to ask uv or pip for. `None`: the engine has the version already.
fn wanted(env: &Env, current: &str, version: Option<&str>, from: Option<&Path>) -> Result<Option<String>, String> {
    if let Some(version) = version
        && !is_version(version)
    {
        return Err(format!("{version:?} is no version. Write it like 2.0.0b4"));
    }
    match from {
        Some(folder) if !folder.is_dir() => return Err(format!("--from {} is not a folder", folder.display())),
        None if Published::read(&env.package)?.is_none() => {
            return Err("this vector2 is not a released one, so it knows no address of a module. \
                        Give the folder with the wheels: vector2 update --from FOLDER"
                .into());
        }
        _ => {}
    }
    // Before anything is installed: a file that cannot be read cannot be written later.
    if let Some(text) = file::read_optional(&env.pyproject())? {
        requirements::names(&text)?;
    }
    let newest = match (version, from) {
        (Some(version), _) => version.to_owned(),
        (None, Some(folder)) => wheel_version(folder, ENGINE).ok_or_else(|| format!("{} has no wheel of {ENGINE}", folder.display()))?,
        (None, None) => return Ok(Some(format!("{ENGINE}>={current}"))),
    };
    if by_age(&newest) < by_age(current) {
        return Err(format!(
            "{newest} is older than the engine, {current}. Going back is not done by this command, because the databases \
             may have the changes of the newer version already. See docs/modules.md, Update"
        ));
    }
    Ok(match version {
        _ if newest == current => None,
        Some(version) => Some(format!("{ENGINE}=={version}")),
        None => Some(format!("{ENGINE}>={current}")),
    })
}

/// `2.0.0`, `2.0.0b4`, `2.0.0rc1`, `2.0.0.post1`: one way to write each version, so
/// that two of them can be compared.
fn is_version(text: &str) -> bool {
    let number = |text: &str| !text.is_empty() && text.len() < 10 && text.chars().all(|c| c.is_ascii_digit()) && (text == "0" || !text.starts_with('0'));
    let (text, post) = text.split_once(".post").map_or((text, None), |(text, post)| (text, Some(post)));
    let end = text.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(text.len());
    let (release, test) = text.split_at(end);
    let test = test.is_empty() || ["rc", "a", "b"].iter().any(|word| test.strip_prefix(word).is_some_and(number));
    release.split('.').count() == 3 && release.split('.').all(number) && test && post.is_none_or(number)
}

/// Starts the engine that is installed now, with the same Python. What it prints and
/// its exit code are those of the command.
fn second_half(env: &Env, from: Option<&Path>) -> Result<i32, String> {
    let mut command = Command::new(&env.python);
    // -P: a folder `vector2` of the app is not taken for the package.
    command.args(["-P", "-m", "vector2", "update", "--modules-only"]).current_dir(&env.folder);
    if let Some(folder) = from {
        command.arg("--from").arg(folder);
    }
    let status = command.status().map_err(|error| {
        format!("the engine is new, the modules are not: {} cannot start: {error}. {}", env.python, again(from))
    })?;
    Ok(status.code().unwrap_or(1))
}

fn again(from: Option<&Path>) -> String {
    let from = from.map(|folder| format!(" --from \"{}\"", folder.display())).unwrap_or_default();
    format!("Then run again: vector2 update{from}")
}

/// The second half, with the engine that the modules belong to. `engine_is_new`: the
/// first half has changed the engine.
pub(super) fn modules(env: &Env, from: Option<&Path>, engine_is_new: bool) -> Result<(), String> {
    let engine = env.engine_version().ok_or(NOT_RELEASED)?;
    let published = if from.is_some() { None } else { Published::read(&env.package)? };
    let source = Source { engine: &engine, from, published: published.as_ref() };
    let old = env.behind();
    let specs = targets(env, &old.iter().map(|one| one.name.as_str()).collect::<Vec<_>>(), &source).map_err(|why| {
        let still: Vec<String> = old.iter().map(|one| format!("{} {}", one.name, one.version)).collect();
        format!("{why}\nThe engine is {engine}. No module was changed: {}. {}", still.join(", "), again(from))
    })?;
    if !specs.is_empty() {
        let tool = installer::detect();
        println!("installing {} module(s) with {}...", specs.len(), if tool == Tool::Uv { "uv" } else { "pip" });
        let wanted: Vec<String> = specs.iter().map(|(_, spec)| spec.clone()).collect();
        let done = match from {
            Some(folder) => installer::install(tool, env, &wanted, folder),
            None => installer::install_pinned(tool, env, &wanted),
        };
        let now = env.modules();
        let is_new = |name: &str| now.iter().any(|(one, version)| one == name && *version == engine);
        for (name, _) in specs.iter().filter(|(name, _)| is_new(name)) {
            match old.iter().find(|one| one.name == *name) {
                Some(one) => println!("{name} {} -> {engine}", one.version),
                None => println!("{name} {engine}, which a new version of a module needs"),
            }
        }
        let left: Vec<&str> = specs.iter().map(|(name, _)| name.as_str()).filter(|name| !is_new(name)).collect();
        if !left.is_empty() {
            let why = done.err().unwrap_or_else(|| "the installer reported no error".into());
            return Err(format!("the engine is {engine}, but these modules are not: {}.\n{why}\n{}", left.join(", "), again(from)));
        }
    }
    let wrote = write_lines(env, &source)?;
    running::clear(env);
    if specs.is_empty() && !wrote && !engine_is_new {
        println!("the engine and all modules are {engine}. Nothing was changed");
        return Ok(());
    }
    note_the_lock(env, published.is_some());
    println!("next: read \"Before you update\" in the change notes ({NOTES}), then run vector2 migrate");
    Ok(())
}

/// Where the modules come from.
struct Source<'a> {
    engine: &'a str,
    from: Option<&'a Path>,
    published: Option<&'a Published>,
}

impl Source<'_> {
    /// What uv or pip is given for the module.
    fn here(&self, name: &str) -> Result<String, String> {
        match (self.from, self.published) {
            (None, Some(list)) if list.version(name).is_none_or(|one| one == self.engine) => list.here(name),
            (None, Some(_)) => Err(format!("{name} has another version than the engine in this release")),
            (Some(folder), _) if !has_wheel(folder, name, self.engine) => {
                Err(format!("{} has no wheel of {name} {}", folder.display(), self.engine))
            }
            (Some(_), _) => Ok(format!("{}=={}", dist_of(name), self.engine)),
            (None, None) => Err("this vector2 is not a released one. Give the folder with the wheels: --from FOLDER".into()),
        }
    }

    /// Whether it has the module, also when only for another system.
    fn knows(&self, name: &str) -> bool {
        match (self.from, self.published) {
            (Some(folder), _) => has_wheel(folder, name, self.engine),
            (None, list) => list.is_some_and(|list| !list.lines(name).is_empty()),
        }
    }

    /// The lines for `pyproject.toml`.
    fn lines(&self, name: &str) -> Vec<String> {
        match self.published {
            Some(list) if self.knows(name) => list.lines(name),
            _ => vec![format!("{}=={}", dist_of(name), self.engine)],
        }
    }
}

fn has_wheel(folder: &Path, name: &str, version: &str) -> bool {
    let start = format!("{}-{version}-", dist_of(name).replace('-', "_"));
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    entries.map(|entry| entry.file_name()).any(|file| file.to_str().is_some_and(|file| file.starts_with(&start) && file.ends_with(".whl")))
}

/// Each module to install, with what the installer is given: the `old` ones, and what
/// they need now and did not need before.
fn targets(env: &Env, old: &[&str], source: &Source<'_>) -> Result<Vec<(String, String)>, String> {
    let gone: Vec<&str> = old.iter().copied().filter(|name| catalog::installable(name).is_none()).collect();
    if !gone.is_empty() {
        return Err(format!("this version has no module {} any more. Run: vector2 remove {}", gone.join(", "), gone.join(" ")));
    }
    for one in env.behind() {
        if by_age(&one.version) > by_age(&one.engine) {
            return Err(format!("{}, which is older. Going back is not done by this command: bring the engine to {}", one.text(), one.version));
        }
    }
    let mut names: Vec<&str> = old.to_vec();
    let mut at = 0;
    while at < names.len() {
        names.extend(new_needs(env, names[at], &names));
        at += 1;
    }
    let spec = |name: &&str| {
        let here = source.here(name).map_err(|why| format!("{why}. Without it: vector2 remove {name}"))?;
        Ok(((*name).to_owned(), here))
    };
    names.iter().map(spec).collect()
}

/// The modules that `name` needs by their name and that are not there.
fn new_needs(env: &Env, name: &str, have: &[&str]) -> Vec<&'static str> {
    let needs = catalog::installable(name).map_or(&[][..], |module: &Module| module.needs);
    let wanted = needs.iter().copied().filter(|need| !is_service(need) && catalog::installable(need).is_some());
    wanted.filter(|need| !env.installed(need) && !have.contains(need)).collect()
}

/// Brings every line of ours in `pyproject.toml` to the version of the engine. Says
/// whether the file was changed.
fn write_lines(env: &Env, source: &Source<'_>) -> Result<bool, String> {
    let engine = source.engine;
    let failed = |why: String| format!("the engine and the modules are {engine}, but pyproject.toml was not changed: {why}. {}", again(source.from));
    let Some(text) = file::read_optional(&env.pyproject()).map_err(failed)? else { return Ok(false) };
    // By the name that PyPI knows. Also a module that is not installed here, such as
    // one of a group: its old version would not fit the engine.
    let lines = |dist: &str| {
        if dist == ENGINE {
            return Some(vec![format!("{ENGINE}=={engine}")]);
        }
        let known = catalog::MODULES.iter().filter_map(|module| module.name);
        let name = known.into_iter().find(|name| requirements::plain_name(&dist_of(name)) == dist)?;
        (env.installed(name) || source.knows(name)).then(|| source.lines(name))
    };
    let mut done = requirements::update(&text, engine, &lines).map_err(failed)?;
    // A need that came with a new version of a module.
    let listed = if done.text == text { Vec::new() } else { env.modules() };
    for (name, _) in listed {
        for need in catalog::installable(&name).map_or(&[][..], |module: &Module| module.needs) {
            let there = requirements::names(&done.text).map_err(failed)?;
            let dist = requirements::plain_name(&dist_of(need));
            if !is_service(need) && env.installed(need) && !there.contains(&dist) {
                done.text = requirements::add_beside(&done.text, &dist_of(&name), &source.lines(need)).map_err(failed)?;
            }
        }
    }
    let changed = done.text != text;
    if changed {
        write_or_delete(&env.pyproject(), Some(&done.text)).map_err(failed)?;
        println!("pyproject.toml has the new versions");
    }
    for line in &done.open {
        println!("note: pyproject.toml, {line}: left as it is. See that it allows {engine}");
    }
    if done.by_hand.is_empty() {
        return Ok(changed);
    }
    Err(format!(
        "the engine and the modules are {engine}, but these lines of pyproject.toml must be changed by hand to {engine}:\n  {}",
        done.by_hand.join("\n  ")
    ))
}

#[cfg(test)]
mod tests;
