//! Modules of the running app. They are checked when the app is made, opened
//! when it starts (in each worker), and closed when it stops. Handlers call them
//! through `vector2._engine`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, RwLock};

use pyo3::exceptions::PyRuntimeError;
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyTuple};
use pyo3::wrap_pyfunction;
use v2_abi::Answer;
use v2_config::{Config, EntryKind};
use v2_loader::{KindEntry, Kinds, Loaded, Section, Set, Value, WebRoute, load_all};

use super::doors::{Engine, place_web, switched};
use crate::declare::Provided;
use crate::bridge::answers::{module_error, to_python};
use crate::bridge::cells::Args;
use crate::bridge::wake::Wake;
use crate::errors::{StartupError, from_core, stop};
use super::cancel::Dropped;

/// Most calls one module runs at once, in one worker.
const CALLS: usize = 4096;

/// What the app opens. Loaded and checked when the app is made; opened later.
pub(crate) struct Plan {
    loaded: Vec<Loaded>,
    sections: Vec<(String, Section)>,
    kinds: Kinds,
    /// A module in use says `caller = true`, so requests keep an asker.
    caller: bool,
    /// The `[[routes]]` of the modules in use.
    web: Vec<WebRoute>,
    /// The `[[provides]]` of the modules in use.
    provided: Vec<Provided>,
}

impl Plan {
    /// Reads `[modules]`, loads the named modules, reads their sections, entries and
    /// secrets, and checks them. Nothing is opened here, so `vector2 check` and the
    /// supervisor of workers use it too. None when no module is in use.
    ///
    /// # Errors
    /// A module is not installed, a kind names no module in use, or a module's
    /// library, table or settings are wrong.
    pub(crate) fn read(py: Python<'_>, config: &mut Config) -> PyResult<Option<Self>> {
        let names = config.module_names().map_err(from_core)?;
        let entries = config.entry_kinds();
        if names.is_empty() {
            if let Some(entry) = entries.first() {
                stop!(
                    "[{}] has kind = \"{}\", but no module is in [modules] use. Add it to use, or remove the kind.",
                    entry.path(),
                    entry.kind
                );
            }
            return Ok(None);
        }
        let loaded = load_all(&installed_root(py)?, &names).map_err(startup)?;
        let app_folder = std::path::absolute(&config.folder)
            .unwrap_or_else(|_| config.folder.clone())
            .display()
            .to_string();
        let mut sections = Vec::with_capacity(names.len());
        let mut web = Vec::new();
        for (module, name) in loaded.iter().zip(&names) {
            if !module.manifest.library {
                // No library, so it reads no settings of its own. The entries that name
                // it (its `kind`) carry the settings.
                sections.push((name.clone(), Section::empty()));
                continue;
            }
            let table = config.module_section(name);
            let path = table.as_ref().and_then(|table| table.get("path")).map(|value| value.as_str());
            web.extend(place_web(name, switched(config, name, module.manifest.routes.clone())?, path)?);
            let mut section = Section::from_table(table.as_ref());
            for secret in &module.manifest.secrets {
                if let Some(value) = config.secret(name, secret).map_err(from_core)? {
                    section.set(secret, Value::Text(value));
                }
            }
            // Every module gets the folder of the app and the flavor first, in every way
            // it is opened. The user cannot replace them.
            for key in ["folder", "flavor"] {
                if section.has(key) {
                    stop!("[{name}] has the key {key}. The engine sets {key} for every module, so rename it.");
                }
            }
            section.prepend("flavor", Value::Text(config.flavor.clone()));
            section.prepend("folder", Value::Text(app_folder.clone()));
            sections.push((name.clone(), section));
        }
        for entry in &entries {
            let Some(index) = names.iter().position(|name| *name == entry.kind) else {
                stop!(
                    "[{}] has kind = \"{}\", but {} is not in [modules] use. Add it to use, or remove the kind.",
                    entry.path(),
                    entry.kind,
                    entry.kind
                );
            };
            sections[index].1.add_entry(&entry.entry, entry_section(config, entry, &loaded[index])?);
        }
        let kinds = kinds_of(&entries);
        let provided = provided_of(&loaded, &names, &entries);
        for (module, (_, section)) in loaded.iter().zip(&sections) {
            module.check(section).map_err(startup)?;
        }
        let caller = loaded.iter().any(|module| module.manifest.caller);
        Ok(Some(Self {
            loaded,
            sections,
            kinds,
            caller,
            web,
            provided,
        }))
    }

