//! The steps that make the values of the graph, for the application or for one
//! request.

use std::sync::Arc;

use pyo3::exceptions::{PyRuntimeError, PyTypeError};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyString, PyTuple};
use v2_inject::{From, Kind, Plan, Step};

use super::{contract, reach, remote};
use crate::bridge::invoke;
use crate::declare::{ContractSpec, How, PyWorld, type_name};
use crate::errors::StartupError;

/// The values that exist, by number.
pub(crate) type Made = Vec<Py<PyAny>>;

/// A step of the plan with the Python objects that it works on.
pub(crate) struct Maker {
    pub(super) name: String,
    /// `Orders.store, Mailer.pool`, for messages.
    pub(super) used_by: String,
    source: Origin,
    names: Py<PyTuple>,
    arguments: Vec<From>,
    attributes: Vec<(Py<PyString>, From)>,
}

enum Origin {
    Ready(Py<PyAny>),
    List,
    Class(Py<PyAny>),
    Function(Py<PyAny>, How, Promise),
    /// The class of a module, and the name of the entry that it is made for. None:
    /// a class without entries, which takes no argument.
    Entry(Py<PyAny>, Option<Py<PyString>>),
    /// Stands for a contract. Made from the service, which is its one argument.
    Contract {
        spec: Arc<ContractSpec>,
        /// The classes that the service reaches.
        reached: Vec<Py<PyAny>>,
        dev: bool,
        events: bool,
    },
}

/// What a function said that it gives. It is checked, because the values of a
/// wrong one would fail much later.
enum Promise {
    Class(Py<PyAny>),
    /// A Protocol, and its members.
    Protocol(Py<PyAny>, Vec<Py<PyString>>),
}

/// Where the parts of a value come from.
pub(super) struct Parts<'a> {
    pub app: &'a [Py<PyAny>],
    pub request: &'a [Py<PyAny>],
    pub caller: Option<&'a Py<PyAny>>,
}

impl Parts<'_> {
    pub fn get<'py>(&self, py: Python<'py>, from: From) -> PyResult<Bound<'py, PyAny>> {
        let found = match from {
            From::App(at) => self.app.get(at as usize),
            From::Request(at) => self.request.get(at as usize),
            From::Caller => self.caller,
        };
        let missing = || PyRuntimeError::new_err("a value is used before it is made");
        found
            .map(|value| value.bind(py).clone())
            .ok_or_else(missing)
    }
}

/// The steps with their Python objects. `used_by` is known for the start only.
pub(crate) fn makers(
    world: &PyWorld<'_, '_>,
    steps: &[Step],
    start: Option<&Plan>,
) -> PyResult<Arc<[Maker]>> {
    let py = world.tools.py;
    let one = |(at, step): (usize, &Step)| {
        let provider = &step.provider;
        let object = || {
            let source = &world.sources[provider.source as usize];
            (source.object.clone().unbind(), source.how)
        };
        let source = match provider.kind {
            Kind::Object | Kind::Settings => Origin::Ready(object().0),
            Kind::Class | Kind::Unit => Origin::Class(object().0),
            Kind::List => Origin::List,
            Kind::Module => {
                let name = provider.label.as_deref().unwrap_or_default();
                let entry = world.with_entry.contains(&provider.source).then(|| PyString::new(py, name).unbind());
                Origin::Entry(object().0, entry)
            }
            Kind::Function => {
                let (function, how) = object();
                let gives = &world.types[provider.gives as usize];
                let promise = if world.tools.is_protocol(gives) {
                    let names = world.tools.members_of(gives)?;
                    let names = names.iter().map(|name| PyString::intern(py, name).unbind());
                    Promise::Protocol(gives.clone().unbind(), names.collect())
                } else {
                    Promise::Class(gives.clone().unbind())
                };
                Origin::Function(function, how, promise)
            }
            // Another service has it: the object that sends to it.
            Kind::Contract if let Some(service) = world.remote_contract(provider.source) => {
                let spec = world.contract_spec(provider.source);
                Origin::Ready(remote::object(py, &spec, service)?)
            }
            // Only the start has them: a contract is one for the whole app.
            Kind::Contract => Origin::Contract {
                spec: world.contract_spec(provider.source),
                reached: reach::behind(world, steps, at),
                dev: world.config.flavor == "dev",
                events: world.flows.finish().is_some(),
            },
            Kind::Caller => unreachable!("the caller is not made"),
        };
        let name = |name: &String| PyString::intern(py, name);
        Ok(Maker {
            name: provider.name.clone(),
            used_by: start.map_or_else(String::new, |plan| plan.used_by(at).join(", ")),
            source,
            names: PyTuple::new(py, step.arguments.iter().map(|(text, _)| name(text)))?.unbind(),
            arguments: step.arguments.iter().map(|(_, from)| *from).collect(),
            attributes: step
                .attributes
                .iter()
                .map(|(text, from)| (name(text).unbind(), *from))
                .collect(),
        })
    };
    steps.iter().enumerate().map(one).collect()
}

