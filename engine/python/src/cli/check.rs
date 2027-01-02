//! `vector2 check`: everything that can be known without a port and without a
//! database. It does not stop at the first thing it finds, where going on needs
//! no guess. `--json` answers in the shape of `v2-studio-format`.

use std::path::{Path, PathBuf};

use pyo3::exceptions::{PyKeyboardInterrupt, PySyntaxError, PySystemExit};
use pyo3::prelude::*;
use v2_cli::Check;
use v2_config::Config;
use v2_config::private::{private_folder, replace};
use v2_config::rules::Finding;
use v2_studio_format::{FORMAT, Level, Problem};

use super::commands::commands_in_use;
use super::load::load;
use super::pointer;
use super::{Failed, Outcome, set_flavor};
use crate::checking::{self, at, problem, with_fix};
use crate::circles::import_circle;
use crate::declare::shown;
use crate::errors::StartupError;
use crate::host::{App, seal, want_atlas};
use crate::imports::report;

mod entries;

/// A problem, and its line for a terminal.
type Found = (String, Problem);

pub(super) fn check_app(py: Python<'_>, check: Check) -> Outcome {
    seal();
    want_atlas();
    let folder = check.target.folder();
    let folder = std::path::absolute(&folder).unwrap_or(folder);
    checking::start(&folder);
    set_flavor(py, &check.flavor)?;
    if check.imports {
        report::begin(py)?;
    }
    let loaded = load(py, &check.target);
    let mut found: Vec<Found> = checking::take().into_iter().map(plain).collect();
    let mut routes: Vec<(String, String, String)> = Vec::new();
    // Without --json the error that ended the load is printed as always.
    let mut ended = None;
    // Then it is not in `found`, but the answer that is kept has it too.
    let mut unprinted = None;
    match loaded {
        Ok(app) => {
            routes = app.call_method0("routes")?.extract()?;
            if check.imports {
                let listed = Config::open(&folder, &check.flavor, true).and_then(|mut config| config.lazy_imports());
                println!("{}\n", report::end(py, &folder, &listed.unwrap_or_default())?);
            }
            found.extend(app.get().findings().into_iter().map(of_finding));
            let unrun = app.get().unrun(py, true)?.into_iter();
            found.extend(unrun.map(|text| plain(problem("hook.unrun", text))));
            let unlisted = app.get().unlisted(py)?.into_iter();
            found.extend(unlisted.map(|text| plain(warning("hook.unlisted", text))));
            found.extend(versions(&app, &folder)?.into_iter().map(plain));
            found.extend(writing_queries(&app, &folder)?.into_iter().map(plain));
            found.extend(open_costs(&app, &folder)?.into_iter().map(plain));
            if let Err(error) = py.import("vector2._loop").and_then(|run| run.call_method1("check_locks", (&app,))) {
                found.push(plain(problem("lock.database", redacted(&error.value(py).to_string()))));
            }
            let said: Vec<String> = py.import("vector2._costs")?.call_method1("of_modules", (&app,))?.extract()?;
            found.extend(said.into_iter().map(|text| plain(problem("startup.app", redacted(&text)))));
            if let Some(atlas) = &app.get().atlas {
                found.extend(entries::of(atlas));
            }
        }
        Err(Failed::Raise(error)) if error.is_instance_of::<PyKeyboardInterrupt>(py) => {
            return Err(Failed::Raise(error));
        }
        Err(failed) => {
            let listed = matches!(&failed, Failed::Raise(error) if reported(py, error));
            if !listed {
                match check.json {
                    true => found.push(plain(of_failure(py, &failed, &folder))),
                    false => {
                        let one = plain(of_failure(py, &failed, &folder));
                        // The path of a circle is not in the traceback's words.
                        if one.1.code.starts_with("circle.") {
                            eprintln!("{}", one.0);
                        }
                        unprinted = Some(one);
                        ended = Some(failed);
                    }
                }
            }
            // The settings can be looked at although the app did not load.
            if let Ok(config) = Config::open(&folder, &check.flavor, true) {
                let findings = v2_config::rules::check_unloaded(&config);
                found.extend(findings.into_iter().map(of_finding));
            }
        }
    }
    if let Err(error) = commands_in_use(py, &folder, &check.flavor) {
        let text = redacted(&error.value(py).to_string());
        // The load says the same when it failed at the modules.
        if !found.iter().chain(&unprinted).any(|(_, one)| one.text == text) {
            found.push(plain(problem("module.command", text)));
        }
    }
    // Also when the app did not load: this may be why.
    for old in super::module_env(py)?.behind() {
        found.push(plain(with_fix(warning("module.version", old.text()), v2_cli::modules::UPDATE.into())));
    }
    // What the app printed while it was imported comes first.
    let flushed = py
        .import("sys")
        .and_then(|sys| sys.getattr("stdout")?.call_method0("flush"));
    if let Err(error) = flushed {
        error.print(py);
    }
    let raised = ended.as_ref().and_then(|failed| match failed {
        Failed::Raise(error) => Some(error),
        Failed::Say(_) => None,
    });
    pointer::point(py, raised, &folder, found.iter_mut().chain(&mut unprinted));
    // One mistake in a model is found at each function that uses it. Once the line of the
    // mistake itself is known, they are the same.
    let mut said = std::collections::HashSet::new();
    found.retain(|(line, one)| said.insert((line.clone(), one.text.clone())));
    let errors = found.iter().filter(|(_, one)| one.level == Level::Error).count();
    // Every problem says why and how to get out. The lines for the terminal are made already.
    for (_, problem) in found.iter_mut().chain(&mut unprinted) {
        v2_advisor::complete(problem);
    }
    let answer = answer(found.iter().chain(&unprinted))?;
    keep(&folder, &answer);
    if check.graph {
        println!("{}", checking::mermaid());
    }
    match check.json {
        // One line, the last one. A line of the app may have no end of its own.
        true => println!("\n{answer}"),
        false => print_text(&routes, &found, errors, ended.is_some()),
    }
    match ended {
        Some(failed) => Err(failed),
        None => Ok(i32::from(errors > 0)),
    }
}

