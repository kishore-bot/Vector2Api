//! Methods that a module runs ("work"): `__vector_work__ = (module, options)` on
//! an `async def` method of a unit or a service that is part of the app. Found and
//! compiled like a handler, once, when the app is made.

use std::collections::HashSet;
use std::sync::Arc;

use pyo3::prelude::*;
use pyo3::types::{PyString, PyType};
use v2_inject::{From, Kind, NodeId, Plan, Provider, Request, Role, Want};
use v2_loader::Owned;
use v2_schema::{Field, Named, Slot, Type, input_schema};

use super::build::Builder;
use super::contract::travel;
use super::describe;
use super::faults::{Passed, Takes, refuse_twice};
use super::marks::OPERATION;
use super::shape::keeps_rules;
use super::work_find::{Marked, class_of, marked};
use super::work_mark::read_mark;
use super::tools::{Parameter, Tools, module_of, own, type_name};
use super::units::{Wiring, raise, refuse_provided};
use crate::bridge::promise::Promise;
use crate::errors::stop;
use crate::values::{Caller, ClientAddress, is_class};

/// What a module sees and what the module thread checks. No Python here.
pub(crate) struct WorkInfo {
    /// `Class.method`
    pub name: String,
    /// The module that may see and run it.
    pub module: String,
    pub about: String,
    /// The plain fields of the options dataclass.
    pub options: Vec<(String, Owned)>,
    /// One field for each parameter that the module gives.
    pub input: Type,
    /// The JSON Schema of `input`.
    pub schema: String,
    /// A parameter or a provider needs a caller, so a run needs a tenant.
    pub needs_caller: bool,
}

/// Where an argument of the method comes from.
pub(crate) enum WorkArg {
    /// The field of the input at this place, built by the builder.
    Given(usize, Builder),
    Caller,
    Injected(From),
    /// What the engine gives to an `@on_success` method.
    Handed(Handed),
    /// What the engine gives to an `@on_error` method.
    Passed(Passed),
}

/// What the engine passes to an `@on_success` method by its type.
#[derive(Clone, Copy)]
pub(crate) enum Handed {
    Answer,
    Call,
    /// `Caller | None`.
    Caller,
}

/// One parameter, by its name: it is passed by name.
pub(crate) struct Given {
    pub name: Py<PyString>,
    pub from: WorkArg,
}

/// One method that a module runs.
pub(crate) struct WorkMethod {
    pub info: Arc<WorkInfo>,
    /// The method's name on the object.
    pub function: String,
    /// The object that has the method.
    pub this: From,
    pub args: Vec<Given>,
    /// What is made for each run.
    pub needs: Request,
    /// The method is an `async def`, so its result is awaited.
    pub waits: bool,
    /// What of the result goes to the module. None: as it is.
    pub answer: Option<Arc<Promise>>,
}

pub(super) enum This {
    Unit(usize),
    Node,
}

/// A method whose needs have no place in the plan yet.
pub(crate) struct WorkDraft {
    pub(super) method: WorkMethod,
    pub(super) this: This,
    pub(super) asked: Vec<NodeId>,
    /// `allow=` of the mark, as it was written: a `Can` or a name.
    pub(super) allow: Option<Py<PyAny>>,
}

impl WorkDraft {
    /// A method that the engine runs itself. `unit`: it is a method of this unit.
    pub(super) fn handed(method: WorkMethod, unit: Option<usize>, asked: Vec<NodeId>) -> Self {
        let this = unit.map_or(This::Node, This::Unit);
        Self { method, this, asked, allow: None }
    }

    pub fn name(&self) -> &str {
        &self.method.info.name
    }

    pub fn allow(&self) -> Option<&Py<PyAny>> {
        self.allow.as_ref()
    }

    /// `unit` gives the step of the start that made a unit.
    pub fn finish(self, plan: &Plan, unit: impl Fn(usize) -> usize) -> WorkMethod {
        let mut method = self.method;
        method.needs = plan.request(&self.asked);
        let mut values = method.needs.values.clone().into_iter();
        let mut next = || values.next().expect("one for each that was asked");
        method.this = match self.this {
            This::Unit(number) => From::App(u32::try_from(unit(number)).expect("a small app")),
            This::Node => next(),
        };
        for given in &mut method.args {
            if let WorkArg::Injected(from) = &mut given.from {
                *from = next();
            }
        }
        let caller = |from: &From| *from == From::Caller;
        let in_steps = method.needs.steps.iter().any(|step| {
            let parts = step.arguments.iter().chain(&step.attributes);
            parts.into_iter().any(|(_, from)| caller(from))
        });
        let needs_caller = in_steps
            || method.args.iter().any(|one| match &one.from {
                WorkArg::Caller => true,
                WorkArg::Injected(from) => caller(from),
                WorkArg::Given(..) | WorkArg::Handed(_) | WorkArg::Passed(_) => false,
            });
        if needs_caller {
            let info = Arc::get_mut(&mut method.info).expect("not shared yet");
            info.needs_caller = true;
        }
        method
    }
}