    /// Whether a module in use wants the caller of each request.
    pub(crate) fn wants_caller(&self) -> bool {
        self.caller
    }

    /// The classes whose objects the modules in use give (`[[provides]]`).
    pub(crate) fn provided(&self) -> &[Provided] {
        &self.provided
    }

    /// Whether a module in use gives this service.
    pub(crate) fn gives(&self, service: &str) -> bool {
        let mut given = self.loaded.iter().flat_map(|one| &one.manifest.gives);
        given.any(|name| name == service)
    }

    /// The web paths that the modules in use answer (`[[routes]]`).
    pub(crate) fn web_routes(&self) -> &[WebRoute] {
        &self.web
    }
}

/// What each module provides, with the entries that are its own: those of its
/// kind, or for a module without a library the sections under its name.
fn provided_of(loaded: &[Loaded], names: &[String], entries: &[EntryKind]) -> Vec<Provided> {
    let mut found = Vec::new();
    for (module, name) in loaded.iter().zip(names) {
        let library = module.manifest.library;
        for spec in &module.manifest.provides {
            let own = entries
                .iter()
                .filter(|entry| entry.kind == *name || (!library && entry.section == *name));
            found.push(Provided {
                module: name.clone(),
                spec: spec.clone(),
                entries: own.map(|entry| entry.entry.clone()).collect(),
            });
        }
    }
    found
}

/// The values of one entry, with the secrets of its module.
fn entry_section(config: &Config, entry: &EntryKind, module: &Loaded) -> PyResult<Section> {
    let mut section = Section::from_table(Some(&entry.table));
    for secret in &module.manifest.secrets {
        if let Some(value) = config.secret(&entry.path(), secret).map_err(from_core)? {
            section.set(secret, Value::Text(value));
        }
    }
    Ok(section)
}

/// Every section that names a kind. Two sections may share an entry name; the
/// engine picks by the module that gives the service (see `Registry::find`).
fn kinds_of(entries: &[EntryKind]) -> Kinds {
    entries
        .iter()
        .map(|entry| KindEntry {
            entry: entry.entry.clone(),
            module: entry.kind.clone(),
            section: entry.path(),
        })
        .collect()
}

/// The folder of the installed `vector2` package. Modules live inside it.
pub(crate) fn installed_root(py: Python<'_>) -> PyResult<PathBuf> {
    let file = py.import("vector2")?.getattr("__file__")?.extract::<String>()?;
    Ok(Path::new(&file).parent().map_or_else(PathBuf::new, Path::to_path_buf))
}

fn startup(error: v2_loader::LoadError) -> PyErr {
    StartupError::new_err(error.to_string())
}

/// The set of this worker, while the app runs.
static CURRENT: RwLock<Option<Arc<Set>>> = RwLock::new(None);

/// The engine services of the set, while the app runs. Bound to the app and the network.
static ENGINE: RwLock<Option<Arc<Engine>>> = RwLock::new(None);

/// Opens the modules of `plan` for this worker. Called when the app starts.
pub(crate) fn open(py: Python<'_>, plan: Option<&Plan>) -> PyResult<()> {
    let Some(plan) = plan else {
        return Ok(());
    };
    v2_loader::set_sink(log_line);
    listen(&py.import("asyncio")?.call_method0("get_running_loop")?)?;
    LISTENING.store(true, Relaxed);
    let set = Set::open(&plan.loaded, &plan.sections, plan.kinds.clone(), CALLS);
    let set = set.map_err(|error| {
        // Writes the lines that say why, and takes the reader away again.
        close(py);
        startup(error)
    })?;
    let engine = Arc::new(Engine::new());
    set.bind_doors(engine.clone());
    *ENGINE.write().unwrap_or_else(PoisonError::into_inner) = Some(engine);
    *CURRENT.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(set));
    Ok(())
}

/// Closes the modules of this worker, in reverse order, and removes the reader of
/// the loop. Called when the app stops.
pub(crate) fn close(py: Python<'_>) {
    let set = CURRENT.write().unwrap_or_else(PoisonError::into_inner).take();
    *ENGINE.write().unwrap_or_else(PoisonError::into_inner) = None;
    // Closing waits for the threads of the modules. They never need Python.
    py.detach(move || drop(set));
    LISTENING.store(false, Relaxed);
    if let Err(error) = write_lines(py) {
        error.write_unraisable(py, None);
    }
    let reader = READER.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let (Some(reader), Some(wake)) = (reader, WAKE.get()) {
        let _ = reader.bind(py).call_method1("remove_reader", (wake.fd(),));
    }
}

