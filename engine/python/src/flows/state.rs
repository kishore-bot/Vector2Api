//! `@state`: one computation for all readers of a key. The key is the method,
//! the tenant (always), the user (unless `shared`) and the arguments.

use std::sync::Arc;

use pyo3::exceptions::PyRuntimeError;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyTuple};
use v2_flow::{Hub, Refused, Setting};

use super::event::{Item, Why};
use super::read::Flow;
use super::reading::{FlowReading, Of};
use super::scope;
use super::state_run::StateRun;
use crate::bridge::encode::Encoder;
use crate::declare::StateMethod;

/// The most bytes of one value as JSON.
pub(super) const VALUE_MAX: usize = 1 << 20;

#[derive(Clone, Hash, PartialEq, Eq)]
struct Key {
    state: u32,
    tenant: Arc<str>,
    user: Arc<str>,
    /// Tells apart two fixed tokens without a user name.
    account: Option<[u8; 32]>,
    args: Box<[u8]>,
}

/// The computations of one server.
pub(crate) struct States {
    hub: Hub<Key, Item, Why>,
    pub(super) encoder: Encoder,
    /// A module in use wants to know who calls.
    pub(super) asks: bool,
    /// Seconds for one run.
    pub(super) deadline: f64,
}

impl States {
    pub(crate) fn new(keys: usize, readers: usize, deadline: f64, asks: bool) -> Arc<Self> {
        // Only the newest value, and nothing is kept without a reader.
        let setting = Setting::default()
            .readers(readers)
            .bytes(2 * VALUE_MAX, |item: &Item| item.json.len())
            .latest()
            .only_while_read();
        let hub = Hub::new(setting, keys);
        Arc::new(Self { hub, encoder: Encoder::default(), asks, deadline })
    }

    /// At the stop of the app.
    pub(crate) fn close(&self) {
        self.hub.close_all();
    }

    pub(super) fn closed(&self) -> bool {
        self.hub.is_closed()
    }
}

/// A `@state` method of one object: called, it is the method.
#[pyclass(frozen, module = "vector2._engine", name = "State")]
pub(crate) struct BoundState {
    states: Arc<States>,
    spec: Arc<StateMethod>,
    number: u32,
    /// The method, bound to its object.
    method: Py<PyAny>,
}

impl BoundState {
    pub(crate) fn new(states: Arc<States>, spec: Arc<StateMethod>, number: u32, method: Py<PyAny>) -> Self {
        Self { states, spec, number, method }
    }
}

#[pymethods]
impl BoundState {
    #[pyo3(signature = (*args, **kwargs))]
    fn __call__<'py>(
        &self,
        args: &Bound<'py, PyTuple>,
        kwargs: Option<&Bound<'py, PyDict>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        self.method.bind(args.py()).call(args, kwargs)
    }

    /// The value now, and a new one after each event of `on`.
    #[pyo3(signature = (*args, **kwargs))]
    fn flow<'py>(
        &self,
        args: &Bound<'py, PyTuple>,
        kwargs: Option<&Bound<'py, PyDict>>,
    ) -> PyResult<FlowReading> {
        let (py, spec) = (args.py(), &self.spec);
        let scope = scope::current(py)?;
        let who = scope.as_ref().and_then(|scope| scope.get().who());
        let Some((tenant, user, account)) = who else {
            return Err(PyRuntimeError::new_err(format!(
                "{}.flow needs a tenant, and there is none here (a public route or a start hook). \
                 Call it in a request of a known caller.",
                spec.name
            )));
        };
        let (user, account) = match spec.shared {
            true => (Arc::from(""), None),
            false => (user, account),
        };
        // By the names of the signature and with the defaults, so equal calls
        // are one key.
        let signature = py.import("inspect")?.call_method1("signature", (self.method.bind(py),))?;
        let given = signature.call_method("bind", args, kwargs)?;
        given.call_method0("apply_defaults")?;
        let values = given.getattr("args")?.cast_into::<PyTuple>()?;
        let key = Key {
            state: self.number,
            tenant: tenant.clone(),
            user: user.clone(),
            account,
            args: self.states.encoder.encode(values.as_any())?.into(),
        };
        let (reader, producer) = match self.states.hub.share(&key) {
            Ok(joined) => joined,
            // The app stops.
            Err(Refused::Closed) => return Ok(FlowReading::new(None, false, Some(Of::State(spec.clone())))),
            Err(error) => {
                let unavailable = py.import("vector2.errors")?.getattr("Unavailable")?;
                let text = format!("{}: {error}", spec.name);
                return Err(PyErr::from_value(unavailable.call1((text,))?));
            }
        };
        if let Some(producer) = producer {
            // Attached before the first run, so no event between is lost.
            let mut events = Vec::with_capacity(spec.on.len());
            for flow in &spec.on {
                match flow.bind(py).cast::<Flow>()?.get().join(py)? {
                    Some(reader) => events.push(reader),
                    None => {
                        producer.finish();
                        return Ok(FlowReading::new(Some(reader), false, Some(Of::State(spec.clone()))));
                    }
                }
            }
            // The first reader may change what it passed afterwards.
            let values = py.import("copy")?.call_method1("deepcopy", (values,))?;
            let run = StateRun::new(
                self.states.clone(),
                self.method.clone_ref(py),
                values.cast_into::<PyTuple>()?.unbind(),
                (tenant, user),
                spec.clone(),
                events,
                producer,
            );
            py.import("vector2._state")?.call_method1("start", (run,))?;
        }
        Ok(FlowReading::new(Some(reader), false, Some(Of::State(spec.clone()))))
    }
}
