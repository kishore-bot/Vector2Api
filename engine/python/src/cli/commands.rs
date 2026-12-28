//! The commands of the modules in use: `vector2 NAME`, and the words that the
//! engine runs itself before `dev` and `run` serve.

use std::io::Write as _;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use pyo3::exceptions::PyKeyboardInterrupt;
use pyo3::prelude::*;
use v2_cli::batch::Batch;
use v2_cli::{Named, Serve, texts};
use v2_config::{Config, EntryKind};

use super::jobs::{Found, Own, named_jobs, own_jobs};
use super::load::load;
use super::{Failed, Outcome, set_flavor};
use crate::errors::{StartupError, from_core};
use crate::host::{App, installed_root};

/// The runs that wait, as `vector2._loop` asks for them one by one.
#[pyclass(frozen)]
struct Jobs(Mutex<Batch>);

impl Jobs {
    fn batch(&self) -> MutexGuard<'_, Batch> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[pymethods]
impl Jobs {
    /// `(service, entry, words)` of the next run, or None at the end.
    fn next(&self) -> Option<(String, String, Vec<String>)> {
        self.batch().next_run()
    }

    fn done(&self, code: i64, text: &str) {
        let out = self.batch().done(code, text);
        if out.error {
            eprint!("{}", out.text);
        } else {
            print!("{}", out.text);
            // A text without a line end stays in the buffer, and Python ends the process without it.
            drop(std::io::stdout().flush());
        }
    }
}

/// How much of the app a command of a module opens.
enum How {
    /// The modules, as the server opens them.
    Modules,
    /// The whole app without a web port (`serve` of the command).
    Served,
    /// Only this module, which needs only the routes (`serve = "routes"`).
    Routes(String),
}

/// Opens the modules once and runs the jobs of the batch. Gives the exit code.
fn run_batch(
    py: Python<'_>,
    app: &Bound<'_, App>,
    batch: Batch,
    folder: &Path,
    flavor: &str,
    how: How,
) -> Outcome {
    let jobs = Py::new(py, Jobs(Mutex::new(batch)))?;
    let runner = py.import("vector2._loop")?;
    let folder = folder.display().to_string();
    let ran = match how {
        How::Modules => runner.call_method1("run_command", (app, &jobs, folder, flavor)),
        How::Served => runner.call_method1("run_served", (app, &jobs, folder, flavor)),
        How::Routes(module) => runner.call_method1("run_routes", (app, &jobs, folder, flavor, vec![module])),
    };
    match ran {
        Ok(_) => {}
        Err(error) if error.is_instance_of::<PyKeyboardInterrupt>(py) => {
            eprintln!("stopped");
            return Ok(130);
        }
        Err(error) => return Err(Failed::Raise(error)),
    }
    let batch = jobs.get().batch();
    eprint!("{}", batch.summary());
    Ok(batch.exit())
}

/// `vector2 dev`: the `dev` words of each command, before the new version serves.
pub(super) fn run_dev_commands(py: Python<'_>, app: &Bound<'_, App>, folder: &Path) -> Outcome {
    let found = commands_in_use(py, folder, "dev")?;
    let batch = own_jobs(&found, &entries_of(folder, "dev")?, Own::Dev);
    if batch.is_empty() {
        return Ok(0);
    }
    let code = run_batch(py, app, batch, folder, "dev", How::Modules)?;
    if code != 0 {
        eprintln!("error: a dev command failed; the old version keeps running");
    }
    Ok(code)
}

/// `vector2 run`: looks at what the app is connected to before it serves, and with
/// `--migrate` changes it. Not in `dev` without `--migrate`. Gives the exit code;
/// anything but 0 means: do not serve.
pub(super) fn before_serving(py: Python<'_>, app: &Bound<'_, App>, serve: &Serve) -> Outcome {
    if serve.flavor == "dev" && !serve.migrate {
        return Ok(0);
    }
    let folder = serve.target.folder();
    let found = commands_in_use(py, &folder, &serve.flavor)?;
    let own = if serve.migrate { Own::StartMigrate } else { Own::Start };
    let batch = own_jobs(&found, &entries_of(&folder, &serve.flavor)?, own);
    if batch.is_empty() {
        if serve.migrate {
            eprintln!("warning: --migrate: no module in use has a database that it can change");
        }
        return Ok(0);
    }
    // A broken rule of the flavor stops the start before anything is changed.
    app.call_method0("_enforce")?;
    let code = run_batch(py, app, batch, &folder, &serve.flavor, How::Modules)?;
    if code != 0 {
        eprintln!("error: not started");
    }
    Ok(code)
}

/// `(service, entry, words)` of each database with `migrate = "start"`: what
/// `vector2 run` runs for it, for `app.serve()`.
pub(crate) fn at_start_runs(py: Python<'_>, config: &mut Config) -> PyResult<Vec<(String, String, Vec<String>)>> {
    let mut entries = config.entry_kinds();
    entries.retain(|entry| entry.table.get("migrate").and_then(|value| value.as_str()) == Some("start"));
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    let names = config.module_names().map_err(from_core)?;
    let mut batch = own_jobs(&commands_of(py, &names)?, &entries, Own::Start);
    let mut runs = Vec::new();
    while let Some(run) = batch.next_run() {
        runs.push(run);
        batch.done(0, "");
    }
    Ok(runs)
}

/// The commands of the modules in use by the app in `folder`. Empty without a
/// vector.toml. Two modules that give one word differently are refused.
pub(super) fn commands_in_use(py: Python<'_>, folder: &Path, flavor: &str) -> PyResult<Vec<Found>> {
    let mut config = Config::open(folder, flavor, true).map_err(from_core)?;
    let names = config.module_names().map_err(from_core)?;
    commands_of(py, &names)
}

fn commands_of(py: Python<'_>, names: &[String]) -> PyResult<Vec<Found>> {
    let root = installed_root(py)?;
    let mut found = Vec::new();
    for name in names {
        let manifest = v2_loader::read_manifest(&root.join(name))
            .map_err(|error| StartupError::new_err(error.to_string()))?;
        for spec in manifest.commands {
            found.push(Found { module: manifest.name.clone(), spec });
        }
    }
    let pairs: Vec<(&str, &v2_loader::CommandSpec)> =
        found.iter().map(|one| (one.module.as_str(), &one.spec)).collect();
    v2_loader::check_clashes(&pairs).map_err(StartupError::new_err)?;
    Ok(found)
}

/// Every section of vector.toml that names a module with `kind`, in its order.
fn entries_of(folder: &Path, flavor: &str) -> PyResult<Vec<EntryKind>> {
    let mut config = Config::open(folder, flavor, true).map_err(from_core)?;
    Ok(config.entry_kinds())
}

/// `vector2 help`: the usage, and the commands of the modules in use, each word once.
/// It imports no module code, so it stays fast.
pub(super) fn help_text(py: Python<'_>) -> String {
    let mut text = texts::HELP.to_string();
    text.push_str(&v2_cli::programs::help());
    let folder = std::env::current_dir().unwrap_or_default();
    let found = commands_in_use(py, &folder, "dev").unwrap_or_default();
    let mut shown: Vec<&str> = Vec::new();
    for one in &found {
        if shown.contains(&one.spec.name.as_str()) {
            continue;
        }
        shown.push(&one.spec.name);
        if shown.len() == 1 {
            text.push_str("\nCommands of the modules in use:\n");
        }
        text.push_str(&format!("  vector2 {}  {}\n", one.spec.name, one.spec.about));
    }
    text
}

/// `vector2 NAME words`: a command of a module in use. Without one, the catalog says
/// which module to install; without that, the word is unknown.
pub(super) fn named_command(py: Python<'_>, named: Named) -> Outcome {
    let folder = named.target.folder();
    let found = commands_in_use(py, &folder, &named.flavor)?;
    let Some(command) = found.iter().find(|one| one.spec.name == named.name) else {
        return Err(Failed::Say(unknown_word(&named.name)));
    };
    let option = command.spec.entry.as_deref();
    let (entry, rest) = v2_cli::take_entry(&named.words, option).map_err(Failed::Say)?;
    let given = (!entry.is_empty()).then_some(entry.as_str());
    let entries = entries_of(&folder, &named.flavor)?;
    let first = rest.first();
    let served = first.is_some_and(|word| serves(&found, &named.name, &entries, given, word));
    let batch = named_jobs(&found, &named.name, &entries, given, rest).map_err(Failed::Say)?;
    let how = match served {
        _ if command.spec.routes => How::Routes(command.module.clone()),
        true => How::Served,
        false => How::Modules,
    };
    set_flavor(py, &named.flavor)?;
    let app = load(py, &named.target)?;
    run_batch(py, &app, batch, &folder, &named.flavor, how)
}

/// Whether the module that runs this word says `serve` for its first word. A
/// command for an entry is that of the module of the entry.
fn serves(found: &[Found], name: &str, entries: &[EntryKind], given: Option<&str>, word: &str) -> bool {
    let named = found.iter().filter(|one| one.spec.name == name);
    let mut owners = named.filter(|one| match (one.spec.entry.is_some(), given) {
        (false, _) => true,
        (true, given) => entries.iter().any(|entry| {
            let chosen = given.unwrap_or_default();
            entry.kind == one.module
                && (entry.entry == chosen || (entry.entry.is_empty() && entry.section == chosen))
        }),
    });
    owners.any(|one| one.spec.serve.iter().any(|served| served == word))
}

fn unknown_word(word: &str) -> String {
    let given = v2_cli::catalog::commands(word);
    let Some((first, _)) = given.first() else {
        return texts::unknown_command(word);
    };
    let others: Vec<String> = given[1..].iter().map(|(module, _)| module.id().to_string()).collect();
    let needs = given[0].1.needs.unwrap_or("a module that gives it");
    texts::needs_module(word, needs, first.id(), &others)
}
