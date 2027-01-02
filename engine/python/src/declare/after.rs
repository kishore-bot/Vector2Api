//! `@on_success(route)`: a method of a unit or a service that runs when the
//! route has answered. It is compiled like work, so it is injected the same way
//! and runs in a scope of its own.

use std::collections::HashSet;
use std::sync::Arc;

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyString, PyType};
use v2_inject::{From, NodeId, Provider, Request, Want};
use v2_schema::Type;

use super::tools::{Parameter, Tools, module_of, type_name};
use super::units::{Draft, Wiring, raise, refuse_provided};
use super::work::{Given, Handed, WorkArg, WorkDraft, WorkInfo, WorkMethod};
use super::work_find::class_of;
use crate::errors::stop;
use crate::values::{Caller, is_class};

const MARK: &str = "__vector_on_success__";

/// One `@on_success` method, and the routes that it hears of.
pub(crate) struct After {
    /// The numbers of the routes.
    pub routes: Vec<usize>,
    pub draft: WorkDraft,
    /// A route of these lets anybody in, so there may be no caller.
    pub public: bool,
}

/// Says which `@on_success` methods of the modules of the units are not part of
/// the app. `taken` are the names of those that are.
pub(crate) fn forgotten(py: Python<'_>, modules: &[String], taken: &[&str]) -> PyResult<()> {
    for method in py.import("vector2.after")?.getattr("_marked")?.try_iter()? {
        let method = method?;
        let module: String = method.getattr("__module__")?.extract()?;
        let name: String = method.getattr("__qualname__")?.extract()?;
        if !modules.contains(&module) || name.contains("<locals>") || taken.contains(&name.as_str()) {
            continue;
        }
        let owner = name.split('.').next().unwrap_or_default();
        let text = format!(
            "{name} is marked @on_success, but {owner} is not part of this app: name it in \
             App(..., provide=[{owner}]) or in its Feature."
        );
        py.import("logging")?.call_method1("getLogger", ("vector2",))?.call_method1("warning", (text,))?;
    }
    Ok(())
}

