//! `[shape] kind = "services"` with `vector2 run --service NAME`: which features
//! this process has, the object that stands for a contract of another service,
//! and what the module `remote` is told at the start.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict, PyList, PyTuple};
use v2_core::parent::Parent;
use v2_core::pulse::{Outcome, Request};
use v2_config::{Config, SERVICE_VARIABLE, ServiceSettings, Shape};
use v2_security::{Identity, Verified};

use super::asker::Asker;
use super::contract;
use super::late::Reached;
use super::steps::Steps;
use crate::declare::{ContractSpec, Features};
use crate::errors::{from_core, stop};
use crate::flows::Scope;

/// The part of a split app that this process is.
pub(crate) struct Part {
    pub name: String,
    services: Vec<ServiceSettings>,
    /// The contracts that this service gives.
    pub served: Vec<Offered>,
    /// The contracts of other services that are asked here.
    pub asked: Vec<Arc<ContractSpec>>,
    /// `(service, contract)`: a feature of the service names the feature of the
    /// contract in `needs`.
    pub allowed: Vec<(String, String)>,
    /// The app sends events, so a served command holds them until it commits.
    pub events: bool,
}

/// A contract that this service gives to others.
pub(crate) struct Offered {
    pub spec: Arc<ContractSpec>,
    /// The step of the start that makes the service.
    pub step: usize,
    /// The classes that it reaches, and its lazy objects.
    pub reached: Vec<Py<PyAny>>,
    pub late: Reached,
}

impl Part {
    /// The service that has this feature.
    pub fn service_of(&self, feature: &str) -> Option<&str> {
        let holds = |one: &&ServiceSettings| one.features.iter().any(|name| name == feature);
        self.services.iter().find(holds).map(|one| &*one.name)
    }

    /// Whether the feature runs in this process.
    pub fn has(&self, feature: &str) -> bool {
        self.service_of(feature) == Some(&self.name)
    }

    /// Who may call a contract that the feature `giver` gives.
    pub fn allow(&mut self, features: &Features<'_>, giver: &str, contract: &str) {
        for service in &self.services {
            let mut its = features.list.iter().map(|one| one.get());
            let asks = its.any(|one| {
                service.features.contains(&one.name) && one.needs.iter().any(|need| need == giver)
            });
            if asks && service.name != self.name {
                self.allowed.push((service.name.clone(), contract.into()));
            }
        }
    }
}

/// Reads which part this process is. None: the whole app runs here.
pub(super) fn part(config: &mut Config, shape: Shape, features: &Features<'_>) -> PyResult<Option<Part>> {
    let name = std::env::var(SERVICE_VARIABLE).ok().filter(|name| !name.is_empty());
    let services = config.services().map_err(from_core)?;
    if shape != Shape::Services {
        if let Some(name) = name {
            stop!("--service {name} needs [shape] kind = \"services\" in vector.toml");
        }
        return Ok(None);
    }
    for feature in &features.list {
        let feature = &feature.get().name;
        if !services.iter().any(|one| one.features.contains(feature)) {
            stop!("the feature {feature} is in no service. List it in one [services.NAME] features");
        }
    }
    for service in &services {
        let known = |name: &&String| !features.list.iter().any(|one| one.get().name == **name);
        if let Some(unknown) = service.features.iter().find(known) {
            stop!("[services.{}] names {unknown}, but the app has no such feature", service.name);
        }
    }
    let Some(name) = name else {
        return Ok(None);
    };
    if !services.iter().any(|one| one.name == name) {
        stop!("there is no [services.{name}] in vector.toml");
    }
    let workers = config.server().map_err(from_core)?.workers;
    if workers > 1 {
        // One process for each service: the used statements are known to it alone.
        stop!("a service runs with [server] workers = 1. Start more copies of it instead");
    }
    Ok(Some(Part {
        name,
        services,
        served: Vec::new(),
        asked: Vec::new(),
        allowed: Vec::new(),
        events: false,
    }))
}

/// One method of a contract of another service.
#[pyclass(frozen)]
pub(super) struct RemoteCall {
    spec: Arc<ContractSpec>,
    at: usize,
    #[pyo3(get)]
    service: String,
    /// `vector2._remote.send`
    send: Py<PyAny>,
}

#[pymethods]
impl RemoteCall {
    #[pyo3(signature = (*args, **kwargs))]
    fn __call__<'py>(
        slf: &Bound<'py, Self>,
        args: &Bound<'py, PyTuple>,
        kwargs: Option<&Bound<'py, PyDict>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let py = slf.py();
        let this = slf.get();
        let method = &this.spec.methods[this.at];
        let body = this.spec.outgoing(method, args, kwargs)?;
        this.send.bind(py).call1((slf, PyBytes::new(py, &body)))
    }

    #[getter]
    fn contract(&self) -> &str {
        &self.spec.name
    }

    #[getter]
    fn method(&self) -> &str {
        &self.spec.methods[self.at].name
    }

    #[getter]
    fn writes(&self) -> bool {
        self.spec.methods[self.at].writes
    }

    #[getter]
    fn flows(&self) -> bool {
        self.spec.methods[self.at].flows
    }

    /// One item of the flow that this method answers.
    fn item<'py>(&self, py: Python<'py>, json: &[u8]) -> PyResult<Bound<'py, PyAny>> {
        self.spec.incoming_item(py, &self.spec.methods[self.at], json)
    }

    fn answer<'py>(&self, py: Python<'py>, body: &[u8]) -> PyResult<Bound<'py, PyAny>> {
        self.spec.incoming_answer(py, &self.spec.methods[self.at], body)
    }
}

