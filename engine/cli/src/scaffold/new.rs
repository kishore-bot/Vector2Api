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
use crate::modules::age::wheel_version;
use crate::modules::published::Published;

const ENGINE: &str = "vector2api";
const PYTEST: &str = "pytest==9.2.0";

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
/// wheels that are installed, the folder or the release decides; else the running
/// Python does.
fn module_version(env: &Env, asked: &NewApp, published: Option<&Published>, name: &str) -> Option<Option<String>> {
    if let Some(list) = published {
        return list.version(name).map(|version| Some(version.to_owned()));
    }
    match &asked.from {
        Some(from) if !asked.no_install => {
            wheel_version(from, &format!("{ENGINE}-{name}")).map(Some)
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

/// The lines of a module for `pyproject.toml`: of a release by address and hash, so
/// that no tool asks an index for the name.
fn module_specs(published: Option<&Published>, name: &str, version: Option<&str>) -> Vec<String> {
    match published {
        Some(list) => list.lines(name),
        None => vec![spec(&format!("{ENGINE}-{name}"), version)],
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

    let published = if asked.from.is_none() { Published::read(&env.package)? } else { None };
    let published = published.as_ref();
    let testing = module_version(env, asked, published, "testing");
    // With it, the tab App of Vector Studio works in a new app.
    let pulse = module_version(env, asked, published, "pulse");
    let services = asked.shape == Shape::Services;
    let remote = services.then(|| module_version(env, asked, published, "remote")).flatten();
    let engine = match &asked.from {
        Some(from) if !asked.no_install => wheel_version(from, ENGINE),
        _ => engine_version(env),
    };
    let mut wheels = vec![spec(ENGINE, engine.as_deref())];
    if let Some(version) = &remote {
        wheels.extend(module_specs(published, "remote", version.as_deref()));
    }
    let mut dev: Vec<String> = match &testing {
        Some(version) => {
            let mut dev = module_specs(published, "testing", version.as_deref());
            dev.push(PYTEST.into());
            dev
        }
        None => Vec::new(),
    };
    if let Some(version) = &pulse {
        dev.extend(module_specs(published, "pulse", version.as_deref()));
    }

    let mut files = vec![
        ("vector.toml".to_owned(), templates::config(&asked.name, asked.shape, testing.is_some(), remote.is_some(), pulse.is_some())),
        ("pyproject.toml".to_owned(), templates::pyproject(&asked.name, env.version, &wheels, &dev)),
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
    let container = (!asked.no_container).then(|| Setup::new_app(&asked.name, services, env.version));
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
    let has = [testing.is_some(), remote.is_some(), pulse.is_some()];
    match published {
        Some(list) => released(env, asked, &root, list, &wheels[0], has, &mut made),
        None => environment(env, asked, &root, has, &mut made),
    }
    if made.container.is_some() {
        made.left.push(container::NO_CERTIFICATE.into());
    }
    if testing.is_none() {
        made.left.push(
            "no test was written: the module testing is not installed. vector2 install testing \
             --from FOLDER, then see the page testing of the docs"
                .into(),
        );
    } else if published.is_none() || !made.in_venv {
        made.left.push("for the tests: install pytest, then run pytest".into());
    }
    Ok(made)
}

/// `.venv` with the engine and the modules of its release, and pytest.
fn released(
    env: &Env,
    asked: &NewApp,
    root: &Path,
    list: &Published,
    engine: &str,
    [testing, remote, pulse]: [bool; 3],
    made: &mut Made,
) {
    const AGAIN: &str = "uv sync";
    if asked.no_install {
        made.left.push(format!("no .venv was made (--no-install). Then: {AGAIN}"));
        return;
    }
    let done = venv::create(&env.python, root).map_err(|error| format!("no .venv was made: {error}")).and_then(|tool| {
        made.files.push(".venv/".into());
        let mut specs = vec![engine.to_owned()];
        for (name, wanted) in [("testing", testing), ("pulse", pulse), ("remote", remote)] {
            if wanted {
                specs.push(list.here(name)?);
            }
        }
        if testing {
            specs.push(PYTEST.into());
        }
        venv::install_release(tool, root, &specs).map_err(|error| format!("the packages are not installed: {error}"))
    });
    match done {
        Ok(()) => made.in_venv = true,
        Err(error) => made.left.push(format!("{error}\nThen: {AGAIN}")),
    }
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
            ".venv is empty: this vector2 is not a released one, so give the folder with the wheels: \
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