/// The marked methods of every unit and service of the app.
pub(crate) fn collect<'py>(
    tools: &Tools<'py>,
    graph: &mut Wiring<'_, '_, 'py>,
    units: &[(Provider, Bound<'py, PyAny>)],
    drafts: &[Draft],
) -> PyResult<Vec<After>> {
    let mut found = Vec::new();
    let mut classes = HashSet::new();
    let mut seen = 0;
    loop {
        let new: Vec<Provider> = graph.joined().skip(seen).cloned().collect();
        if new.is_empty() {
            return Ok(found);
        }
        seen += new.len();
        for provider in new {
            let Some(class) = class_of(graph, &provider) else { continue };
            if !class.is_instance_of::<PyType>() || !classes.insert(class.as_ptr() as usize) {
                continue;
            }
            let unit = units.iter().position(|(one, _)| one.source == provider.source);
            for (name, member, route) in marked(&class)? {
                let method = Method {
                    tools,
                    provider: &provider,
                    class: &class,
                    place: format!("{}.{name}", type_name(&class)),
                    name,
                };
                if member.getattr("__vector_twice__")?.is_truthy()? {
                    stop!(
                        "{} has @on_success twice, and only one would count. Make a method for each route.",
                        method.place
                    );
                }
                let routes = method.routes(&route, units, drafts)?;
                let public = routes.iter().any(|&one| drafts[one].operation.public);
                let draft = method.compile(graph, unit, &member)?;
                found.push(After { routes, draft, public });
            }
        }
    }
}

type Marked<'py> = (String, Bound<'py, PyAny>, Bound<'py, PyAny>);

/// `(name, function, route)` of each marked method of the class and its bases.
fn marked<'py>(class: &Bound<'py, PyAny>) -> PyResult<Vec<Marked<'py>>> {
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    for one in class.cast::<PyType>()?.mro() {
        let namespace = one.getattr("__dict__")?;
        for item in namespace.call_method0("items")?.try_iter()? {
            let (name, member): (String, Bound<'py, PyAny>) = item?.extract()?;
            if !seen.insert(name.clone()) {
                continue;
            }
            // Only a function: no property of the app runs here.
            if member.get_type().name()?.to_str()? != "function" {
                continue;
            }
            if let Some(route) = member.getattr_opt(MARK)? {
                found.push((name, member, route));
            }
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(found)
}

struct Method<'a, 'py> {
    tools: &'a Tools<'py>,
    provider: &'a Provider,
    class: &'a Bound<'py, PyAny>,
    name: String,
    /// `Class.method`
    place: String,
}

impl<'py> Method<'_, 'py> {
    fn routes(
        &self,
        route: &Bound<'py, PyAny>,
        units: &[(Provider, Bound<'py, PyAny>)],
        drafts: &[Draft],
    ) -> PyResult<Vec<usize>> {
        let place = &self.place;
        let mut found = Vec::new();
        for (number, draft) in drafts.iter().enumerate() {
            let operation = &draft.operation;
            let (unit, class) = &units[operation.unit];
            let function = class.getattr_opt(operation.function.as_str())?;
            if !function.is_some_and(|function| function.is(route)) {
                continue;
            }
            // The step of a module may still refuse after the method has returned.
            if operation.door.is_some() {
                stop!(
                    "{place}: {} has a step of a module around it, such as @paid, which can still \
                     refuse the answer. @on_success cannot hear of it; do the work in the route, \
                     or in a @job that it starts.",
                    operation.name
                );
            }
            if operation.streams || operation.session.is_some() {
                stop!("{place}: {} is a stream or a session, which has no one answer", operation.name);
            }
            if self.provider.feature.is_some() && self.provider.feature != unit.feature {
                stop!(
                    "{place}: {} is a route of another feature. A method of a feature hears of the \
                     routes of its own feature; put it in App(..., provide=[...]) to hear of all.",
                    operation.name
                );
            }
            found.push(number);
        }
        if found.is_empty() {
            stop!(
                "{place}: @on_success takes a route of this app, such as @on_success(Tasks.add), \
                 not {}",
                route.repr()?
            );
        }
        Ok(found)
    }

    fn ask(&self, graph: &mut Wiring<'_, '_, 'py>, want: &Want, place: &str) -> PyResult<NodeId> {
        let node = graph.ask(want, place, &module_of(self.class), self.provider.feature);
        node.map_err(|error| raise(graph, error))
    }

    fn compile(
        self,
        graph: &mut Wiring<'_, '_, 'py>,
        unit: Option<usize>,
        function: &Bound<'py, PyAny>,
    ) -> PyResult<WorkDraft> {
        let (tools, place) = (self.tools, self.place.clone());
        let py = tools.py;
        if !tools.is_coroutine(function)? {
            stop!("{place}: an @on_success method is an `async def` method");
        }
        let mut asked = Vec::new();
        if unit.is_none() {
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
        let hints = tools.hints(function, &place)?;
        let call = py.import("vector2.hooks")?.getattr("Call")?;
        let mut parameters = tools.parameters(function)?.into_iter().skip(1);
        let Some(first) = parameters.next() else {
            stop!("{place}: the first parameter after self takes the answer of the route");
        };
        let given = |name: &str, from| Given { name: PyString::intern(py, name).unbind(), from };
        let mut args = vec![given(&first.name, WorkArg::Handed(Handed::Answer))];
        for parameter in parameters {
            let here = format!("{place}({})", parameter.name);
            if parameter.kind != Parameter::PLAIN {
                stop!("{here}: use plain parameters, without *, ** or /");
            }
            let hint = self.hint(&hints, &parameter.name, &here)?;
            let from = if let Some(wanted) = tools.injected(&hint)? {
                let mut want = graph.world().want(&parameter.name, &wanted, &here)?;
                want.optional = parameter.default.is_some();
                asked.push(self.ask(graph, &want, &here)?);
                WorkArg::Injected(From::Caller)
            } else if hint.is(&call) {
                WorkArg::Handed(Handed::Call)
            } else if is_class::<Caller>(&hint) {
                WorkArg::Caller
            } else if optional_caller(py, &hint)? {
                WorkArg::Handed(Handed::Caller)
            } else {
                refuse_provided(tools, graph, &hint, &parameter.name, &here)?;
                stop!(
                    "{here}: an @on_success method takes the answer, then by type call: Call, \
                     caller: Caller, or a value as Inject[...]"
                );
            };
            args.push(given(&parameter.name, from));
        }
        let info = WorkInfo {
            name: place,
            module: String::new(),
            about: String::new(),
            options: Vec::new(),
            input: Type::Object(Vec::new()),
            schema: String::new(),
            needs_caller: false,
        };
        let method = WorkMethod {
            info: Arc::new(info),
            function: self.name,
            this: From::Caller,
            args,
            needs: Request::default(),
            waits: true,
            answer: None,
        };
        Ok(WorkDraft::handed(method, unit, asked))
    }

    fn hint(&self, hints: &Bound<'py, PyDict>, name: &str, here: &str) -> PyResult<Bound<'py, PyAny>> {
        match hints.get_item(name)? {
            Some(hint) => Ok(hint),
            None => stop!("{here} needs a type, such as call: Call"),
        }
    }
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
