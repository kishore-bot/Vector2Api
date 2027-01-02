//! `vector2 check --imports`: what each library costs, and which of them could wait. The
//! app is loaded with every library set aside, so one that is there afterwards was needed.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyTuple};

use super::listed::is_library;
use super::waiting::Waiting;
use crate::host::Libraries;

static ON: AtomicBool = AtomicBool::new(false);
/// Above zero while a library is imported or looked at: what that imports is not counted.
static DEPTH: AtomicUsize = AtomicUsize::new(0);
static SEEN: Mutex<Vec<Seen>> = Mutex::new(Vec::new());

/// Something about one library, as it happened.
enum Seen {
    /// An import of the app was set aside.
    Aside(String),
    Loaded {
        name: String,
        ms: f64,
        /// `file:line` in the app. None: no line of it was running.
        place: Option<String>,
    },
}

struct Row {
    library: String,
    ms: f64,
    /// None: it was not needed to make the app.
    needed: Option<String>,
    failed: Option<String>,
    /// How the list would name it.
    names: Vec<String>,
}

pub(super) fn on() -> bool {
    ON.load(Relaxed)
}

fn see(one: Seen) {
    SEEN.lock().unwrap_or_else(PoisonError::into_inner).push(one);
}

pub(super) fn set_aside(name: String) {
    if on() {
        see(Seen::Aside(name));
    }
}

fn first(name: &str) -> &str {
    name.split('.').next().unwrap_or(name)
}

/// `builtins.__import__` while the app is loaded.
#[pyclass(module = "vector2._engine", frozen)]
struct Watch {
    import: Py<PyAny>,
    libraries: Libraries,
}

/// Before the app is loaded.
pub(crate) fn begin(py: Python<'_>) -> PyResult<()> {
    ON.store(true, Relaxed);
    let builtins = py.import("builtins")?;
    let import = builtins.getattr("__import__")?.unbind();
    builtins.setattr("__import__", Watch { import, libraries: Libraries::of(py)? })
}

#[pymethods]
impl Watch {
    #[pyo3(signature = (*args, **named))]
    fn __call__<'py>(&self, args: &Bound<'py, PyTuple>, named: Option<&Bound<'py, PyDict>>) -> PyResult<Bound<'py, PyAny>> {
        let py = args.py();
        let import = self.import.bind(py);
        let name = args.get_item(0).and_then(|name| name.extract::<String>()).unwrap_or_default();
        // `from .part import x` stays inside its package.
        let level = args.get_item(4).ok().or(named.map(|named| named.get_item("level")).transpose()?.flatten());
        let near = level.is_some_and(|level| level.is_truthy().unwrap_or(false));
        if near || name.is_empty() || DEPTH.load(Relaxed) > 0 {
            return import.call(args, named);
        }
        // The questions import as well, and must not come here again.
        let below = Below::go();
        let known = py.import("sys")?.getattr("modules")?.contains(first(&name))?;
        if known || !is_library(py, &name)? {
            drop(below);
            return import.call(args, named);
        }
        let place = self.place(py)?;
        let start = Instant::now();
        let made = import.call(args, named);
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        see(Seen::Loaded { name, ms, place });
        made
    }
}

struct Below;

impl Below {
    fn go() -> Self {
        DEPTH.fetch_add(1, Relaxed);
        Self
    }
}

impl Drop for Below {
    fn drop(&mut self) {
        DEPTH.fetch_sub(1, Relaxed);
    }
}

impl Watch {
    /// The line of the app that needs the library now.
    fn place(&self, py: Python<'_>) -> PyResult<Option<String>> {
        let mut frame = py.import("sys")?.call_method1("_getframe", (0,))?;
        while !frame.is_none() {
            let file: String = frame.getattr("f_code")?.getattr("co_filename")?.extract()?;
            // An import that waited runs by itself: who used the name is one further.
            let aside = frame.getattr("f_globals")?.contains(Waiting::REACHED)?;
            if !aside && !self.libraries.has(&file) && Path::new(&file).is_file() {
                return Ok(Some(format!("{file}:{}", frame.getattr("f_lineno")?)));
            }
            frame = frame.getattr("f_back")?;
        }
        Ok(None)
    }
}

