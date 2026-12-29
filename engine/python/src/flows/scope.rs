//! The tenant of one request, and the events that it holds until it commits.
//!
//! `vector2._loop` puts it in a context variable, so a task that the request
//! left behind still has its tenant. As the exit of the handler's scope it
//! comes after what the modules and `@around` put around the handler, so it
//! sees a failed commit.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use pyo3::exceptions::PyRuntimeError;
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;

use super::event::{Event, Item, Key};

/// The most events of one request that wait for its commit.
const HELD: usize = 1024;

/// The tenant, user and account of a caller.
pub(super) type Who = (Arc<str>, Arc<str>, Option<[u8; 32]>);

struct Held {
    event: Arc<Event>,
    key: Key,
    item: Arc<Item>,
}

struct State {
    /// None: send at once.
    held: Option<Vec<Held>>,
    /// The handler returned normally.
    returned: bool,
}

#[pyclass(frozen, module = "vector2._engine")]
pub(crate) struct Scope {
    pub(super) tenant: Option<Arc<str>>,
    /// The user and account of the caller, for the key of a `@state`.
    user: (Arc<str>, Option<[u8; 32]>),
    /// A query: it may not send.
    pub(super) reads_only: bool,
    state: Mutex<State>,
}

impl Scope {
    pub fn new(tenant: Option<Arc<str>>, reads_only: bool, holds: bool) -> Self {
        let held = holds.then(Vec::new);
        Self {
            tenant,
            user: (Arc::from(""), None),
            reads_only,
            state: Mutex::new(State {
                held,
                returned: false,
            }),
        }
    }

    /// Who the request is of, besides its tenant.
    pub(crate) fn of(mut self, user: Arc<str>, account: Option<[u8; 32]>) -> Self {
        self.user = (user, account);
        self
    }

    /// The tenant, user and account. None without a tenant.
    pub(super) fn who(&self) -> Option<Who> {
        let tenant = self.tenant.clone()?;
        Some((tenant, self.user.0.clone(), self.user.1))
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The tenant of the running request, when the app keeps one.
    pub(crate) fn tenant_here(py: Python<'_>) -> PyResult<Option<Arc<str>>> {
        Ok(current(py)?.and_then(|scope| scope.get().tenant.clone()))
    }

    /// Whether what is sent now waits for the commit.
    pub(super) fn holds(&self) -> bool {
        self.lock().held.is_some()
    }

    /// Keeps the event, or gives it back to be sent now.
    pub(super) fn keep(
        &self,
        event: &Arc<Event>,
        key: Key,
        item: Item,
    ) -> PyResult<Option<(Key, Item)>> {
        let mut state = self.lock();
        let Some(held) = &mut state.held else {
            return Ok(Some((key, item)));
        };
        if held.len() >= HELD {
            return Err(PyRuntimeError::new_err(format!(
                "one request holds {HELD} events at most until it commits. Send one event that \
                 covers them."
            )));
        }
        held.push(Held {
            event: event.clone(),
            key,
            item: Arc::new(item),
        });
        Ok(None)
    }
}

/// The scope of the running context, if it has one.
pub(super) fn current<'py>(py: Python<'py>) -> PyResult<Option<Bound<'py, Scope>>> {
    static VARIABLE: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
    let variable = VARIABLE.get_or_try_init(py, || {
        let found = py.import("vector2._flows")?.getattr("scope")?;
        PyResult::Ok(found.unbind())
    })?;
    let value = variable.bind(py).call_method0("get")?;
    Ok(value.cast_into::<Scope>().ok())
}

#[pymethods]
impl Scope {
    /// The handler returned normally.
    fn returned(&self) {
        self.lock().returned = true;
    }

    /// The scope of a command of a contract, which commits for itself.
    #[pyo3(name = "inner")]
    fn inner_scope(&self, writes: bool) -> Self {
        // A command that a query calls still cannot send.
        let reads_only = self.reads_only || !writes;
        Self::new(self.tenant.clone(), reads_only, !reads_only).of(self.user.0.clone(), self.user.1)
    }

    fn __enter__(slf: Py<Self>) -> Py<Self> {
        slf
    }

    /// Delivers after a good end, and drops everything otherwise. Never raises:
    /// the command is committed by now.
    fn __exit__(
        &self,
        py: Python<'_>,
        kind: &Bound<'_, PyAny>,
        _error: &Bound<'_, PyAny>,
        _trace: &Bound<'_, PyAny>,
    ) -> bool {
        let mut state = self.lock();
        let held = state.held.take();
        let good = kind.is_none() && state.returned;
        // Not locked while readers are woken.
        drop(state);
        for one in held.into_iter().flatten().filter(|_| good) {
            let sent = one.event.channels().send(&one.key, one.item);
            // A stop closed the channels: there is nobody to tell.
            if let Err(error) = sent
                && error != v2_flow::Refused::Closed
            {
                log(py, &one.event.name, &error.to_string());
            }
        }
        false
    }

    /// The request is over: what is left is dropped, and later sends go at once.
    fn end(&self) {
        let held = self.lock().held.take();
        drop(held);
    }
}

fn log(py: Python<'_>, event: &str, error: &str) {
    let written = py
        .import("logging")
        .and_then(|logging| logging.call_method1("getLogger", ("vector2",)))
        .and_then(|log| log.call_method1("error", ("an event %s was not sent: %s", event, error)));
    if let Err(failed) = written {
        failed.write_unraisable(py, None);
    }
}