fn warning(code: &str, text: String) -> Problem {
    let mut one = problem(code, text);
    one.level = Level::Warning;
    one
}

/// The versions that a `@db` function compares without a lock before it writes.
/// Nothing to look at without the database module.
fn versions(app: &Bound<'_, App>, folder: &Path) -> PyResult<Vec<Problem>> {
    let py = app.py();
    // Only an app that uses the database has imported it, and an import here
    // would add its hooks.
    if !py.import("sys")?.getattr("modules")?.contains("vector2.db")? {
        return Ok(Vec::new());
    }
    let module = py.import("vector2.db.version_check")?;
    let locked: Vec<(usize, String, Vec<Py<PyAny>>)> = app.call_method0("_locked")?.extract()?;
    let classes: Vec<&Py<PyAny>> = locked.iter().flat_map(|(_, _, classes)| classes).collect();
    let found: Vec<(PathBuf, u32, String)> =
        module.call_method1("check", (app.call_method0("_units")?, classes))?.extract()?;
    Ok(at_lines("db.version", found, folder))
}

/// The `@query` routes that call a `@db` function that writes.
fn writing_queries(app: &Bound<'_, App>, folder: &Path) -> PyResult<Vec<Problem>> {
    let py = app.py();
    if !py.import("sys")?.getattr("modules")?.contains("vector2.db")? {
        return Ok(Vec::new());
    }
    let module = py.import("vector2.db.query_check")?;
    let found = module.call_method1("check", (app.call_method0("_units")?,))?.extract()?;
    Ok(at_lines("db.query", found, folder))
}

/// The open routes without `rate=` that send mail or ask AI.
fn open_costs(app: &Bound<'_, App>, folder: &Path) -> PyResult<Vec<Problem>> {
    let routes = app.get().open_without_rate();
    if routes.is_empty() {
        return Ok(Vec::new());
    }
    let module = app.py().import("vector2._costs")?;
    let found = module.call_method1("check", (app.call_method0("_units")?, routes))?.extract()?;
    Ok(at_lines("cost.public", found, folder))
}

/// Warnings of `(file, line, text)`.
fn at_lines(code: &str, found: Vec<(PathBuf, u32, String)>, folder: &Path) -> Vec<Problem> {
    let one = |(file, line, text): (PathBuf, u32, String)| {
        let file = file.strip_prefix(folder).unwrap_or(&file).display().to_string();
        at(warning(code, text), file, line, 1)
    };
    found.into_iter().map(one).collect()
}

/// The error that only says that the problems are listed.
fn reported(py: Python<'_>, error: &PyErr) -> bool {
    error.is_instance_of::<StartupError>(py) && error.value(py).to_string() == checking::REPORTED
}

/// What the settings say goes to standard output, what is wrong with the app to
/// the error stream. `ended`: the error of the load follows, so no sum is said.
fn print_text(routes: &[(String, String, String)], found: &[Found], errors: usize, ended: bool) {
    for (method, path, handler) in routes {
        println!("{method:<7} {path} -> {handler}");
    }
    for (line, one) in found {
        match one.code.starts_with("setting.") {
            true => println!("{line}"),
            false => eprintln!("{line}"),
        }
    }
    if ended {
        return;
    }
    // What is only told, such as a public route, is no warning.
    let warnings = found.iter().filter(|(_, one)| one.level == Level::Warning).count();
    match (errors, warnings) {
        (0, 0) => println!("ok"),
        (0, warnings) => println!("ok, {warnings} warning(s)"),
        (errors, _) => println!("{errors} problem(s)"),
    }
}

