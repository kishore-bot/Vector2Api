//! What a handler returns: the type, the answers and the promise.

use std::sync::Arc;

use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyInt, PyNone, PyString, PyType};

use crate::bridge::promise::Promise;
use crate::errors::stop;
use crate::flows::passed_type;
use crate::values::is_class;
use super::{Handler, Wiring};
use super::super::answers::Answers;
use super::super::form_in::FormBody;
use super::super::naming::Renames;
use super::super::out::Out;
use super::super::tools::{own, type_name};
use super::super::{raised, success, wrapper};

/// What the return type says before the parameters are read.
pub(super) struct Returned {
    pub(super) out: Option<Arc<Out>>,
    pub(super) passes: bool,
}

/// How a route answers, and the names that are others outside.
pub(super) struct Answered {
    pub(super) answers: Option<Arc<Answers>>,
    pub(super) promise: Option<Arc<Promise>>,
    pub(super) sent_names: Renames,
    pub(super) answer_names: Renames,
}

impl<'py> Handler<'_, 'py> {
    pub(super) fn returned(
        &self,
        graph: &mut Wiring<'_, '_, 'py>,
        hints: &Bound<'py, PyDict>,
    ) -> PyResult<Returned> {
        let (tools, function, place, mark) = (self.tools, &self.function, &self.place, &self.mark);
        let streams = mark.streams;
        // What is not JSON leaves the type here, so the rest of this sees only JSON.
        let raw = mark.raw;
        let out = match streams || mark.session {
            true => None,
            false if raw => Some(Arc::new(super::super::raw::answer(tools, hints, place)?)),
            false => super::super::out::split(tools, hints, place)?.map(Arc::new),
        };
        if let Some(out) = &out {
            out.check(place, mark.share, mark.once, mark.etag)?;
        }
        let passed = match hints.get_item("return")? {
            Some(hint) if streams => passed_type(tools, &hint)?,
            _ => None,
        };
        let passes = passed.is_some() && !tools.is_async_generator(function)?;
        // A flow with an operator has items of its own, which are checked as they go out.
        let fixed = passes && !operates(function);
        match &passed {
            Some(item) => {
                let value = item.is_instance_of::<PyType>() && is_value(item);
                let event = own(item, "__vector2_event__")?.is_some();
                if fixed && !value && !event && tools.is_dataclass(item)? {
                    // Checked against the `@state` methods once all are read.
                    let passed = (place.to_string(), item.clone().unbind());
                    graph.world().flows.passed.push(passed);
                } else if fixed && !value && !event {
                    stop!(
                        "{place} returns Flow[{0}]. A flow that is passed on holds an @event of the \
                         app, or str, int or bool from a module. Loop over it and yield.",
                        type_name(item)
                    );
                }
                tools.check_value(item, place)?;
            }
            None => tools.check_answer(hints, place)?,
        }
        if mark.session
            && let Some(hint) = hints.get_item("return")?
            && !is_class::<PyNone>(&hint)
        {
            stop!("{place}: a @session answers nothing. Write -> None and send with the session.");
        }

        Ok(Returned { out, passes })
    }

    /// Run after the parameters: what goes in is named by then.
    pub(super) fn answered(
        &self,
        names: &[String],
        hints: &Bound<'py, PyDict>,
        out: Option<&Out>,
        form: Option<&FormBody>,
    ) -> PyResult<Answered> {
        let (tools, place, mark) = (self.tools, &self.place, &self.mark);
        let streams = mark.streams;
        let answers = match streams || mark.session {
            true => None,
            false => tools.edge(|| self.answers(names, hints, out, form))?,
        };
        if let (Some(out), Some(said)) = (out, &answers)
            && !out.reply
            && said.success.status == http::StatusCode::NO_CONTENT
        {
            stop!("{place}: success=NoContent() has no body. Remove it, or return None.");
        }
        if let (Some(out), Some(said)) = (out, &answers)
            && (out.file || out.redirect)
            && matches!(said.success.status, http::StatusCode::CREATED | http::StatusCode::ACCEPTED)
        {
            stop!("{place}: a File and a Redirect have statuses of their own. Remove Created or Accepted.");
        }
        let promised = hints.get_item("return")?.filter(|_| !mark.session);
        // What goes in is named by now: the answer is collected apart.
        let taken = tools.names.seen.take();
        let promise = match promised {
            Some(hint) if streams => tools.edge(|| Promise::of_item(tools, &hint, place))?.map(Arc::new),
            Some(hint) => tools.edge(|| Promise::of(tools, &hint, place))?.map(Arc::new),
            None => None,
        };
        let answered = tools.names.seen.replace(taken);
        let sent_names = Renames::of(&tools.names.seen.borrow());
        let answer_names = Renames::of(&answered);
        Ok(Answered { answers, promise, sent_names, answer_names })
    }

    /// What the route says about its answers. The nearest `answer=` wins.
    fn answers(
        &self,
        names: &[String],
        hints: &Bound<'py, PyDict>,
        out: Option<&Out>,
        form: Option<&FormBody>,
    ) -> PyResult<Option<Arc<Answers>>> {
        let (tools, place, mark) = (self.tools, &self.place, &self.mark);
        // The bytes of a @raw route are not put into anything.
        let wrapper = mark.answer.as_ref().or(self.unit.answer.as_ref()).or(self.wrapper).filter(|_| !mark.raw);
        let wrapper = match wrapper {
            Some(class) => wrapper::read(tools, class, place)?,
            None => None,
        };
        let errors = raised::read(&mark.errors, place)?;
        if mark.success.is_none() && wrapper.is_none() && errors.is_empty() && out.is_none() && form.is_none() {
            return Ok(None);
        }
        let named = success::Names { path: names, answer: hints.get_item("return")? };
        let success = success::read(tools, mark.success.as_ref(), &named, place)?;
        let content = out.map(Out::content).unwrap_or_default();
        let redirect = out.is_some_and(|out| out.redirect);
        let form = form.map(FormBody::schema);
        Ok(Some(Arc::new(Answers { success, wrapper, errors, content, redirect, form })))
    }
}

/// What a flow of a module can pass on to a client.
fn is_value(item: &Bound<'_, PyAny>) -> bool {
    is_class::<PyString>(item) || is_class::<PyInt>(item) || is_class::<PyBool>(item)
}

/// Whether the method names an operator of flows, such as `self.placed.map(...)`.
fn operates(function: &Bound<'_, PyAny>) -> bool {
    let names = || function.getattr("__code__")?.getattr("co_names")?.extract::<Vec<String>>();
    let ours = ["map", "filter", "debounce", "merge", "combine"];
    names().is_ok_and(|names| names.iter().any(|name| ours.contains(&name.as_str())))
}