fn crosses(spec: &ContractSpec) -> PyResult<()> {
    if let Some(method) = spec.stays_here() {
        stop!(
            "{}.{method} answers a Flow of a type that cannot cross services. Use an @event dataclass, \
             str, int or bool.",
            spec.name
        );
    }
    Ok(())
}

/// The object that is injected for a contract of `service`.
pub(super) fn object(py: Python<'_>, spec: &Arc<ContractSpec>, service: &str) -> PyResult<Py<PyAny>> {
    crosses(spec)?;
    let send = py.import("vector2._remote")?.getattr("send")?;
    let (object, methods) = contract::empty(py, spec)?;
    for (at, method) in spec.methods.iter().enumerate() {
        let call = RemoteCall {
            spec: spec.clone(),
            at,
            service: service.into(),
            send: send.clone().unbind(),
        };
        methods.set_item(&method.name, Bound::new(py, call)?)?;
    }
    Ok(object.unbind())
}

/// What `vector2._remote.start` gets: `(name, [(service, [url])], {contract:
/// object to run}, described contracts, [(service, contract)], events)`.
pub(super) fn told<'py>(py: Python<'py>, part: &Part, steps: &Bound<'py, Steps>) -> PyResult<Bound<'py, PyTuple>> {
    let services = part.services.iter();
    let services = services.map(|one| (one.name.clone(), one.urls.clone()));
    let objects = PyDict::new(py);
    let mut described = serde_json::Map::new();
    // Taken out first: Python runs below, and may ask for these values.
    let values = steps.get().made();
    let found: Vec<Py<PyAny>> = part.served.iter().map(|one| values[one.step].clone_ref(py)).collect();
    drop(values);
    let late = steps.get().late.as_ref();
    for (Offered { spec, reached, late: needs, .. }, service) in part.served.iter().zip(&found) {
        crosses(spec)?;
        // Values do not travel by reference here, so no copy is made as in dev.
        let made = contract::make(spec, service.bind(py), reached, false, part.events)?;
        // With what `vector2._late.ready` waits for before a call.
        let gate = late.filter(|_| !needs.is_empty()).map(|(set, _)| set.of(needs));
        objects.set_item(&spec.name, (made, gate))?;
        described.insert(spec.name.clone(), spec.describe());
    }
    for spec in &part.asked {
        described.insert(spec.name.clone(), spec.describe());
    }
    let described = serde_json::Value::Object(described).to_string();
    let allowed = PyList::new(py, part.allowed.iter().map(|(a, b)| (a, b)))?;
    (part.name.clone(), services.collect::<Vec<_>>(), objects, described, allowed, part.events)
        .into_pyobject(py)
}

/// What the calls of one route or work to another service carry, fixed at the
/// start. Only a service of a split app has it.
pub(super) struct Carry {
    /// Whose row rules count there: `route:PERMISSION`, `route:` or `own`.
    pub tag: String,
    /// `[limits] request_deadline`, for a run without an end of its own.
    pub deadline: std::time::Duration,
}

/// The events of a call of another service: of its tenant, and held until the
/// command has committed.
#[pyfunction]
pub(crate) fn remote_scope(tenant: &str, user: &str) -> Scope {
    let tenant = (!tenant.is_empty()).then(|| tenant.into());
    Scope::new(tenant, false, true).of(user.into(), None)
}

/// The asker of a call of another service, for the modules that say `caller =
/// true`. A negative `seconds`: no end of its own, as for a stream. Without it they would take the call for the app's own work. It is
/// never a full account: the statement does not say that.
#[pyfunction]
pub(crate) fn remote_asker(tenant: String, user: String, permissions: Vec<String>, seconds: f64, depth: u8) -> PyResult<Asker> {
    let identity = Identity::new(tenant, user, permissions.clone(), Some(permissions));
    let until = (seconds >= 0.0).then(|| Instant::now() + Duration::from_secs_f64(seconds.min(31_536_000.0)));
    Asker::open(Verified::new(Arc::new(identity)), depth, until)
}

/// The record of one call of another service, and the trace that calls made
/// from it carry on.
#[pyclass(frozen, module = "vector2._engine")]
pub(crate) struct Served {
    request: Mutex<Option<Request>>,
    /// The `traceparent` for calls made while this one runs.
    #[pyo3(get)]
    trace: String,
}

#[pymethods]
impl Served {
    /// Without this the record says that the call was cancelled.
    fn finish(&self, failed: bool) {
        if let Some(request) = self.request.lock().unwrap_or_else(PoisonError::into_inner).take() {
            request.finish(Some(if failed { 500 } else { 200 }), Outcome::Completed);
        }
    }
}

/// Opens the record of `name` (`Contract.method`) below the position that the
/// signed statement names. A text that is not a `traceparent` starts a new trace.
/// Without Pulse the text goes on as it came.
#[pyfunction]
pub(crate) fn remote_served(traceparent: &str, name: &str) -> Served {
    let from = Parent::parse(traceparent.as_bytes());
    let request = super::doors::served_pulse().map(|pulse| pulse.start_served(name, from));
    let trace = match &request {
        Some(request) => request.trace().context(),
        None => from,
    };
    Served {
        request: Mutex::new(request),
        trace: trace.map_or_else(String::new, |one| one.to_text()),
    }
}

#[pyfunction]
pub(crate) fn remote_asker_end(asker: &Bound<'_, Asker>) {
    asker.get().end();
}
