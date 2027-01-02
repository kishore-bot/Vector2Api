//! Starts the `@on_success` methods of a route once its answer is out. Each runs
//! as work does: injected, in a scope of its own.

use std::time::Instant;

use pyo3::prelude::*;

use super::server::{By, Handler, Server};
use super::steps::Steps;
use super::who::caller_object;
use crate::bridge::invoke;
use crate::declare::{Handed, WorkArg};

impl Server {
    /// The answer of the route has left. What goes wrong from here is only logged.
    pub(super) fn succeed(
        &self,
        py: Python<'_>,
        handler: &Handler,
        // What the method returned.
        value: &Bound<'_, PyAny>,
        by: By<'_>,
    ) -> PyResult<()> {
        for &run in &handler.after {
            if let Err(error) = self.follow(py, handler, run, value, by) {
                self.report(py, &self.afters[run].method.info.name, error)?;
            }
        }
        Ok(())
    }

    fn follow(
        &self,
        py: Python<'_>,
        handler: &Handler,
        run: usize,
        value: &Bound<'_, PyAny>,
        (who, depth): By<'_>,
    ) -> PyResult<()> {
        let runnable = &self.afters[run];
        let caller = who.map(|who| caller_object(py, who)).transpose()?;
        let someone = || caller.as_ref().map(|caller| caller.clone_ref(py));
        let handed = |wanted: Handed| -> PyResult<Py<PyAny>> {
            Ok(match wanted {
                Handed::Answer => value.clone().unbind(),
                Handed::Caller => someone().unwrap_or_else(|| py.None()),
                Handed::Call => {
                    let operation = &handler.operation;
                    let class = py.import("vector2.hooks")?.getattr("Call")?;
                    let method = operation.method.as_str();
                    class.call1((&operation.name, method, &operation.path, someone()))?.unbind()
                }
            })
        };
        let given = runnable.method.args.iter().map(|one| match one.from {
            WorkArg::Handed(wanted) => handed(wanted).map(Some),
            _ => Ok(None),
        });
        let given = given.collect::<PyResult<Vec<_>>>()?;
        let mut steps = Steps::of_work(
            runnable.makers.clone(),
            self.values.clone(),
            someone(),
            runnable.method.clone(),
            given,
            (self.asks_work, runnable.calls),
        );
        steps.who = who.cloned();
        steps.sets = runnable.sets.as_ref().map(|sets| sets.clone_ref(py));
        steps.flows = self.flows.is_some();
        steps.carry = runnable.carry.clone();
        steps.late = self.late.as_ref().map(|late| (late.clone(), runnable.late.clone()));
        // The depth stays: a route that reaches itself this way is stopped too.
        steps.lineage = (depth, Some(Instant::now() + self.deadline));
        let steps = Bound::new(py, steps)?.into_any();
        let name = runnable.method.info.name.as_str().into_pyobject(py)?.into_any();
        let seconds = self.deadline.as_secs_f64().into_pyobject(py)?.into_any();
        let after = self.event_loop.after.bind(py);
        invoke::call(after, &[steps, name, seconds], None).map(drop)
    }
}