/// The engine services of the open set, if any.
pub(super) fn engine() -> Option<Arc<Engine>> {
    ENGINE.read().unwrap_or_else(PoisonError::into_inner).clone()
}

/// Gives the runtime of the network thread to the engine services, so they can
/// drive the calls that wait. Called when the network thread starts.
pub(crate) fn attach_runtime(runtime: tokio::runtime::Handle) {
    if let Some(engine) = engine() {
        engine.attach(runtime);
    }
}

pub(super) fn current() -> PyResult<Arc<Set>> {
    let set = CURRENT.read().unwrap_or_else(PoisonError::into_inner).clone();
    set.ok_or_else(|| {
        PyRuntimeError::new_err(
            "no module is open here. Modules open when the app starts: app.run() or app.serve().",
        )
    })
}

/// Refuses a service that the app may not call by name. Used by `module_call` and
/// `module_ask` only: a handler of the app that the module set up still runs.
fn not_private(set: &Set, target: u32, service: &str) -> PyResult<()> {
    if set.is_private(target) {
        return Err(PyRuntimeError::new_err(format!(
            "{service} is private to its module. Other modules may use it; the app may not call it by name."
        )));
    }
    Ok(())
}

/// The service of a call, or the message that says which module to install.
pub(super) fn target(set: &Set, service: &str, entry: &str) -> PyResult<u32> {
    set.target(service, entry).map_err(|_| {
        let module = service.split(['.', '/']).next().unwrap_or(service);
        PyRuntimeError::new_err(format!(
            "{service} needs the module {module}. Run: vector2 install {module}"
        ))
    })
}

/// Calls a service that answers at once, and returns the value. A later answer is
/// an error: use `module_ask`.
#[pyfunction]
#[pyo3(signature = (service, args, returns = None, entry = ""))]
pub(crate) fn module_call<'py>(
    py: Python<'py>,
    service: &str,
    args: &Bound<'py, PyTuple>,
    returns: Option<Bound<'py, PyAny>>,
    entry: &str,
) -> PyResult<Bound<'py, PyAny>> {
    let set = current()?;
    let target = target(&set, service, entry)?;
    not_private(&set, target, service)?;
    let args = Args::read(args)?;
    let answer = args.with_cell(|cell| set.call_now(target, cell))?;
    let answer = answer.map_err(|error| module_error(py, error))?;
    answer_value(py, &answer, returns.as_ref())
}

/// Calls a service that may answer later. Awaiting it gives the value.
#[pyfunction]
#[pyo3(signature = (service, args, returns = None, entry = ""))]
pub(crate) fn module_ask<'py>(
    py: Python<'py>,
    service: &str,
    args: &Bound<'py, PyTuple>,
    returns: Option<Bound<'py, PyAny>>,
    entry: &str,
) -> PyResult<Bound<'py, PyAny>> {
    let running = py.import("asyncio")?.call_method0("get_running_loop")?;
    let set = current()?;
    let target = target(&set, service, entry)?;
    not_private(&set, target, service)?;
    let future = running.call_method0("create_future")?;
    listen(&running)?;
    let args = Args::read(args)?;
    let waiting = future.clone().unbind();
    let hint = returns.map(Bound::unbind);
    let started = args.with_cell(|cell| {
        set.call_with_cancel(
            target,
            cell,
            Box::new(move |answer| {
                READY
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(Ready {
                        future: waiting,
                        answer,
                        hint,
                    });
                if let Some(wake) = WAKE.get() {
                    wake.signal();
                }
            }),
        )
    })?;
    let cancel = started.map_err(|error| module_error(py, error))?;
    // Cancelling the future cancels the call in the module. An answer that comes
    // later is then dropped.
    if let Some(cancel) = cancel {
        future.call_method1("add_done_callback", (Py::new(py, Dropped::new(cancel))?,))?;
    }
    Ok(future)
}

/// Answers and log lines come on other threads; the loop reads them on its own
/// thread through a descriptor. Registered once per loop, and removed on close.
fn listen(running: &Bound<'_, PyAny>) -> PyResult<()> {
    let py = running.py();
    let wake = signal()?;
    let known = READER.lock().unwrap_or_else(PoisonError::into_inner);
    if known.as_ref().is_some_and(|known| known.bind(py).is(running)) {
        return Ok(());
    }
    // Not locked while Python runs.
    drop(known);
    let drain = wrap_pyfunction!(module_drain, py)?;
    running.call_method1("add_reader", (wake.fd(), drain))?;
    *READER.lock().unwrap_or_else(PoisonError::into_inner) = Some(running.clone().unbind());
    Ok(())
}