/// The marked methods of an app.
#[derive(Default)]
pub(crate) struct Collected {
    /// Run by their modules.
    pub works: Vec<WorkDraft>,
    /// The `@on_error` methods.
    pub faults: Vec<(Takes, WorkDraft)>,
}

/// Every marked method of the units and services of the graph. A service that
/// joins only because a work method asks for something is looked at too.
/// `installed` says whether a module is in use.
pub(crate) fn collect<'py>(
    tools: &Tools<'py>,
    graph: &mut Wiring<'_, '_, 'py>,
    units: &[(Provider, Bound<'py, PyAny>)],
    installed: &dyn Fn(&str) -> bool,
    // Classes named in `App(...)` itself, by address: their `@on_error` methods
    // count for all routes, also when a feature's package holds them.
    direct: &HashSet<usize>,
) -> PyResult<Collected> {
    let mut drafts = Collected::default();
    let mut names = HashSet::new();
    let mut classes = HashSet::new();
    let mut seen = 0;
    loop {
        let new: Vec<Provider> = graph.joined().skip(seen).cloned().collect();
        if new.is_empty() {
            refuse_twice(tools.py, &drafts.faults)?;
            return Ok(drafts);
        }
        seen += new.len();
        for provider in new {
            let Some(class) = class_of(graph, &provider) else {
                continue;
            };
            if !class.is_instance_of::<PyType>() || !classes.insert(class.as_ptr() as usize) {
                continue;
            }
            for Marked { name, member, mark, fault } in marked(&class)? {
                let place = format!("{}.{name}", type_name(&class));
                let unit = units.iter().position(|(one, _)| one.source == provider.source);
                let this = match unit {
                    Some(number) => This::Unit(number),
                    None if provider.role == Role::Service && provider.kind == Kind::Class => {
                        This::Node
                    }
                    None => stop!(
                        "{place} is marked for a module, but {} is no unit and no @service. Move \
                         the method to a service: a repo only reads and writes data.",
                        type_name(&class)
                    ),
                };
                let method = Method {
                    tools,
                    class: &class,
                    provider: &provider,
                    name,
                    place,
                    member,
                    mark,
                    installed,
                };
                if fault {
                    let (mut takes, draft) = method.compile_fault(graph, this)?;
                    if direct.contains(&(class.as_ptr() as usize)) {
                        takes.feature = None;
                    }
                    drafts.faults.push((takes, draft));
                    continue;
                }
                let draft = method.compile(graph, this)?;
                if !names.insert(draft.method.info.name.clone()) {
                    stop!(
                        "two marked methods are named {}. Give one of the classes another name.",
                        draft.method.info.name
                    );
                }
                drafts.works.push(draft);
            }
        }
    }
}

/// The options that the module `events` gets from the parameter of a listener:
/// the name of its event and of the parameter.
fn listened<'py>(
    graph: &mut Wiring<'_, '_, 'py>,
    hint: &Bound<'py, PyAny>,
    parameter: &str,
    here: &str,
    given: usize,
) -> PyResult<[(String, Owned); 2]> {
    let durable = match own(hint, "__vector2_event__")? {
        Some(mark) => mark.getattr("durable")?.is_truthy()?,
        None => false,
    };
    if !durable || given > 0 {
        stop!(
            "{here}: a @listen method has one parameter, of a class marked with \
             @event(durable=True)"
        );
    }
    let name = type_name(hint);
    graph.world().flows.one_name(&name, hint.as_ptr() as usize)?;
    Ok([
        ("event".into(), Owned::Text(name)),
        ("param".into(), Owned::Text(parameter.into())),
    ])
}

pub(super) struct Method<'a, 'py> {
    pub(super) tools: &'a Tools<'py>,
    class: &'a Bound<'py, PyAny>,
    pub(super) provider: &'a Provider,
    pub(super) name: String,
    pub(super) place: String,
    member: Bound<'py, PyAny>,
    pub(super) mark: Bound<'py, PyAny>,
    installed: &'a dyn Fn(&str) -> bool,
}

