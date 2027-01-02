//! `Upload.save`: the file goes from the engine to the module `storage` without
//! becoming a Python object. A thread of its own reads it piece by piece and
//! waits for the module, so neither the loop nor the network thread waits. A
//! bound of saves run at once, and one more waits in [`Queue`].

use std::fs::File;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, mpsc};

use pyo3::exceptions::PyRuntimeError;
use pyo3::prelude::*;
use v2_abi::{Answer, Cell, Value};
use v2_loader::Set;

use super::collect::Body;
use super::queue::{Queue, Refused};
use crate::host::{Asker, delivery, modules, with_asker_args};

const PIECE: usize = 64 * 1024;
/// The saves of one worker that run at once, each with a thread.
const AT_ONCE: usize = 32;
/// Those of one tenant: no more than `storage` takes of one tenant at once, so a
/// save that waits is not refused.
const OF_TENANT: usize = 8;
/// The saves that wait for a place. Each is awaited by a handler.
const WAITING: usize = 4096;

static SAVES: Queue = Queue::new(AT_ONCE, OF_TENANT, WAITING);

/// The bytes of one `Upload`.
#[pyclass(frozen, module = "vector2._engine")]
pub(crate) struct UploadBody {
    pub(crate) body: Body,
    pub(crate) size: usize,
}

/// Set when the future of a save is cancelled: the file is then thrown away.
#[pyclass(frozen)]
struct Stop(Arc<AtomicBool>);

#[pymethods]
impl Stop {
    fn __call__(&self, future: &Bound<'_, PyAny>) -> PyResult<()> {
        if future.call_method0("cancelled")?.is_truthy()? {
            self.0.store(true, Relaxed);
            SAVES.leave(&self.0);
        }
        Ok(())
    }
}

fn text(text: &str) -> Result<Cell<'_>, String> {
    Cell::text(text).map_err(|_| "a text is too long".to_owned())
}

/// The three services, and who asks.
struct Target {
    set: Arc<Set>,
    begin: u32,
    write: u32,
    end: u32,
    entry: String,
    handle: u64,
    tenant: String,
    user: String,
    permissions: Vec<String>,
    limited: bool,
}

impl Target {
    /// Calls `service` with `[entry, asker, rest...]` and waits for its answer.
    fn ask(&self, service: u32, rest: &[Cell<'_>]) -> Result<Answer, String> {
        let permissions: Vec<&str> = self.permissions.iter().map(String::as_str).collect();
        let asker = Some((self.handle, &*self.tenant, &*self.user, &permissions[..], self.limited));
        let (answered, answer) = mpsc::channel();
        let done = Box::new(move |found| {
            let _ = answered.send(found);
        });
        with_asker_args(&self.entry, asker, rest, |args| self.set.call_with_cancel(service, args, done))
            .map_err(|()| "too long".to_owned())?
            .map_err(|error| error.to_string())?;
        answer.recv().map_err(|_| "the module gave no answer".to_owned())
    }
}

/// Writes the whole body and closes the upload. The answer is that of the call
/// that failed, else that of `storage.end`.
fn run(target: &Target, path: &str, body: &UploadBody, stop: &AtomicBool) -> Result<Answer, String> {
    let begun = target.ask(target.begin, &[text(path)?])?;
    let upload = match (begun.status, begun.cell()) {
        (v2_abi::OK, Value::Int(upload)) => upload,
        _ => return Ok(begun),
    };
    let abort = || target.ask(target.end, &[Cell::int(upload), Cell::bool(false)]);
    // The handler may read its file while it is saved, so the save has a place of its own in it.
    let file = match &body.body {
        Body::Disk(file) => Some(own(file)),
        Body::Memory(_) => None,
    };
    let mut buffer = vec![0; PIECE];
    let mut at = 0;
    while at < body.size {
        let take = PIECE.min(body.size - at);
        let piece = match &body.body {
            Body::Memory(bytes) => &bytes[at..at + take],
            Body::Disk(_) => {
                let read = match &file {
                    Some(Ok(file)) => read_at(file, &mut buffer[..take], at as u64),
                    Some(Err(error)) => Err(error.kind().into()),
                    None => Err(std::io::ErrorKind::NotFound.into()),
                };
                if let Err(error) = read {
                    let _ = abort();
                    return Err(format!("the file of the upload cannot be read: {error}"));
                }
                &buffer[..take]
            }
        };
        if stop.load(Relaxed) {
            return abort();
        }
        let cell = Cell::bytes(piece).map_err(|_| "a piece is too long".to_owned());
        let written = cell.and_then(|cell| target.ask(target.write, &[Cell::int(upload), cell]));
        match written {
            Ok(answer) if answer.status == v2_abi::OK => at += take,
            failed => {
                let _ = abort();
                return failed;
            }
        }
    }
    target.ask(target.end, &[Cell::int(upload), Cell::bool(!stop.load(Relaxed))])
}

/// Unix reads at a place without moving that of the file.
#[cfg(unix)]
fn own(file: &Arc<File>) -> std::io::Result<Arc<File>> {
    Ok(file.clone())
}

#[cfg(unix)]
fn read_at(file: &File, into: &mut [u8], at: u64) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, into, at)
}

