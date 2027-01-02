//! Runs a marked method for a module, on the asyncio thread: the scope of a
//! command, the asker, injected values, and one answer.

use std::sync::Arc;
use std::time::{Duration, Instant};

use http::StatusCode;
use pyo3::exceptions::{PyKeyboardInterrupt, PySystemExit};
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::PyTuple;
use v2_core::error::{error_response, problem_details};
use v2_core::request_id::RequestId;
use v2_schema::Data;

use super::calls::Started;
use super::late::Reached;
use super::results::public;
use super::make::Maker;
use super::remote::Carry;
use super::server::Server;
use super::steps::Steps;
use super::tag::{self, Of, Tag};
use super::who::caller_object;
use crate::bridge::invoke;
use crate::bridge::work_queue::{WorkJob, WorkReply};
use crate::declare::{WorkArg, WorkMethod};

const UNKNOWN: &str = "the work failed; the traceback is in the log";

/// One marked method, ready to be run.
pub(super) struct Runnable {
    pub method: Arc<WorkMethod>,
    pub makers: Arc<[Maker]>,
    /// It may call a contract, so the run keeps its tenant.
    pub calls: bool,
    /// The rule sets of `only` of its `allow=`; None in an app without such rules.
    pub sets: Option<Py<PyTuple>>,
    /// Set in a service of a split app.
    pub carry: Option<Arc<Carry>>,
    /// The lazy objects that it reaches.
    pub late: Reached,
}

impl Runnable {
    /// The same method in a server, with whose rules and tenant count there.
    pub fn running(&self, sets: Option<Py<PyTuple>>, carry: Option<Arc<Carry>>) -> Self {
        let (method, makers) = (self.method.clone(), self.makers.clone());
        Self { method, makers, calls: self.calls, sets, carry, late: self.late.clone() }
    }
}

/// A run that is waiting for something.
pub(super) struct Running {
    pub task: Py<PyAny>,
    work: usize,
    reply: WorkReply,
}