/// Lines of modules that wait for the asyncio thread. More go to standard error.
const LINES: usize = 1000;
static LOGGED: Mutex<Vec<(u32, String)>> = Mutex::new(Vec::new());
static LISTENING: AtomicBool = AtomicBool::new(false);

/// A line of a module, on any thread. It never waits for Python.
fn log_line(level: u32, line: &str) {
    if let (true, Some(wake)) = (LISTENING.load(Relaxed), WAKE.get()) {
        let mut logged = LOGGED.lock().unwrap_or_else(PoisonError::into_inner);
        if logged.len() < LINES {
            logged.push((level, line.to_owned()));
            drop(logged);
            wake.signal();
            return;
        }
    }
    // A line can hold a value of `secrets.toml`, such as a password in an address.
    eprintln!("{}", v2_config::redact::redact(line));
}

/// Gives the lines to the logging of Python, which hides secrets too.
fn write_lines(py: Python<'_>) -> PyResult<()> {
    let lines = std::mem::take(&mut *LOGGED.lock().unwrap_or_else(PoisonError::into_inner));
    if lines.is_empty() {
        return Ok(());
    }
    let log = py.import("logging")?.call_method1("getLogger", ("vector2",))?;
    for (level, line) in lines {
        let level = match level {
            v2_abi::level::ERROR => 40,
            v2_abi::level::WARN => 30,
            v2_abi::level::INFO => 20,
            _ => 10,
        };
        log.call_method1("log", (level, "%s", line))?;
    }
    Ok(())
}

/// Sets the futures of the answers that came. Called by the asyncio loop when the
/// descriptor is readable. One failing item does not stop the others.
#[pyfunction]
pub(crate) fn module_drain(py: Python<'_>) -> PyResult<()> {
    if let Some(wake) = WAKE.get() {
        wake.clear();
    }
    // A broken log handler must not cost an answer.
    if let Err(error) = write_lines(py) {
        error.write_unraisable(py, None);
    }
    let ready = std::mem::take(&mut *READY.lock().unwrap_or_else(PoisonError::into_inner));
    for item in ready {
        if let Err(error) = deliver(py, item) {
            error.write_unraisable(py, None);
        }
    }
    Ok(())
}

fn deliver(py: Python<'_>, item: Ready) -> PyResult<()> {
    let future = item.future.bind(py);
    if future.call_method0("done")?.is_truthy()? {
        return Ok(());
    }
    let hint = item.hint.as_ref().map(|hint| hint.bind(py));
    match into_value(py, item.answer, hint) {
        Ok(value) => future.call_method1("set_result", (value,)).map(drop),
        Err(error) => future.call_method1("set_exception", (error.value(py),)).map(drop),
    }
}

/// An answer that came later, waiting for the asyncio thread.
struct Ready {
    future: Py<PyAny>,
    answer: Answer,
    hint: Option<Py<PyAny>>,
}

static READY: Mutex<Vec<Ready>> = Mutex::new(Vec::new());

/// The loop that reads the answers, with its reader. Removed when the app closes.
static READER: Mutex<Option<Py<PyAny>>> = Mutex::new(None);

/// The descriptor that tells the asyncio thread that answers came. Made once.
static WAKE: OnceLock<Wake> = OnceLock::new();

fn signal() -> PyResult<&'static Wake> {
    if let Some(wake) = WAKE.get() {
        return Ok(wake);
    }
    let wake = Wake::new().map_err(|error| PyRuntimeError::new_err(error.to_string()))?;
    Ok(WAKE.get_or_init(|| wake))
}

fn into_value<'py>(py: Python<'py>, answer: Answer, hint: Option<&Bound<'py, PyAny>>) -> PyResult<Bound<'py, PyAny>> {
    let answer = v2_loader::into_result(answer).map_err(|error| module_error(py, error))?;
    answer_value(py, &answer, hint)
}

/// Bytes stay bytes; a cell goes to the type the caller asked for.
fn answer_value<'py>(py: Python<'py>, answer: &Answer, hint: Option<&Bound<'py, PyAny>>) -> PyResult<Bound<'py, PyAny>> {
    match answer.shape {
        v2_abi::shape::BYTES => Ok(PyBytes::new(py, answer.bytes()).into_any()),
        v2_abi::shape::CELL => to_python(py, answer.cell(), hint),
        _ => Ok(py.None().into_bound(py)),
    }
}