/// After it: the text. Loads what still waits, to measure it.
pub(crate) fn end(py: Python<'_>, folder: &Path, listed: &[String]) -> PyResult<String> {
    ON.store(false, Relaxed);
    let builtins = py.import("builtins")?;
    if let Ok(watch) = builtins.getattr("__import__")?.cast_into::<Watch>() {
        builtins.setattr("__import__", watch.get().import.bind(py))?;
    }
    let seen = std::mem::take(&mut *SEEN.lock().unwrap_or_else(PoisonError::into_inner));
    let mut asked: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut rows = Vec::new();
    for one in seen {
        let (name, loaded) = match one {
            Seen::Aside(name) => (name, None),
            Seen::Loaded { name, ms, place } => (name, Some((ms, place))),
        };
        let library = first(&name).to_owned();
        let names = asked.entry(library.clone()).or_default();
        if !names.contains(&name) {
            names.push(name);
        }
        if let Some((ms, place)) = loaded {
            let place = place.map_or("an annotation that the engine reads".to_owned(), |place| below(&place, folder));
            rows.push(Row { library, ms, needed: Some(place), failed: None, names: Vec::new() });
        }
    }
    for (library, names) in &asked {
        if !rows.iter().any(|row| row.library == *library) {
            rows.push(waited(py, library, names)?);
        }
    }
    for row in &mut rows {
        row.names = listed_as(py, &row.library, &asked[&row.library])?;
    }
    rows.sort_by(|a, b| b.ms.total_cmp(&a.ms));
    Ok(text(&rows, listed))
}

fn below(place: &str, folder: &Path) -> String {
    Path::new(place).strip_prefix(folder).map_or_else(|_| place.to_owned(), |short| short.display().to_string())
}

/// A library that the app did not need: it is loaded now.
fn waited(py: Python<'_>, library: &str, names: &[String]) -> PyResult<Row> {
    let importlib = py.import("importlib")?;
    let start = Instant::now();
    let failed = names.iter().find_map(|name| importlib.call_method1("import_module", (name,)).err());
    Ok(Row {
        library: library.to_owned(),
        ms: start.elapsed().as_secs_f64() * 1000.0,
        needed: None,
        failed: failed.map(|error| crate::values::redact(&error.to_string())),
        names: Vec::new(),
    })
}

/// The library itself, or, when many share its first name (`google`), what the app takes.
fn listed_as(py: Python<'_>, library: &str, names: &[String]) -> PyResult<Vec<String>> {
    let module = py.import("sys")?.getattr("modules")?.call_method1("get", (library,))?;
    let own = !module.is_none() && module.getattr_opt("__file__")?.is_some_and(|file| !file.is_none());
    Ok(if own { vec![library.to_owned()] } else { names.to_vec() })
}

fn text(rows: &[Row], listed: &[String]) -> String {
    if rows.is_empty() {
        return "The app imports no library of others.".to_owned();
    }
    let wide = rows.iter().map(|row| row.library.len()).max().unwrap_or(0);
    let on_it = |row: &Row| row.names.iter().all(|name| listed.iter().any(|one| super::listed::covers(one, name)));
    let mut lines = vec!["Libraries that the app imports, the slowest first:".to_owned()];
    let mut could: Vec<&str> = Vec::new();
    for row in rows {
        let said = match (&row.failed, &row.needed) {
            (Some(error), _) => format!("cannot be loaded: {error}"),
            (None, Some(place)) if on_it(row) => format!("in the list, but loaded at the start by {place}"),
            (None, Some(place)) => format!("needed at the start by {place}"),
            (None, None) if on_it(row) => "waits".to_owned(),
            (None, None) => {
                could.extend(row.names.iter().map(String::as_str));
                "could wait".to_owned()
            }
        };
        lines.push(format!("{:>8.0} ms  {:wide$}  {said}", row.ms, row.library));
    }
    if !could.is_empty() {
        let mut all: Vec<&str> = listed.iter().map(String::as_str).chain(could).collect();
        all.sort_unstable();
        // `google.cloud` stands for all below it. It comes first in this order.
        all.dedup_by(|below, above| super::listed::covers(above, below));
        lines.push(format!("\nTo let them wait, in vector.toml:\n[imports]\nlazy = {all:?}"));
        lines.push(
            "The first request that uses such a library waits for it. Leave out what every request needs, and \
             what does something by being imported, such as a plugin."
                .to_owned(),
        );
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::{Row, text};

    fn row(library: &str, ms: f64, needed: Option<&str>) -> Row {
        let names = vec![library.to_owned()];
        Row { library: library.into(), ms, needed: needed.map(str::to_owned), failed: None, names }
    }

    #[test]
    fn it_says_what_could_wait() {
        let rows = [row("pandas", 412.4, None), row("boto3", 95.0, None), row("yaml", 8.0, Some("a.py:4"))];
        let said = text(&rows, &["boto3".to_owned(), "yaml".to_owned()]);
        assert!(said.contains("     412 ms  pandas  could wait\n"), "{said}");
        assert!(said.contains("      95 ms  boto3   waits\n"), "{said}");
        assert!(said.contains("yaml    in the list, but loaded at the start by a.py:4\n"), "{said}");
        assert!(said.contains("lazy = [\"boto3\", \"pandas\", \"yaml\"]\n"), "{said}");
    }
}