impl Server {
    pub(super) fn begin_work(slf: &Bound<'_, Self>, job: WorkJob) -> PyResult<()> {
        let (py, this) = (slf.py(), slf.get());
        let WorkJob { id, work, who, input, seconds, name, reply } = job;
        let runnable = &this.works[work];
        let request = name.as_deref().map_or_else(RequestId::default, RequestId::named);
        let of = Of::Work(runnable.method.info.clone());
        let _tagged = tag::enter(py, Tag::new(Arc::new(request), "", of))?;
        let start = || -> PyResult<Started<'_>> {
            let given = arguments(py, &runnable.method, &input)?;
            let caller = who.as_ref().map(|who| caller_object(py, who));
            let mut steps = Steps::of_work(
                runnable.makers.clone(),
                this.values.clone(),
                caller.transpose()?,
                runnable.method.clone(),
                given,
                (this.asks_work, runnable.calls),
            );
            steps.who = who.clone();
            steps.sets = runnable.sets.as_ref().map(|sets| sets.clone_ref(py));
            steps.flows = this.flows.is_some();
            steps.carry = runnable.carry.clone();
            steps.late = this.late.as_ref().map(|late| (late.clone(), runnable.late.clone()));
            let until = Instant::now() + Duration::from_secs(seconds);
            steps.lineage = (0, Some(until));
            let steps = Bound::new(py, steps)?.into_any();
            let seconds = seconds.into_pyobject(py)?.into_any();
            let name = name.as_deref().into_pyobject(py)?;
            let working = this.event_loop.working.bind(py);
            this.task(invoke::call(working, &[steps, name, seconds], None)?)
        };
        match start() {
            Err(error) => this.end_work(py, work, Err(error), reply),
            Ok(Started::Value(value)) => this.end_work(py, work, Ok(value), reply),
            Ok(Started::Task(task)) => {
                let running = Running {
                    task: task.clone().unbind(),
                    work,
                    reply,
                };
                this.running().insert(id, running);
                let done = WorkDone {
                    server: slf.clone().unbind(),
                    id,
                };
                task.call_method1(intern!(py, "add_done_callback"), (done,))?;
                Ok(())
            }
        }
    }

    fn work_done(&self, id: u64, task: &Bound<'_, PyAny>) -> PyResult<()> {
        let py = task.py();
        // Not locked while Python runs.
        let running = self.running().remove(&id);
        let Some(running) = running else {
            return Ok(());
        };
        let result = task.call_method0(intern!(py, "result"));
        self.end_work(py, running.work, result, running.reply)
    }

    fn end_work(
        &self,
        py: Python<'_>,
        work: usize,
        result: PyResult<Bound<'_, PyAny>>,
        reply: WorkReply,
    ) -> PyResult<()> {
        let promise = self.works[work].method.answer.as_deref();
        let error = match result.and_then(|value| self.encoder.encode_as(&value, promise)) {
            Ok(json) => {
                reply.finish(StatusCode::OK.as_u16(), json);
                return Ok(());
            }
            Err(error) => error,
        };
        if self.is_cancelled(py, &error) {
            // Dropping the reply tells the module that it was cancelled.
            return Ok(());
        }
        let fatal = error.is_instance_of::<PyKeyboardInterrupt>(py)
            || error.is_instance_of::<PySystemExit>(py);
        let known = error.is_instance(py, self.event_loop.public_error.bind(py));
        let response = match known.then(|| public(&error, py, &self.encoder)) {
            Some(Ok(response)) => response,
            _ => {
                let class = error.get_type(py).name()?.to_string_lossy().into_owned();
                error_response(StatusCode::INTERNAL_SERVER_ERROR, &class, UNKNOWN, &[])
            }
        };
        let response = match self.problem {
            true => problem_details(response),
            false => response,
        };
        reply.finish(response.status.as_u16(), response.body.to_vec());
        if fatal {
            return Err(error);
        }
        self.report(py, &self.works[work].method.info.name, error)
    }

    pub(super) fn cancel_work(&self, py: Python<'_>, id: u64) -> PyResult<()> {
        // Not locked while Python runs.
        let task = self.running().get(&id).map(|one| one.task.clone_ref(py));
        if let Some(task) = task {
            task.call_method0(py, intern!(py, "cancel"))?;
        }
        Ok(())
    }

    pub(super) fn cancel_all_work(&self, py: Python<'_>) -> PyResult<()> {
        for task in self.running_tasks(py) {
            task.call_method0(py, intern!(py, "cancel"))?;
        }
        Ok(())
    }

    pub(super) fn running_tasks(&self, py: Python<'_>) -> Vec<Py<PyAny>> {
        let running = self.running();
        running.values().map(|one| one.task.clone_ref(py)).collect()
    }
}

/// The values of the input, built on this thread. `None`: left out, so the method
/// uses its default.
fn arguments<'py>(
    py: Python<'py>,
    method: &WorkMethod,
    input: &Data,
) -> PyResult<Vec<Option<Py<PyAny>>>> {
    let empty = Vec::new();
    let values = match input {
        Data::Object(values) => values,
        _ => &empty,
    };
    let one = |from: &WorkArg| match from {
        WorkArg::Given(at, builder) => match values.get(*at) {
            Some(Some(data)) => builder.data(py, data).map(|value| Some(value.unbind())),
            _ => Ok(None),
        },
        WorkArg::Caller | WorkArg::Injected(_) | WorkArg::Handed(_) | WorkArg::Passed(_) => Ok(None),
    };
    method.args.iter().map(|given| one(&given.from)).collect()
}

/// Called when a run that had to wait has ended.
#[pyclass(frozen)]
struct WorkDone {
    server: Py<Server>,
    id: u64,
}

#[pymethods]
impl WorkDone {
    fn __call__(&self, task: &Bound<'_, PyAny>) -> PyResult<()> {
        let server = self.server.get();
        server.check_owner()?;
        let _current = tag::resumed(task.py());
        server.work_done(self.id, task)
    }
}
