//! What modules send on their own threads, answers and log lines, and how the
//! asyncio thread takes it.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};

use pyo3::exceptions::PyRuntimeError;
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict};
use pyo3::wrap_pyfunction;
use v2_abi::Answer;

use crate::bridge::answers::{module_error, to_python};
use crate::bridge::made::{Held, Maker};
use crate::bridge::wake::Wake;
use super::faults;
use super::log_line;

/// Answers and log lines come on other threads; the loop reads them on its own
/// thread through a descriptor. Registered once per loop, and removed on close.
pub(crate) fn listen(running: &Bound<'_, PyAny>) -> PyResult<()> {
    let py = running.py();
    let wake = signal()?;
    let known = READER.lock().unwrap_or_else(PoisonError::into_inner);
    if known.as_ref().is_some_and(|known| known.bind(py).is(running)) {
        return Ok(());
    }
    // Not locked while Python runs.
    drop(known);
    let drain = wrap_pyfunction!(module_drain, py)?;
    // In an empty context: a reader keeps the one it was added in, and the first
    // call may come from a request, whose id every line of a module would get.
    let apart = py.import("contextvars")?.call_method0("Context")?;
    apart.call_method1("run", (running.getattr("add_reader")?, wake.fd(), drain))?;
    *READER.lock().unwrap_or_else(PoisonError::into_inner) = Some(running.clone().unbind());
    Ok(())
}

/// Lines of modules that wait for the asyncio thread. More go to standard error.
const LINES: usize = 1000;
static LOGGED: Mutex<Vec<(u32, String)>> = Mutex::new(Vec::new());
static LISTENING: AtomicBool = AtomicBool::new(false);

/// A line of a module, on any thread. It never waits for Python.
pub(super) fn log_line(level: u32, line: &str) {
    // A line can hold a value of `secrets.toml`, such as a password in an
    // address, and text of a client or of a peer.
    let line = log_line::sink_line(line);
    if level == v2_abi::level::ERROR {
        faults::of_line(&line);
    }
    if let (true, Some(wake)) = (LISTENING.load(Relaxed), WAKE.get()) {
        let mut logged = LOGGED.lock().unwrap_or_else(PoisonError::into_inner);
        if logged.len() < LINES {
            logged.push((level, line.into_owned()));
            drop(logged);
            wake.signal();
            return;
        }
    }
    match log_line::JSON.load(Relaxed) {
        true => eprintln!("{}", log_line::unhandled(level, &line)),
        false => eprintln!("{line}"),
    }
}

/// The id in `..., request 0123456789abcdef`.
fn named(line: &str) -> Option<&str> {
    let (_, id) = line.rsplit_once(", request ")?;
    (matches!(id.len(), 16 | 32) && id.bytes().all(|byte| byte.is_ascii_hexdigit())).then_some(id)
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
        // A line of a refused call names its request at its end.
        let given = PyDict::new(py);
        if let Some(id) = named(&line) {
            let extra = PyDict::new(py);
            extra.set_item("request_id", id)?;
            given.set_item("extra", extra)?;
        }
        log.call_method("log", (level, "%s", line), Some(&given))?;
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
    let woken = std::mem::take(&mut *SIGNALLED.lock().unwrap_or_else(PoisonError::into_inner));
    for future in woken {
        if let Err(error) = resolve(future.bind(py)) {
            error.write_unraisable(py, None);
        }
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
    if future.call_method0(intern!(py, "done"))?.is_truthy()? {
        return Ok(());
    }
    let hint = item.hint.as_ref().map(|hint| hint.bind(py));
    match into_value(py, item.answer, hint) {
        Ok(value) => future.call_method1(intern!(py, "set_result"), (value,)).map(drop),
        Err(error) => future.call_method1(intern!(py, "set_exception"), (error.value(py),)).map(drop),
    }
}

/// An answer that came later, waiting for the asyncio thread.
struct Ready {
    future: Py<PyAny>,
    answer: Answer,
    hint: Option<Py<PyAny>>,
}

static READY: Mutex<Vec<Ready>> = Mutex::new(Vec::new());

/// Keeps an answer for the asyncio thread, and wakes it. Any thread.
pub(super) fn ready(future: Py<PyAny>, answer: Answer, hint: Option<Py<PyAny>>) {
    let mut waiting = READY.lock().unwrap_or_else(PoisonError::into_inner);
    waiting.push(Ready {
        future,
        answer,
        hint,
    });
    drop(waiting);
    if let Some(wake) = WAKE.get() {
        wake.signal();
    }
}

/// Futures that only have to be woken: a flow of a module has items.
static SIGNALLED: Mutex<Vec<Py<PyAny>>> = Mutex::new(Vec::new());

/// Any thread, without the GIL.
pub(crate) fn signalled(future: Py<PyAny>) {
    SIGNALLED.lock().unwrap_or_else(PoisonError::into_inner).push(future);
    if let Some(wake) = WAKE.get() {
        wake.signal();
    }
}

fn resolve(future: &Bound<'_, PyAny>) -> PyResult<()> {
    let py = future.py();
    if !future.call_method0(intern!(py, "done"))?.is_truthy()? {
        future.call_method1(intern!(py, "set_result"), (py.None(),))?;
    }
    Ok(())
}

/// Lines of modules are taken until `quiet`.
pub(super) fn open_log() {
    LISTENING.store(true, Relaxed);
}

/// Writes what is left, and takes the reader away from its loop.
pub(super) fn quiet(py: Python<'_>) {
    LISTENING.store(false, Relaxed);
    if let Err(error) = write_lines(py) {
        error.write_unraisable(py, None);
    }
    let reader = READER.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let (Some(reader), Some(wake)) = (reader, WAKE.get()) {
        let _ = reader.bind(py).call_method1("remove_reader", (wake.fd(),));
    }
}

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
    // A `Maker` as the type: the cells wait for it, and are not made into values here.
    if answer.shape() == v2_abi::shape::CELL && hint.is_some_and(|hint| hint.cast::<Maker>().is_ok()) {
        return Ok(Py::new(py, Held(answer))?.into_bound(py).into_any());
    }
    answer_value(py, &answer, hint)
}

/// Bytes stay bytes; a cell goes to the type the caller asked for.
pub(super) fn answer_value<'py>(py: Python<'py>, answer: &Answer, hint: Option<&Bound<'py, PyAny>>) -> PyResult<Bound<'py, PyAny>> {
    match answer.shape() {
        v2_abi::shape::BYTES => Ok(PyBytes::new(py, answer.bytes()).into_any()),
        v2_abi::shape::CELL => to_python(py, answer.cell(), hint),
        _ => Ok(py.None().into_bound(py)),
    }
}
