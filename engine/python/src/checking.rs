//! `vector2 check`: what is wrong is collected, so one run shows all of it.
//! Its shape is that of `v2-studio-format`, which editors read.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use pyo3::prelude::*;
use v2_circles::{Graph, Kind};
use v2_studio_format::{Fix, Level, Place, Problem};

use crate::declare::place_of;
use crate::errors::StartupError;

/// Set once, by `vector2 check`, before the app is imported.
static CHECKING: AtomicBool = AtomicBool::new(false);
static FOUND: Mutex<Vec<Problem>> = Mutex::new(Vec::new());
/// What needs what, for `vector2 check --graph`.
static GRAPHS: Mutex<Vec<(Kind, Graph)>> = Mutex::new(Vec::new());

fn found() -> MutexGuard<'static, Vec<Problem>> {
    FOUND.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn start(folder: &Path) {
    let _ = FOLDER.set(folder.to_path_buf());
    CHECKING.store(true, Relaxed);
}

/// Whether the app is only being looked at.
pub(crate) fn active() -> bool {
    CHECKING.load(Relaxed)
}

pub(crate) fn report(problem: Problem) {
    found().push(problem);
}

pub(crate) fn take() -> Vec<Problem> {
    std::mem::take(&mut *found())
}

/// Kept only while the app is looked at.
pub(crate) fn graph(kind: Kind, graph: Graph) {
    if active() {
        GRAPHS.lock().unwrap_or_else(PoisonError::into_inner).push((kind, graph));
    }
}

pub(crate) fn mermaid() -> String {
    v2_circles::mermaid(&GRAPHS.lock().unwrap_or_else(PoisonError::into_inner))
}

/// The folder of the app, which places are written from.
static FOLDER: OnceLock<PathBuf> = OnceLock::new();

/// Where `object` is written: file, line and column.
pub(crate) fn place(object: &Bound<'_, PyAny>) -> Option<(String, u32, u32)> {
    place_of(object, FOLDER.get()?)
}

/// The text of the error that ends a load whose problems are reported already.
pub(crate) const REPORTED: &str = "the app has the problems that are listed";

/// In `vector2 check`, a mistake in the wiring of one handler or contract is
/// reported at the line of `object`, and the check goes on. In every other
/// command, and for any other error, it is given back to stop at once.
pub(crate) fn keep(
    failed: &mut bool,
    error: PyErr,
    object: &Bound<'_, PyAny>,
) -> PyResult<()> {
    let py = object.py();
    if !active() || !error.is_instance_of::<StartupError>(py) {
        return Err(error);
    }
    let text = v2_config::redact::redact(&error.value(py).to_string()).into_owned();
    let mut one = problem("startup.app", text);
    if let Some((file, line, column)) = place(object) {
        one = at(one, file, line, column);
    }
    report(one);
    *failed = true;
    Ok(())
}

/// Ends the load when `keep` reported something: what would come after it would
/// be a guess.
pub(crate) fn stop_if(failed: bool) -> PyResult<()> {
    match failed {
        true => Err(StartupError::new_err(REPORTED)),
        false => Ok(()),
    }
}

/// An error without a place.
pub(crate) fn problem(code: &str, text: String) -> Problem {
    Problem {
        code: code.into(),
        level: Level::Error,
        text,
        at: None,
        fix: None,
        why: None,
        ideas: Vec::new(),
    }
}

/// An error at a line of a file, with what to do.
pub(crate) fn at(mut problem: Problem, file: String, line: u32, column: u32) -> Problem {
    problem.at = Some(Place { file, line, column, end_column: 0 });
    problem
}

pub(crate) fn with_fix(mut problem: Problem, text: String) -> Problem {
    problem.fix = Some(Fix {
        text,
        edits: Vec::new(),
    });
    problem
}

/// One line for a terminal or a startup error: `file:line: error: text. Fix`.
pub(crate) fn line_of(problem: &Problem) -> String {
    let level = match problem.level {
        Level::Error => "error",
        Level::Warning => "warning",
        Level::Info | Level::Unknown => "info",
    };
    let place = problem.at.as_ref().map_or_else(String::new, |place| {
        format!("{}:{}: ", place.file, place.line)
    });
    let text = &problem.text;
    if problem.ideas.is_empty() {
        let fix = problem.fix.as_ref();
        let fix = fix.map_or_else(String::new, |fix| format!(". {}", fix.text));
        return format!("{place}{level}: {text}{fix}");
    }
    let why = problem.why.as_deref().unwrap_or_default();
    let ideas: String = problem.ideas.iter().map(|idea| format!("\n  idea: {}", idea.text)).collect();
    format!("{place}{level}: {text}\n  why: {why}{ideas}")
}