impl Maker {
    /// Whether the source returns its value: nothing to wait for, nothing to close.
    pub(super) fn returns(&self) -> bool {
        !matches!(self.source, Origin::Function(_, how, _) if how != How::Returns)
    }

    /// The object of a lazy class without its `__init__`.
    pub(super) fn empty<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let Origin::Class(class) = &self.source else { unreachable!("only a class is lazy") };
        let class = class.bind(py);
        class.call_method1("__new__", (class,)).map_err(|error| {
            if !error.is_instance_of::<PyTypeError>(py) {
                return error;
            }
            let told = StartupError::new_err(format!(
                "{} has lazy=True, and its __new__ cannot make an object without arguments ({}). Write __init__ in its \
                 place, or take lazy=True away.",
                self.name,
                error.value(py)
            ));
            told.set_cause(py, Some(error));
            told
        })
    }

    /// What the start leaves out for a lazy object, in the same order.
    pub(super) fn fill(&self, object: &Bound<'_, PyAny>, parts: &Parts<'_>) -> PyResult<()> {
        let py = object.py();
        let named = PyDict::new(py);
        for (name, value) in self.names.bind(py).iter().zip(self.arguments(py, parts)?) {
            named.set_item(name, value)?;
        }
        // Of the class: an attribute of the object cannot stand in its place.
        object.get_type().getattr("__init__")?.call((object,), Some(&named))?;
        self.finish(object, &self.attributes(py, parts)?)
    }

    /// Calls the source. Unless it returns its value, the result has to be
    /// awaited or entered first.
    pub(super) fn begin<'py>(
        &self,
        py: Python<'py>,
        args: &[Bound<'py, PyAny>],
    ) -> PyResult<(How, Bound<'py, PyAny>)> {
        let names = (!args.is_empty()).then(|| self.names.bind(py));
        Ok(match &self.source {
            Origin::Ready(value) => (How::Returns, value.bind(py).clone()),
            Origin::List => (How::Returns, PyList::new(py, args)?.into_any()),
            Origin::Class(class) => (How::Returns, invoke::call(class.bind(py), args, names)?),
            Origin::Function(function, how, _) => {
                (*how, invoke::call(function.bind(py), args, names)?)
            }
            Origin::Entry(class, None) => (How::Returns, class.bind(py).call0()?),
            Origin::Entry(class, Some(entry)) => (How::Returns, class.bind(py).call1((entry,))?),
            Origin::Contract {
                spec,
                reached,
                dev,
                events,
            } => {
                let made = contract::make(spec, &args[0], reached, *dev, *events)?;
                (How::Returns, made)
            }
        })
    }

    pub(super) fn arguments<'py>(
        &self,
        py: Python<'py>,
        parts: &Parts<'_>,
    ) -> PyResult<Vec<Bound<'py, PyAny>>> {
        let arguments = self.arguments.iter();
        arguments.map(|from| parts.get(py, *from)).collect()
    }

    pub(super) fn attributes<'py>(
        &self,
        py: Python<'py>,
        parts: &Parts<'_>,
    ) -> PyResult<Vec<Bound<'py, PyAny>>> {
        let attributes = self.attributes.iter();
        attributes.map(|(_, from)| parts.get(py, *from)).collect()
    }

    pub(super) fn finish(&self, made: &Bound<'_, PyAny>, attributes: &[Bound<'_, PyAny>]) -> PyResult<()> {
        let py = made.py();
        for ((name, _), value) in self.attributes.iter().zip(attributes) {
            made.setattr(name.bind(py), value)?;
        }
        let Origin::Function(_, _, promise) = &self.source else {
            return Ok(());
        };
        let gave = || type_name(made.get_type().as_any());
        match promise {
            Promise::Class(class) if !made.is_instance(class.bind(py))? => {
                Err(PyTypeError::new_err(format!(
                    "{} gave {}, not {}",
                    self.name,
                    gave(),
                    type_name(class.bind(py))
                )))
            }
            Promise::Protocol(protocol, members) => {
                let mut missing = Vec::new();
                for member in members {
                    if !made.hasattr(member.bind(py))? {
                        missing.push(member.to_string());
                    }
                }
                if missing.is_empty() {
                    return Ok(());
                }
                Err(PyTypeError::new_err(format!(
                    "{} gave {}, which has no {} of {}",
                    self.name,
                    gave(),
                    missing.join(", "),
                    type_name(protocol.bind(py))
                )))
            }
            Promise::Class(_) => Ok(()),
        }
    }
}

/// Makes the values of a request whose steps never wait.
pub(crate) fn make_now(
    py: Python<'_>,
    makers: &[Maker],
    app: &[Py<PyAny>],
    caller: Option<&Py<PyAny>>,
) -> PyResult<Made> {
    let mut made = Vec::with_capacity(makers.len());
    for maker in makers {
        let parts = Parts {
            app,
            request: &made,
            caller,
        };
        let (args, attributes) = (maker.arguments(py, &parts)?, maker.attributes(py, &parts)?);
        let (_, value) = maker.begin(py, &args)?;
        maker.finish(&value, &attributes)?;
        made.push(value.unbind());
    }
    Ok(made)
}