/// The problems as `--json` says them.
fn answer<'a>(found: impl Iterator<Item = &'a Found>) -> Result<String, Failed> {
    let answer = v2_studio_format::Check {
        format: FORMAT,
        problems: found.map(|(_, one)| one.clone()).collect(),
    };
    serde_json::to_string(&answer).map_err(|error| Failed::Say(error.to_string()))
}

/// Leaves the answer in `.vector/`, where the tool for coding agents reads it.
/// A project that cannot be written to is checked all the same.
fn keep(folder: &Path, answer: &str) {
    let kept = private_folder(folder, "")
        .and_then(|home| replace(&home.join("check.json"), answer, 0o600));
    if let Err(error) = kept {
        eprintln!("warning: the problems are not kept for coding agents: {error}");
    }
}

fn plain(problem: Problem) -> Found {
    (checking::line_of(&problem), problem)
}

/// A broken rule of a flavor. The terminal keeps the words it had.
fn of_finding(finding: Finding) -> Found {
    let line = finding.to_string();
    let text = format!(
        "{}: {} (flavor {})",
        finding.setting, finding.message, finding.flavor
    );
    let mut one = problem(&format!("setting.{}", finding.rule), text);
    if !finding.refused {
        one.level = Level::Warning;
    }
    // Such as `vector.toml line 4`.
    if let Some((file, number)) = finding.place.rsplit_once(" line ")
        && let Ok(number) = number.parse()
    {
        one = at(one, file.to_owned(), number, 1);
    }
    (line, one)
}

pub(super) fn redacted(text: &str) -> String {
    v2_config::redact::redact(text).into_owned()
}

/// Why the app did not load, with the line of the app when the error has one.
pub(super) fn of_failure(py: Python<'_>, failed: &Failed, folder: &Path) -> Problem {
    let error = match failed {
        Failed::Say(text) => return problem("check.load", redacted(text)),
        Failed::Raise(error) => error,
    };
    if let Some(circle) = import_circle(py, error, folder) {
        return circle;
    }
    let text = redacted(&error.value(py).to_string());
    if error.is_instance_of::<PySystemExit>(py) {
        let text = format!("the app called exit while it was imported: {text}");
        return problem("check.exit", text);
    }
    if error.is_instance_of::<PySyntaxError>(py) {
        let value = error.value(py);
        let file: Option<PathBuf> = value.getattr("filename").and_then(|v| v.extract()).ok();
        let line: Option<u32> = value.getattr("lineno").and_then(|v| v.extract()).ok();
        let column: Option<u32> = value.getattr("offset").and_then(|v| v.extract()).ok();
        let one = problem("python.syntax", text);
        return match file {
            Some(file) => {
                let mut one = at(one, shown(&file, folder), line.unwrap_or(1), column.unwrap_or(1).max(1));
                let number = |key: &str| value.getattr(key).ok()?.extract::<u32>().ok();
                if let Some(place) = one.at.as_mut()
                    && number("end_lineno") == Some(place.line)
                {
                    place.end_column = number("end_offset").unwrap_or(0);
                }
                one
            }
            None => one,
        };
    }
    let one = match error.is_instance_of::<StartupError>(py) {
        true => problem("startup.app", text),
        false => {
            let name = error.get_type(py).qualname().map(|name| name.to_string());
            let name = name.unwrap_or_else(|_| "Error".into());
            problem("python.error", format!("{name}: {text}"))
        }
    };
    match last_line(py, error, folder) {
        Some((file, line)) => at(one, file, line, 1),
        None => one,
    }
}

/// The deepest line of the app's own files in the traceback.
fn last_line(py: Python<'_>, error: &PyErr, folder: &Path) -> Option<(String, u32)> {
    let mut walk = error.traceback(py).map(|trace| trace.into_any());
    let mut found = None;
    while let Some(current) = walk {
        let file: Option<PathBuf> = current
            .getattr("tb_frame")
            .and_then(|frame| frame.getattr("f_code"))
            .and_then(|code| code.getattr("co_filename"))
            .and_then(|name| name.extract())
            .ok();
        let line: Option<u32> = current.getattr("tb_lineno").and_then(|v| v.extract()).ok();
        if let (Some(file), Some(line)) = (file, line)
            && file.starts_with(folder)
            && !file.components().any(|part| part.as_os_str() == "site-packages")
        {
            found = Some((shown(&file, folder), line));
        }
        walk = current
            .getattr("tb_next")
            .ok()
            .filter(|next| !next.is_none());
    }
    found
}
