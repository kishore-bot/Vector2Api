//! What is made from the caller and handed on, and the call of the handler.

use std::time::Instant;
use pyo3::exceptions::PyRuntimeError;
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyTuple, PyType};
use v2_inject::From;
use v2_security::Verified;
use crate::bridge::invoke;
use crate::declare::{Source, WorkArg, WorkMethod};
use super::{Runs, Steps};

impl Steps {
    /// The caller with the rule sets of `only`.
    pub(super) fn rights_of<'py>(&self, py: Python<'py>) -> PyResult<Option<Bound<'py, PyAny>>> {
        static RIGHTS: PyOnceLock<Py<PyType>> = PyOnceLock::new();
        let Some(sets) = &self.sets else {
            return Ok(None);
        };
        // A public route and work without a user have none.
        let user = self.who.as_ref().map(Verified::user).filter(|user| !user.is_empty());
        let permissions: Vec<&str> =
            self.who.as_ref().map_or_else(Vec::new, |who| who.permissions().collect());
        RIGHTS
            .import(py, "vector2._rights", "Rights")?
            .call1((sets.clone_ref(py), user, PyTuple::new(py, permissions)?))
            .map(Some)
    }

    pub(super) fn carry_of<'py>(&self, py: Python<'py>) -> PyResult<Option<Bound<'py, PyTuple>>> {
        let Some(carry) = &self.carry else {
            return Ok(None);
        };
        let who = self.who.as_ref();
        let permissions: Vec<&str> = who.map_or_else(Vec::new, |who| who.permissions().collect());
        // A stream or a session has no end of its own: each of its calls gets the
        // whole time, which a negative number says.
        let left = match self.lineage.1 {
            Some(until) => until.saturating_duration_since(Instant::now()).as_secs_f64(),
            None if self.writes().is_none() => -carry.deadline.as_secs_f64(),
            None => carry.deadline.as_secs_f64(),
        };
        (
            &*carry.tag,
            who.map_or("", Verified::tenant),
            who.map_or("", Verified::user),
            PyTuple::new(py, permissions)?,
            left,
            self.lineage.0,
            self.trace.as_ref().and_then(|trace| trace.context()).map_or_else(String::new, |one| one.to_text()),
        )
            .into_pyobject(py)
            .map(Some)
    }

    /// Calls a marked method with every argument by its name.
    pub(super) fn run_work<'py>(
        &self,
        py: Python<'py>,
        method: &WorkMethod,
        given: &[Option<Py<PyAny>>],
    ) -> PyResult<Bound<'py, PyAny>> {
        let (object, names, args) = self.with(|parts| {
            let object = parts.get(py, method.this)?;
            let mut names = Vec::with_capacity(given.len());
            let mut args = Vec::with_capacity(given.len());
            for (one, given) in method.args.iter().zip(given) {
                let value = match &one.from {
                    WorkArg::Given(..) | WorkArg::Handed(_) | WorkArg::Passed(_) => match given {
                        Some(value) => value.bind(py).clone(),
                        None => continue,
                    },
                    WorkArg::Caller => parts.get(py, From::Caller)?,
                    WorkArg::Injected(from) => parts.get(py, *from)?,
                };
                names.push(one.name.clone_ref(py));
                args.push(value);
            }
            Ok((object, names, args))
        })?;
        let function = object.getattr(&*method.function)?;
        let names = PyTuple::new(py, names)?;
        invoke::call(&function, &args, (!args.is_empty()).then_some(&names))
    }

    /// The handler of the route, or the marked method, with its arguments.
    pub(super) fn run_handler<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let Some(target) = &self.target else {
            return Err(PyRuntimeError::new_err(
                intern!(py, "there is no handler").to_string(),
            ));
        };
        match &target.runs {
            Runs::Route(operation, call, args) => {
                let args = self.with(|parts| {
                    let sources = operation.sources.iter().zip(args);
                    sources
                        .map(|(source, arg)| match source {
                            Source::Injected(from @ From::Request(_)) => parts.get(py, *from),
                            _ => Ok(arg.bind(py).clone()),
                        })
                        .collect::<PyResult<Vec<_>>>()
                })?;
                invoke::call(call.bind(py), &args, None)
            }
            Runs::Work(method, given) => self.run_work(py, method, given),
        }
    }
}