/// Windows moves the place of the file with each read, and the file object of the
/// handler shares that place: the save opens its own.
#[cfg(windows)]
fn own(file: &Arc<File>) -> std::io::Result<Arc<File>> {
    v2_beneath::reopen(file).map(Arc::new)
}

#[cfg(windows)]
use v2_beneath::read_at;

/// The future of `Upload.save` on the loop that runs.
#[pyfunction]
pub(crate) fn upload_save<'py>(
    py: Python<'py>,
    body: Py<UploadBody>,
    entry: &str,
    asker: Option<PyRef<'py, Asker>>,
    path: String,
) -> PyResult<Bound<'py, PyAny>> {
    let Some(asker) = asker else {
        return Err(PyRuntimeError::new_err(
            "save needs a signed-in caller, because files belong to a customer. Call it from a handler with allow=, \
             not from one with public=True",
        ));
    };
    let set = modules::current()?;
    let service = |name: &str| {
        let target = modules::target(&set, name, entry)?;
        modules::not_private(&set, target, name)?;
        PyResult::Ok(target)
    };
    let target = Target {
        begin: service("storage.begin/1")?,
        write: service("storage.write/1")?,
        end: service("storage.end/1")?,
        entry: entry.to_owned(),
        handle: asker.handle(),
        tenant: asker.tenant().to_owned(),
        user: asker.user().to_owned(),
        permissions: asker.permissions().map(str::to_owned).collect(),
        limited: asker.limited(),
        set: set.clone(),
    };
    let running = py.import("asyncio")?.call_method0("get_running_loop")?;
    let future = running.call_method0("create_future")?;
    delivery::listen(&running)?;
    let stop = Arc::new(AtomicBool::new(false));
    future.call_method1("add_done_callback", (Py::new(py, Stop(stop.clone()))?,))?;
    let waiting = future.clone().unbind();
    let content = body.get();
    // The thread needs no interpreter: it only reads and calls the module.
    let held = UploadBody {
        size: content.size,
        body: match &content.body {
            Body::Memory(bytes) => Body::Memory(bytes.clone()),
            Body::Disk(file) => Body::Disk(file.clone()),
        },
    };
    let stopped = stop.clone();
    let job = move || {
        let ran = panic::catch_unwind(AssertUnwindSafe(|| run(&target, &path, &held, &stopped)));
        let answer = ran.unwrap_or_else(|_| Err("the save broke".to_owned())).unwrap_or_else(|why| {
            v2_loader::write_log(v2_abi::level::ERROR, &format!("Upload.save failed: {why}"));
            v2_loader::failure(v2_abi::FAILED, "upload", &why)
        });
        delivery::ready(waiting, answer, None);
    };
    SAVES.run(asker.tenant(), stop, job).map_err(|refused| {
        PyRuntimeError::new_err(match refused {
            Refused::Full => "too many saves wait. Save fewer files at once".to_owned(),
            Refused::NoThread(error) => format!("no thread for the upload: {error}"),
        })
    })?;
    Ok(future)
}
