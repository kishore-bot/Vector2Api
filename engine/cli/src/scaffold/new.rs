//! `vector2 new NAME`: a small app with one feature. Everything is checked
//! before the first file; `.venv` comes last, so a failure there leaves an app
//! that is complete.

use std::fs;
use std::path::Path;

use super::names::{Taken, check_project};
use super::container::{self, Setup};
use super::{Shape, templates, venv, write};
use crate::NewApp;
use crate::modules::Env;

const ENGINE: &str = "vector2api";

/// What was made and what is left for the developer.
#[derive(Debug, Default)]
pub struct Made {
    pub files: Vec<String>,
    pub left: Vec<String>,
    /// The wheels are in `.venv`, so its `vector2` is the one to run.
    pub in_venv: bool,
    /// What the container file was made for; `None`: there is none.
    pub container: Option<Setup>,
}

/// The wheel of a module for this app: `Some(version)` when it can be had. With
/// wheels that are installed, the folder decides; else the running Python does.
fn module_version(env: &Env, asked: &NewApp, name: &str) -> Option<Option<String>> {
    match &asked.from {
        Some(from) if !asked.no_install => {
            venv::wheel_version(from, &format!("{ENGINE}-{name}")).map(Some)
        }
        _ => env.installed(name).then(|| env.version_of(name)),
    }
}

/// The version of the engine that runs the command, from its `.dist-info`.
fn engine_version(env: &Env) -> Option<String> {
    let entries = fs::read_dir(env.package.parent()?).ok()?;
    entries.flatten().find_map(|entry| {
        let name = entry.file_name().into_string().ok()?;
        let rest = name.strip_prefix("vector2api-")?.strip_suffix(".dist-info")?;
        Some(rest.to_owned())
    })
}

fn spec(dist: &str, version: Option<&str>) -> String {
    match version {
        Some(version) => format!("{dist}=={version}"),
        None => dist.to_owned(),
    }
}

/// Makes the app in the folder `asked.name` under `env.folder`.
///
/// # Errors
/// The name or the folder is refused (then nothing was written), or a step
/// failed (the text says what was made).
pub fn new_app(env: &Env, asked: &NewApp, taken: &Taken) -> Result<Made, String> {
    check_project(&asked.name, taken)?;
    if let Some(from) = &asked.from
        && !from.is_dir()
    {
        return Err(format!("--from {} is not a folder. Nothing was changed", from.display()));
    }
    let root = env.folder.join(&asked.name);
    write::check_empty(&root)?;

    let testing = module_version(env, asked, "testing");
    // With it, the tab App of Vector Studio works in a new app.
    let pulse = module_version(env, asked, "pulse");
    let services = asked.shape == Shape::Services;
    let remote = services.then(|| module_version(env, asked, "remote")).flatten();
    let engine = match &asked.from {
        Some(from) if !asked.no_install => venv::wheel_version(from, ENGINE),
        _ => engine_version(env),
    };
    let mut wheels = vec![spec(ENGINE, engine.as_deref())];
    if let Some(version) = &remote {
        wheels.push(spec("vector2api-remote", version.as_deref()));
    }
    let mut dev: Vec<String> = match &testing {
        Some(version) => vec![spec("vector2api-testing", version.as_deref()), "pytest==9.0.3".into()],
        None => Vec::new(),
    };
    if let Some(version) = &pulse {
        dev.push(spec("vector2api-pulse", version.as_deref()));
    }

    let mut files = vec![
        ("vector.toml".to_owned(), templates::config(&asked.name, asked.shape, testing.is_some(), remote.is_some(), pulse.is_some())),
        ("pyproject.toml".to_owned(), templates::pyproject(&asked.name, &wheels, &dev)),
        ("app.py".to_owned(), templates::app_py()),
        (".gitignore".to_owned(), templates::GITIGNORE.to_owned()),
        ("AGENTS.md".to_owned(), templates::AGENTS.to_owned()),
        ("features/__init__.py".to_owned(), String::new()),
    ];
    files.extend(templates::feature_files(templates::FIRST));
    if testing.is_some() {
        files.push(templates::test_file(templates::FIRST));
        files.push(("conftest.py".to_owned(), templates::CONFTEST.to_owned()));
    }
    let container = (!asked.no_container).then(|| Setup::new_app(&asked.name, services));
    if let Some(setup) = &container {
        files.extend(container::files(setup));
    }
    let existed = write::is_folder(&root)?;
    if !existed {
        fs::create_dir(&root).map_err(|error| format!("cannot make {}: {error}", root.display()))?;
    }
    let mut made = Made {
        files: write::create(&root, &files)?,
        container,
        ..Made::default()
    };
    environment(env, asked, &root, [testing.is_some(), remote.is_some(), pulse.is_some()], &mut made);
    if made.container.is_some() {
        made.left.push(container::NO_CERTIFICATE.into());
    }
    if testing.is_none() {
        made.left.push(
            "no test was written: the module testing is not installed. vector2 install testing \
             --from FOLDER, then see the page testing of the docs"
                .into(),
        );
    } else {
        made.left.push("for the tests: install pytest, then run pytest".into());
    }
    Ok(made)
}

/// `.venv` and the wheels. A failure is told as something left to do.
fn environment(env: &Env, asked: &NewApp, root: &Path, [testing, remote, pulse]: [bool; 3], made: &mut Made) {
    let services = asked.shape == Shape::Services;
    let mut names = vec![ENGINE.to_owned()];
    if services && remote {
        names.push("vector2api-remote".into());
    }
    if testing {
        names.push("vector2api-testing".into());
    }
    if pulse {
        names.push("vector2api-pulse".into());
    }
    let command = format!(
        "uv pip install --python .venv --no-index --find-links FOLDER {}",
        names.join(" ")
    );
    let need_remote = "the shape services needs the module remote for vector2 dev and run: \
                       vector2 install remote --from FOLDER";
    if asked.no_install {
        made.left.push(format!("no .venv was made (--no-install). uv venv, then {command}"));
        if services && !remote {
            made.left.push(need_remote.into());
        }
        return;
    }
    let tool = match venv::create(&env.python, root) {
        Ok(tool) => tool,
        Err(error) => {
            made.left.push(format!("no .venv was made: {error}. Then: uv venv, {command}"));
            return;
        }
    };
    made.files.push(".venv/".into());
    let Some(from) = &asked.from else {
        made.left.push(format!(
            ".venv is empty: nothing is published yet, so give the folder with the wheels: \
             {command}"
        ));
        if services && !env.installed("remote") {
            made.left.push(need_remote.into());
        }
        return;
    };
    if services && !remote {
        made.left.push(need_remote.into());
    }
    match venv::install(tool, root, &names, from) {
        Ok(()) => made.in_venv = true,
        Err(error) => made.left.push(format!(
            "the wheels are not installed: {error}\nThe folder needs the wheels of the engine, \
             of its modules and of uvloop. Then: {command}"
        )),
    }
}
