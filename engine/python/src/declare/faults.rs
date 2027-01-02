//! `@on_error(X, ...)`: a method of a unit or service that makes the answer to an
//! error. It is compiled like work, so it is injected the same way and runs in a
//! scope of its own, after the request has been rolled back.

use std::sync::Arc;

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyString, PyTuple, PyType};
use v2_inject::{From, NodeId, Request, Want};
use v2_schema::Type;

use super::tools::{Parameter, Tools, type_name};
use super::units::{Wiring, refuse_provided};
use super::work::{Given, Method, This, WorkArg, WorkDraft, WorkInfo, WorkMethod};
use crate::bridge::promise::Promise;
use crate::errors::stop;
use crate::values::{Caller, is_class};

/// What the engine passes to an `@on_error` method by its type.
#[derive(Clone, Copy)]
pub(crate) enum Passed {
    Error,
    Call,
    /// `Caller | None`.
    Caller,
}

/// The errors that one method takes, and where it counts.
pub(crate) struct Takes {
    pub classes: Vec<Py<PyAny>>,
    /// `status=`, and what of a dataclass of the app goes out with it.
    pub own: Option<(u16, Arc<Promise>)>,
    /// The feature of the class. None: for all routes of the app.
    pub feature: Option<u32>,
}

impl<'py> Method<'_, 'py> {
    /// `mark` is `(classes, status)`.
    pub(super) fn compile_fault(
        self,
        graph: &mut Wiring<'_, '_, 'py>,
        this: This,
    ) -> PyResult<(Takes, WorkDraft)> {
        let (tools, place) = (self.tools, self.place.clone());
        let py = tools.py;
        let (classes, status, twice): (Bound<'py, PyTuple>, Option<i64>, bool) = self.mark.extract()?;
        if twice {
            stop!(
                "{place} has @on_error twice, and only one would count. Name all errors in one, such as \
                 @on_error(A, B), or make two methods."
            );
        }
        if classes.is_empty() {
            stop!("{place}: @on_error names the errors that it takes, such as @on_error(PaymentDown)");
        }
        let errors = py.import("vector2.errors")?;
        let closed = errors.getattr("SessionClosed")?;
        let exception = py.import("builtins")?.getattr("Exception")?;
        for class in classes.iter() {
            let fits = class.cast::<PyType>().is_ok_and(|class| {
                class.is_subclass(&exception).unwrap_or(false) && !class.is_subclass(&closed).unwrap_or(true)
            });
            if !fits {
                stop!(
                    "{place}: @on_error takes classes of Exception, not {}. A cancellation and \
                     SessionClosed are no errors to answer.",
                    class.repr()?
                );
            }
        }
        let status = match status {
            None => None,
            Some(status) => match u16::try_from(status).ok().filter(|one| (400..=599).contains(one)) {
                Some(status) => Some(status),
                None => stop!("{place}: status is a number from 400 to 599, not {status}"),
            },
        };
        let function = self.function(false)?;
        let hints = tools.hints(&function, &place)?;
        tools.check_caught_answer(&hints, &place)?;
        let own = match status {
            Some(status) => Some((status, declared(tools, &hints, &place)?)),
            None => None,
        };
        let mut asked = Vec::new();
        if matches!(this, This::Node) {
            let want = Want {
                name: "self".into(),
                ty: self.provider.gives,
                label: self.provider.label.clone(),
                many: false,
                optional: false,
                argument: false,
            };
            asked.push(self.ask(graph, &want, &place)?);
        }
        let call_class = py.import("vector2.hooks")?.getattr("Call")?;
        let parameters = tools.parameters(&function)?;
        let mut parameters = parameters.into_iter().skip(1);
        let Some(first) = parameters.next() else {
            stop!("{place}: the first parameter after self is the error");
        };
        if let Some(hint) = hints.get_item(&first.name)?
            && !may_be_error(tools, &hint)?
        {
            stop!(
                "{place}({}): the first parameter after self is the error, and its type is a class of errors, \
                 not {}",
                first.name,
                type_name(&hint)
            );
        }
        let mut args = vec![Given {
            name: PyString::intern(py, &first.name).unbind(),
            from: WorkArg::Passed(Passed::Error),
        }];
        for parameter in parameters {
            let here = format!("{place}({})", parameter.name);
            if parameter.kind != Parameter::PLAIN {
                stop!("{here}: use plain parameters, without *, ** or /");
            }
            let Some(hint) = hints.get_item(&parameter.name)? else {
                stop!("{here} needs a type, such as call: Call");
            };
            let from = if let Some(wanted) = tools.injected(&hint)? {
                let mut want = graph.world().want(&parameter.name, &wanted, &here)?;
                want.optional = parameter.default.is_some();
                asked.push(self.ask(graph, &want, &here)?);
                WorkArg::Injected(From::Caller)
            } else if hint.is(&call_class) {
                WorkArg::Passed(Passed::Call)
            } else if optional_caller(py, &hint)? {
                WorkArg::Passed(Passed::Caller)
            } else {
                refuse_provided(tools, graph, &hint, &parameter.name, &here)?;
                stop!(
                    "{here}: an @on_error method takes the error, then by type call: Call, \
                     caller: Caller | None or a value as Inject[...]"
                );
            };
            args.push(Given {
                name: PyString::intern(py, &parameter.name).unbind(),
                from,
            });
        }
        let takes = Takes {
            classes: classes.iter().map(Bound::unbind).collect(),
            own,
            feature: self.provider.feature,
        };
        let waits = tools.is_coroutine(&function)?;
        Ok((takes, self.draft(this, asked, args, waits)))
    }

    fn draft(self, this: This, asked: Vec<NodeId>, args: Vec<Given>, waits: bool) -> WorkDraft {
        let info = WorkInfo {
            name: self.place,
            module: String::new(),
            about: String::new(),
            options: Vec::new(),
            input: Type::Object(Vec::new()),
            schema: String::new(),
            needs_caller: false,
        };
        WorkDraft {
            method: WorkMethod {
                info: Arc::new(info),
                function: self.name,
                this: From::Caller,
                args,
                needs: Request::default(),
                waits,
                answer: None,
            },
            this,
            asked,
            allow: None,
        }
    }
}

