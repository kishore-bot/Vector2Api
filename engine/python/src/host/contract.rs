//! What is injected for a contract: an object with its methods and nothing
//! else. Made once at the start; a call looks nothing up in Rust.

use std::sync::Arc;

use pyo3::exceptions::{PyAttributeError, PyRuntimeError};
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict, PyTuple};

use super::direct;
use crate::declare::ContractSpec;

/// The object itself. Its methods lie in its `__dict__`.
#[pyclass(frozen, dict, module = "vector2")]
pub(crate) struct Contract {
    spec: Arc<ContractSpec>,
}

impl Contract {
    fn refuse(&self, what: &str, name: &str) -> PyErr {
        let offers: Vec<&str> = self.spec.methods.iter().map(|one| &*one.name).collect();
        PyAttributeError::new_err(format!(
            "{} is a contract, so {name} cannot be {what}. It offers: {}.",
            self.spec.name,
            offers.join(", ")
        ))
    }
}

#[pymethods]
impl Contract {
    /// Only called for a name that is not there.
    fn __getattr__(&self, name: &str) -> PyResult<Py<PyAny>> {
        Err(self.refuse("read", name))
    }

    fn __setattr__(&self, name: &str, _value: &Bound<'_, PyAny>) -> PyResult<()> {
        Err(self.refuse("set", name))
    }

    fn __delattr__(&self, name: &str) -> PyResult<()> {
        Err(self.refuse("deleted", name))
    }

    fn __repr__(&self) -> String {
        format!("contract {}", self.spec.name)
    }

    /// The arguments that another service sent for `method`.
    fn _incoming<'py>(&self, py: Python<'py>, method: &str, body: &[u8]) -> PyResult<Bound<'py, PyDict>> {
        self.spec.incoming(py, self.spec.method(method)?, body)
    }

    /// One item of the flow of `method`, for the service that asked.
    fn _item<'py>(&self, method: &str, value: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyBytes>> {
        let json = self.spec.outgoing_item(self.spec.method(method)?, value)?;
        Ok(PyBytes::new(value.py(), &json))
    }

    /// What `method` answered, for the service that asked.
    fn _outgoing<'py>(&self, method: &str, value: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyBytes>> {
        let json = self.spec.outgoing_answer(self.spec.method(method)?, value)?;
        Ok(PyBytes::new(value.py(), &json))
    }
}

/// One method of a contract.
#[pyclass(frozen)]
struct Call {
    spec: Arc<ContractSpec>,
    at: usize,
    /// The method of the service.
    target: Py<PyAny>,
    /// `vector2._loop.nested`
    nested: Py<PyAny>,
    /// The service reaches a module, so the call has a scope of its own.
    enter: bool,
    /// The app has events, and a query may not send them.
    events: bool,
    /// The flavor `dev`: values are copied as if the service were remote.
    check: Option<Py<Answer>>,
}

#[pymethods]
impl Call {
    #[pyo3(signature = (*args, **kwargs))]
    fn __call__<'py>(
        &self,
        args: &Bound<'py, PyTuple>,
        kwargs: Option<&Bound<'py, PyDict>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let py = args.py();
        let method = &self.spec.methods[self.at];
        let target = self.target.bind(py);
        let call = match self.check {
            None => target.call(args, kwargs)?,
            Some(_) => {
                // A name or a number that does not fit is left as it is, and
                // Python says what is wrong with it.
                let mut positional = method.values.iter().filter(|one| one.positional);
                let mut copies = Vec::with_capacity(args.len());
                for given in args.iter() {
                    copies.push(match positional.next() {
                        Some(value) => self.spec.argument(method, value, &given)?,
                        None => given,
                    });
                }
                let named = PyDict::new(py);
                for (name, given) in kwargs.into_iter().flatten() {
                    let text: String = name.extract()?;
                    match method.values.iter().find(|one| one.name == text) {
                        Some(value) => {
                            named.set_item(name, self.spec.argument(method, value, &given)?)?
                        }
                        None => named.set_item(name, given)?,
                    }
                }
                target.call(PyTuple::new(py, copies)?, Some(&named))?
            }
        };
        // A flow has the scope of a stream, and ends with the caller.
        if method.flows {
            let arguments = (call, self.enter, py.None(), py.None(), true);
            return self.nested.bind(py).call1(arguments);
        }
        // A command always goes through `nested`, which refuses it in `together`.
        if !self.enter && !self.events && self.check.is_none() && !method.writes {
            return Ok(call);
        }
        let check = self.check.as_ref().map(|check| check.clone_ref(py));
        self.nested
            .bind(py)
            .call1((call, self.enter, method.writes, check))
    }
}

/// The method of the service behind `object.name`, when `object` stands for a
/// contract and the call only hands on. None: `object` is no contract.
pub(super) fn behind<'py>(
    object: &Bound<'py, PyAny>,
    name: &str,
) -> PyResult<Option<Result<Bound<'py, PyAny>, &'static str>>> {
    if object.cast::<Contract>().is_err() {
        return Ok(None);
    }
    let held = object.getattr(name)?;
    let Ok(call) = held.cast::<Call>() else {
        return Ok(Some(Err("a call to another service, or a method that is replaced")));
    };
    let call = call.get();
    let method = &call.spec.methods[call.at];
    Ok(Some(if method.writes || method.flows {
        Err("the contract's method is a command or a flow")
    } else if call.check.is_some() {
        Err("in the flavor dev the contract copies and checks each value")
    } else {
        Ok(call.target.bind(object.py()).clone())
    }))
}

/// Copies what a method answered, after its scope has ended.
#[pyclass(frozen)]
struct Answer {
    spec: Arc<ContractSpec>,
    at: usize,
}

#[pymethods]
impl Answer {
    fn __call__<'py>(&self, value: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
        self.spec.answer(&self.spec.methods[self.at], value)
    }
}

/// An object with no methods yet.
pub(super) fn empty<'py>(py: Python<'py>, spec: &Arc<ContractSpec>) -> PyResult<(Bound<'py, PyAny>, Bound<'py, PyDict>)> {
    let object = Bound::new(py, Contract { spec: spec.clone() })?.into_any();
    let methods = object.getattr("__dict__")?.cast_into::<PyDict>();
    let methods = methods.map_err(|_| PyRuntimeError::new_err("a contract has no __dict__"))?;
    Ok((object, methods))
}

/// The object for one contract. `reached` are the classes that the service
/// reaches; `on_open` has loaded their `@db` functions by now.
pub(super) fn make<'py>(
    spec: &Arc<ContractSpec>,
    service: &Bound<'py, PyAny>,
    reached: &[Py<PyAny>],
    dev: bool,
    events: bool,
) -> PyResult<Bound<'py, PyAny>> {
    let py = service.py();
    let mut enter = false;
    for class in reached {
        enter |= direct::calls_modules(class.bind(py))?;
    }
    let nested = py.import("vector2._loop")?.getattr("nested")?;
    let (object, methods) = empty(py, spec)?;
    for (at, method) in spec.methods.iter().enumerate() {
        let answer = Answer {
            spec: spec.clone(),
            at,
        };
        let call = Call {
            spec: spec.clone(),
            at,
            target: service.getattr(&*method.name)?.unbind(),
            nested: nested.clone().unbind(),
            enter,
            events,
            // The items of a flow are not copied.
            check: (dev && !method.flows).then(|| Py::new(py, answer)).transpose()?,
        };
        methods.set_item(&method.name, Bound::new(py, call)?)?;
    }
    Ok(object)
}