impl<'py> Method<'_, 'py> {
    fn compile(self, graph: &mut Wiring<'_, '_, 'py>, this: This) -> PyResult<WorkDraft> {
        let (tools, place) = (self.tools, &self.place);
        let (module, mut options) = read_mark(tools, &self.mark, place, super::marks::WORK)?;
        if !(self.installed)(&module) {
            stop!(
                "{place} is marked for the module {module}, which is not in use. Run: vector2 \
                 install {module}"
            );
        }
        let options_object = self.mark.get_item(1)?;
        let allow = options_object.getattr_opt("allow")?.filter(|allow| !allow.is_none());
        let allow = allow.map(Bound::unbind);
        let function = self.function(true)?;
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
            asked.push(self.ask(graph, &want, place)?);
        }
        let hints = tools.hints(&function, place)?;
        tools.check_answer(&hints, place)?;
        // Not for `-> None` and other types without objects: a job that gives
        // something back by mistake must not fail after its work was done.
        let answer = match hints.get_item("return")? {
            Some(hint) => Promise::of(tools, &hint, place)?.filter(|one| !matches!(one, Promise::Bare)).map(Arc::new),
            None => None,
        };
        let mut fields = Vec::new();
        let mut params = Vec::new();
        let mut args = Vec::new();
        for parameter in tools.parameters(&function)?.into_iter().skip(1) {
            let here = format!("{place}({})", parameter.name);
            if parameter.kind != Parameter::PLAIN {
                stop!("{here}: use plain parameters, without *, ** or /");
            }
            let Some(hint) = hints.get_item(&parameter.name)? else {
                stop!("{here} needs a type, such as {}: int", parameter.name);
            };
            let from = if let Some(wanted) = tools.injected(&hint)? {
                let mut want = graph.world().want(&parameter.name, &wanted, &here)?;
                want.optional = parameter.default.is_some();
                asked.push(self.ask(graph, &want, &here)?);
                WorkArg::Injected(From::Caller)
            } else {
                refuse_provided(tools, graph, &hint, &parameter.name, &here)?;
                if is_class::<Caller>(&hint) {
                    WorkArg::Caller
                } else if is_class::<ClientAddress>(&hint) {
                    stop!("{here}: work has no client, so no address. Remove the parameter.");
                } else {
                    if module == "events" {
                        options.extend(listened(graph, &hint, &parameter.name, &here, fields.len())?);
                    }
                    let (ty, builder) = travel(tools, &hint, &here)?;
                    if let Some(default) = &parameter.default
                        && !keeps_rules(&ty, default)
                    {
                        stop!(
                            "{here}: the default {} breaks the parameter's own rules",
                            default.repr()?
                        );
                    }
                    let required = parameter.default.is_none();
                    params.push(Named {
                        name: parameter.name.clone(),
                        slot: Slot::Body,
                        ty: ty.clone(),
                        required,
                    });
                    fields.push(Field {
                        name: parameter.name.as_str().into(),
                        ty,
                        required,
                        default: None,
                    });
                    WorkArg::Given(fields.len() - 1, builder)
                }
            };
            args.push(Given {
                name: PyString::intern(tools.py, &parameter.name).unbind(),
                from,
            });
        }
        if module == "events" && fields.len() != 1 {
            stop!("{place}: a @listen method has one parameter of the event type, such as paid: Paid");
        }
        let info = WorkInfo {
            name: place.clone(),
            module,
            about: describe::about(tools.py, &function)?,
            options,
            input: Type::Object(fields),
            schema: input_schema(&params),
            needs_caller: false,
        };
        Ok(WorkDraft {
            method: WorkMethod {
                info: Arc::new(info),
                function: self.name.clone(),
                this: From::Caller,
                args,
                needs: Request::default(),
                waits: true,
                answer,
            },
            this,
            asked,
            allow,
        })
    }

    pub(super) fn ask(&self, graph: &mut Wiring<'_, '_, 'py>, want: &Want, place: &str) -> PyResult<NodeId> {
        let node = graph.ask(want, place, &module_of(self.class), self.provider.feature);
        node.map_err(|error| raise(graph, error))
    }

    /// The `async def` behind the member. A decorator that uses `functools.wraps`
    /// is unwrapped, so it keeps its parameters.
    pub(super) fn function(&self, waits: bool) -> PyResult<Bound<'py, PyAny>> {
        let (tools, place) = (self.tools, &self.place);
        if self.member.getattr_opt("__func__")?.is_some() {
            stop!("{place}: mark a normal method, not a static or class method");
        }
        if self.member.getattr_opt(OPERATION)?.is_some() {
            stop!(
                "{place} is a route and work at once. A route runs for the caller who asks, work \
                 for the row that a module stored. Put the logic in a method that both call."
            );
        }
        let inspect = tools.py.import("inspect")?;
        let function = inspect.call_method1("unwrap", (&self.member,))?;
        if !tools.is_function(&function)? || waits && !tools.is_coroutine(&function)? {
            stop!("{place}: a marked method is an `async def` method");
        }
        Ok(function)
    }
}