/// What a method with `status=` answers: only the fields of the dataclass that
/// its return type names.
fn declared<'py>(tools: &Tools<'py>, hints: &Bound<'py, PyDict>, place: &str) -> PyResult<Arc<Promise>> {
    let promise = match hints.get_item("return")? {
        Some(hint) => Promise::of(tools, &hint, place)?,
        None => None,
    };
    match promise.filter(Promise::names_class) {
        Some(promise) => Ok(Arc::new(promise)),
        None => stop!(
            "{place} has status=, and its return type names no dataclass. Name the one that it gives back, \
             such as -> Problem or -> Problem | VectorError, or remove status=."
        ),
    }
}

/// Whether an error can be of the type `hint`. Only a class that no error is,
/// or a union with one, says no: what cannot be judged here is left alone.
fn may_be_error<'py>(tools: &Tools<'py>, hint: &Bound<'py, PyAny>) -> PyResult<bool> {
    let hint = tools.opened(hint)?;
    if tools.injected(&hint)?.is_some() {
        return Ok(false);
    }
    if tools.is_origin(&hint, &tools.union)? {
        for member in tools.args(&hint)? {
            if !may_be_error(tools, &member)? {
                return Ok(false);
            }
        }
        return Ok(true);
    }
    let builtins = tools.py.import("builtins")?;
    let (error, object) = (builtins.getattr("BaseException")?, builtins.getattr("object")?);
    Ok(match hint.cast::<PyType>() {
        Ok(class) => class.is(&object) || class.is_subclass(&error)?,
        Err(_) => !hint.is_none(),
    })
}

/// Whether the hint is `Caller | None`.
fn optional_caller(py: Python<'_>, hint: &Bound<'_, PyAny>) -> PyResult<bool> {
    let args = py.import("typing")?.call_method1("get_args", (hint,))?;
    let args: Vec<Bound<'_, PyAny>> = args.try_iter()?.collect::<PyResult<_>>()?;
    let none = py.None().into_bound(py).get_type();
    Ok(args.len() == 2
        && args.iter().any(|one| one.is(&none))
        && args.iter().any(|one| is_class::<Caller>(one)))
}

/// One class is taken once in one place, so it is always clear who answers.
pub(super) fn refuse_twice(py: Python<'_>, taken: &[(Takes, WorkDraft)]) -> PyResult<()> {
    let mut seen = std::collections::HashMap::new();
    for (takes, draft) in taken {
        for class in &takes.classes {
            let name = draft.name();
            if let Some(other) = seen.insert((class.as_ptr() as usize, takes.feature), name) {
                let place = match takes.feature {
                    Some(_) => "one feature",
                    None => "the app",
                };
                stop!(
                    "{other} and {name} both take {} in {place}. Keep one.",
                    type_name(class.bind(py))
                );
            }
        }
    }
    Ok(())
}
