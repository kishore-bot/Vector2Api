//! Compiles the methods of a unit into operations: what the network thread
//! checks, and where each argument of the handler comes from.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use http::Method;
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyInt, PyList, PyNone, PyString, PyTuple, PyType};
use v2_inject::{From, Graph, NodeId, Plan, Provider, Request};
use v2_router::{Origin, Param};
use v2_runtime::Version;
use v2_loader::Owned;
use v2_schema::{Named, Slot, Type, Value};
use v2_security::{AdaptiveLimit, RouteRate};

use super::access::Access;
use super::answers::Answers;
use super::naming::{Naming, Renames};
use super::out::Out;
use super::form_in::FormBody;
use super::{raised, success, wrapper};
use super::argument::Argument;
use super::build::Builder;
use super::placed;
use super::guards::Chain;
use super::contract::is_contract;
use super::describe;
use super::session::SessionShape;
use super::marks::{DOOR, OPERATION, OperationMark, UNIT, UnitMark};
use super::work_mark::read_mark;
use super::shape::{Shape, keeps_rules};
use super::tools::{Parameter, Tools, module_of, own, type_name};
use super::version::{self, Versioned};
use super::world::PyWorld;
use crate::bridge::promise::Promise;
use crate::checking;
use crate::errors::{StartupError, from_core, stop};
use crate::flows::passed_type;
use crate::values::{Caller, ClientAddress, LastEventId, is_class};

const COMMANDS: [&str; 4] = ["POST", "PUT", "PATCH", "DELETE"];

/// Where an argument of a handler comes from.
pub(crate) enum Source {
    Caller,
    Client,
    /// The `Last-Event-ID` header.
    LastEventId,
    /// The optional languages module supplies the negotiated tag.
    Language(Py<PyAny>),
    Path(usize, Argument),
    Query(usize, Argument),
    Body(Builder),
    /// A body that holds a class with `__post_init__`.
    CheckedBody(Builder),
    /// The `Session` of a `@session`.
    Session,
    Injected(From),
    /// The object of a form class.
    Form(Arc<FormBody>),
    /// The `Request` of a `@raw` route.
    Request,
}

/// One handler, ready to be served.
pub(crate) struct Operation {
    /// `Orders.get`
    pub name: String,
    pub method: Method,
    pub path: String,
    pub public: bool,
    pub allow: Option<String>,
    /// `fresh=`, in seconds.
    pub fresh: Option<u32>,
    pub essential: bool,
    pub streams: bool,
    /// A `@stream` that returns a `Flow` instead of yielding.
    pub passes: bool,
    pub is_async: bool,
    pub etag: bool,
    pub client: bool,
    /// Set for a dated version of `@versioned`.
    pub version: Option<Version>,
    pub rate: Option<RouteRate>,
    pub adaptive: Option<AdaptiveLimit>,
    /// The number of the unit, and the name of the method.
    pub unit: usize,
    pub function: String,
    /// How many requests the unit takes at once.
    pub gate: Option<usize>,
    pub path_params: Vec<Param>,
    pub query_params: Vec<Param>,
    pub body: Option<Type>,
    pub sources: Vec<Source>,
    /// What a client sends, by the names of the parameters.
    pub params: Vec<Named>,
    /// The names that are others outside, of what goes in and of the answer.
    pub sent_names: Renames,
    pub answer_names: Renames,
    /// The docstring and the type of the answer. Empty without modules in use.
    pub about: String,
    pub output: Option<Type>,
    /// What is made for each request.
    pub needs: Request,
    /// The rules that are asked before the handler.
    pub rules: Option<Rules>,
    /// `guards=` and `around=`, outermost first.
    pub hooks: Option<Chained>,
    /// `@query(share=True)`.
    pub share: bool,
    /// `@command(once=True)`: a request with an `Idempotency-Key` runs once.
    pub once: bool,
    /// `lock=`: the name of the lock that the transaction of the command holds.
    pub lock: Option<Py<pyo3::types::PyString>>,
    /// Set for a `@session`.
    pub session: Option<Arc<SessionShape>>,
    /// The module with a step before and after the handler, and its options.
    pub door: Option<Gated>,
    /// `success=`, `answer=` and `errors=`; None without any of them.
    pub answers: Option<Arc<Answers>>,
    /// In dev: the own error classes that were raised without being named in
    /// `errors=`, so each is said once. None in other flavors.
    pub unnamed: Option<std::sync::Mutex<Vec<usize>>>,
    /// The error classes that the `@on_error` methods of this route take.
    pub caught: Vec<Py<PyAny>>,
    /// The `@on_success` methods that hear of this route.
    pub after: Vec<usize>,
    /// The type of the answer, or of one item of a stream: only its fields go out.
    pub promise: Option<Arc<Promise>>,
    /// Set when the route may answer something that is not JSON.
    pub out: Option<Arc<Out>>,
}

/// What `__vector_door__` says.
pub(crate) struct Gated {
    pub module: String,
    pub options: Vec<(String, Owned)>,
}

/// The rules of one route, as `vector2.roles._guard` asks them.
pub(crate) struct Rules {
    /// Made once by `vector2.roles._plan`.
    pub spec: Py<PyAny>,
    /// `vector2.roles._guard.check`.
    pub check: Py<PyAny>,
    /// The places in `sources` of the ids that load a row, and of the body.
    pub keys: Vec<usize>,
    pub body: Option<usize>,
    /// The rule objects, in the order of the spec.
    pub rules: Vec<From>,
    /// The permission is asked in the database, so the request needs its asker.
    pub fresh: bool,
}

/// Where the objects of the guards and arounds of one route come from.
pub(crate) struct Chained {
    pub guards: Vec<From>,
    pub arounds: Vec<From>,
}

impl Operation {
    pub fn takes_language(&self) -> bool {
        self.sources.iter().any(|source| matches!(source, Source::Language(_)))
    }

    /// A stream or a session: it lasts as long as its client, so it has no
    /// deadline, no answer to share and no transaction around it.
    pub fn live(&self) -> bool {
        self.streams || self.session.is_some()
    }
}

/// An operation whose needs have no place in the plan yet.
pub(crate) struct Draft {
    pub(super) operation: Operation,
    asked: Vec<NodeId>,
}

impl Draft {
    pub fn finish(self, plan: &Plan) -> PyResult<Operation> {
        let mut operation = self.operation;
        operation.needs = plan.request(&self.asked);
        let mut values = operation.needs.values.iter();
        for source in &mut operation.sources {
            if let Source::Injected(from) = source {
                *from = *values.next().expect("one for each that was asked");
            }
        }
        // Asked after the parameters: the rules, then the guards and arounds.
        let mut fill = |places: &mut Vec<From>| {
            for place in places {
                *place = *values.next().expect("one for each that was asked");
            }
        };
        if let Some(rules) = &mut operation.rules {
            fill(&mut rules.rules);
        }
        if let Some(hooks) = &mut operation.hooks {
            fill(&mut hooks.guards);
            fill(&mut hooks.arounds);
            let once = |from: &From| matches!(from, From::App(_));
            if !hooks.guards.iter().chain(&hooks.arounds).all(once) {
                stop!(
                    "{}: a guard or an around is made once for the app, so it cannot ask for what \
                     is made per request. It gets the caller in its Call.",
                    operation.name
                );
            }
        }
        let steps = &operation.needs.steps;
        let caller = |(_, from): &(String, From)| *from == From::Caller;
        let needs_caller = operation.needs.values.contains(&From::Caller)
            || steps.iter().any(|step| {
                step.arguments.iter().any(caller) || step.attributes.iter().any(caller)
            });
        if needs_caller && operation.public {
            stop!(
                "{}: a public handler has no caller, but a provider needs it",
                operation.name
            );
        }
        Ok(operation)
    }
}

// Import the optional package only when its class is already a handler hint.
fn language_type(hint: &Bound<'_, PyAny>) -> PyResult<bool> {
    if !hint.is_instance_of::<PyType>() || module_of(hint) != "vector2.languages" {
        return Ok(false);
    }
    let language = hint.py().import("vector2.languages")?.getattr("Language")?;
    Ok(hint.is(&language))
}

pub(super) type Wiring<'w, 't, 'py> = Graph<'w, PyWorld<'t, 'py>>;

/// Every operation of the units, in order.
#[allow(clippy::too_many_arguments)] // One list for each thing that a unit inherits.
pub(crate) fn compile<'py>(
    tools: &Tools<'py>,
    graph: &mut Wiring<'_, '_, 'py>,
    units: &[(Provider, Bound<'py, PyAny>)],
    // Modules are in use, so the routes are described for them.
    describe: bool,
    access: &Access<'py>,
    // `guards=` and `around=` of the app and of the feature of each unit.
    outer: &[Chain<'py>],
    // `answer=` of the feature of each unit, or of the app.
    wrappers: &[Option<Bound<'py, PyAny>>],
    // `json_names=` of the feature of each unit, or of the app.
    names_of: &[Option<String>],
) -> PyResult<Vec<Draft>> {
    let mut drafts: Vec<Draft> = Vec::new();
    let mut taken: HashMap<(Method, String), String> = HashMap::new();
    // `vector2 check` says what is wrong with every handler, not only the first.
    let mut failed = false;
    for (number, (provider, class)) in units.iter().enumerate() {
        let unit = own(class, UNIT)?.expect("a unit has its mark");
        let unit: UnitMark = unit.extract()?;
        let read = version::of(class).and_then(|version| {
            let (guards, around) = (Some(&unit.guards), Some(&unit.around));
            let own_chain = Chain::read(tools, &type_name(class), guards, around)?;
            Ok((version, outer[number].then(&own_chain)))
        });
        let (version, chain) = match read {
            Ok(read) => read,
            Err(error) => {
                checking::keep(&mut failed, error, class)?;
                continue;
            }
        };
        for name in class.dir()? {
            let name: String = name.extract()?;
            let member = tools.getattr_static.call1((class, &name))?;
            let plain = member
                .getattr_opt("__func__")?
                .unwrap_or_else(|| member.clone());
            let Some(mark) = plain.getattr_opt(OPERATION)? else {
                if plain.getattr_opt(DOOR)?.is_some() {
                    let error = StartupError::new_err(format!(
                        "{}.{name} is not a route, so nothing comes before or after it. Add \
                         @query or @command, or remove the mark.",
                        type_name(class)
                    ));
                    checking::keep(&mut failed, error, &plain)?;
                }
                continue;
            };
            let said = unit.json_names.as_deref().or(names_of[number].as_deref());
            let naming = Naming::read(said, &format!("{}.{name}", type_name(class)))?;
            tools.names.route.set(naming);
            tools.names.seen.take();
            let handler = Handler {
                tools,
                class,
                unit: &unit,
                version: version.as_ref(),
                number,
                feature: provider.feature,
                place: format!("{}.{name}", type_name(class)),
                name,
                function: member.clone(),
                mark: mark.extract()?,
                describe,
                access,
                chain: &chain,
                wrapper: wrappers[number].as_ref(),
            };
            let draft = match handler.compile(graph) {
                Ok(draft) => draft,
                Err(error) => {
                    let written = member.getattr_opt("__func__")?.unwrap_or_else(|| member.clone());
                    checking::keep(&mut failed, error, &written)?;
                    continue;
                }
            };
            let operation = &draft.operation;
            // `{id}` and `{name}` match the same requests.
            let place = (operation.method.clone(), shown(&operation.path));
            if let Some(other) = taken.insert(place, operation.name.clone()) {
                let error = StartupError::new_err(format!(
                    "{} and {other} both serve {} {}. Give one of them another path.",
                    operation.name, operation.method, operation.path
                ));
                let written = member.getattr_opt("__func__")?.unwrap_or_else(|| member.clone());
                checking::keep(&mut failed, error, &written)?;
                continue;
            }
            drafts.push(draft);
        }
    }
    checking::stop_if(failed)?;
    Ok(drafts)
}

struct Handler<'a, 'py> {
    tools: &'a Tools<'py>,
    class: &'a Bound<'py, PyAny>,
    unit: &'a UnitMark<'py>,
    version: Option<&'a Versioned>,
    number: usize,
    /// The feature of the unit.
    feature: Option<u32>,
    name: String,
    place: String,
    function: Bound<'py, PyAny>,
    mark: OperationMark<'py>,
    describe: bool,
    access: &'a Access<'py>,
    chain: &'a Chain<'py>,
    wrapper: Option<&'a Bound<'py, PyAny>>,
}

impl<'py> Handler<'_, 'py> {
    fn compile(self, graph: &mut Wiring<'_, '_, 'py>) -> PyResult<Draft> {
        let Self {
            tools,
            class,
            unit,
            place,
            function,
            mark,
            ..
        } = &self;
        let streams = mark.streams;
        self.check_function()?;
        self.check_mark()?;
        let said = self.access.route(place, mark.public, mark.allow.as_ref())?;
        if unit.max_inflight.is_some_and(|most| most < 1) {
            stop!("max_inflight of {} must be 1 or more", type_name(class));
        }
        let path = self.path()?;
        if !v2_runtime::valid_path(&path) {
            stop!("{place}: the path '{path}' is not valid. A {{name}} fills a whole part of it.");
        }
        let names = placeholders(&path);
        let hints = tools.hints(function, place)?;
        // What is not JSON leaves the type here, so the rest of this sees only JSON.
        let raw = mark.raw;
        let out = match streams || mark.session {
            true => None,
            false if raw => Some(Arc::new(super::raw::answer(tools, &hints, place)?)),
            false => super::out::split(tools, &hints, place)?.map(Arc::new),
        };
        if let Some(out) = &out {
            out.check(place, mark.share, mark.once, mark.etag)?;
        }
        let passed = match hints.get_item("return")? {
            Some(hint) if streams => passed_type(tools, &hint)?,
            _ => None,
        };
        let mut session = None;
        let passes = passed.is_some() && !tools.is_async_generator(function)?;
        match &passed {
            Some(item) => {
                let value = item.is_instance_of::<PyType>() && is_value(item);
                let event = own(item, "__vector2_event__")?.is_some();
                if passes && !value && !event && tools.is_dataclass(item)? {
                    // Checked against the `@state` methods once all are read.
                    let passed = (place.to_string(), item.clone().unbind());
                    graph.world().flows.passed.push(passed);
                } else if passes && !value && !event {
                    stop!(
                        "{place} returns Flow[{0}]. A flow that is passed on holds an @event of the \
                         app, or str, int or bool from a module. Loop over it and yield.",
                        type_name(item)
                    );
                }
                tools.check_value(item, place)?;
            }
            None => tools.check_answer(&hints, place)?,
        }
        if mark.session
            && let Some(hint) = hints.get_item("return")?
            && !is_class::<PyNone>(&hint)
        {
            stop!("{place}: a @session answers nothing. Write -> None and send with the session.");
        }

        let mut path_params: Vec<Option<Param>> = vec![None; names.len()];
        let mut query_params = Vec::new();
        let mut body = None;
        let mut sources = Vec::new();
        let mut asked = Vec::new();
        let mut params = Vec::new();
        // For the rules: the name, type and place of the ids, and of the body.
        let mut ids = Vec::new();
        let mut taken_body = None;
        for parameter in tools.parameters(function)?.into_iter().skip(1) {
            let here = format!("{place}({})", parameter.name);
            if parameter.kind != Parameter::PLAIN {
                stop!("{here}: use plain parameters, without *, ** or /");
            }
            let Some(hint) = hints.get_item(&parameter.name)? else {
                stop!("{here} needs a type, such as {}: int", parameter.name);
            };
            if tools.is_session(&hint)? {
                if !mark.session {
                    stop!("{here}: only a @session takes a Session. Mark the method @session.");
                }
                if session.is_some() {
                    stop!("{here}: there is one session. Remove the second Session.");
                }
                // Messages of a session keep the Python names.
                session = Some(Arc::new(tools.session_shape(&hint, &here)?));
                sources.push(Source::Session);
                continue;
            }
            if let Some(wanted) = tools.injected(&hint)? {
                let mut want = graph.world().want(&parameter.name, &wanted, &here)?;
                want.optional = parameter.default.is_some();
                let node = graph.ask(&want, &here, &module_of(class), self.feature);
                asked.push(node.map_err(|error| raise(graph, error))?);
                sources.push(Source::Injected(From::Caller));
                continue;
            }
            refuse_provided(tools, graph, &hint, &parameter.name, &here)?;
            if super::raw::is_request(&hint)? {
                if !raw {
                    stop!("{here}: only a @raw route takes the Request. Mark the method @raw, or take typed values.");
                }
                if sources.iter().any(|one| matches!(one, Source::Request)) {
                    stop!("{here}: there is one request. Remove the second Request.");
                }
                sources.push(Source::Request);
                continue;
            }
            if is_class::<Caller>(&hint) {
                if mark.public {
                    stop!("{here}: a public handler has no caller");
                }
                sources.push(Source::Caller);
                continue;
            }
            if is_class::<LastEventId>(&hint) {
                sources.push(Source::LastEventId);
                continue;
            }
            if is_class::<ClientAddress>(&hint) {
                sources.push(Source::Client);
                continue;
            }
            if language_type(&hint)? {
                if raw {
                    stop!("{here}: a @raw route takes no Language. Read Accept-Language from the Request.");
                }
                if mark.share {
                    stop!("{place}: a Language can differ between requests. Remove share=True.");
                }
                if mark.once {
                    stop!("{place}: once=True can replay an answer in another language. Remove once=True.");
                }
                sources.push(Source::Language(hint.unbind()));
                continue;
            }
            if raw && !names.contains(&parameter.name) && !is_class::<LastEventId>(&hint) {
                stop!(
                    "{here}: a @raw route takes the Request, the Caller, the values of its path and what is \
                     injected. Read the query, the headers and the body from the Request."
                );
            }
            if let Some(form) = tools.edge(|| super::form_in::read(tools, &hint, &here))? {
                if mark.session || streams || mark.share || mark.once {
                    stop!("{here} is a form, which goes with a @command without once= and share= only.");
                }
                if mark.method == "GET" {
                    stop!("{here} is a form, which is sent with a @command, not a @query.");
                }
                if body.is_some() || sources.iter().any(|one| matches!(one, Source::Form(_))) {
                    stop!("{here}: there is only one body. Put both parts into one form class.");
                }
                sources.push(Source::Form(Arc::new(form)));
                continue;
            }
            let at = names.iter().position(|name| *name == parameter.name);
            if let Some(marked) = tools.placed(&hint, &here)? {
                if at.is_some() {
                    stop!("{here} is part of the path, so it takes no Header(), Cookie() or Query()");
                }
                let placed = tools.edge(|| placed::compile(tools, &parameter, &hint, marked, &here))?;
                params.extend(placed.params);
                sources.push(Source::Query(query_params.len(), placed.argument));
                query_params.push(placed.param);
                continue;
            }
            let shape = tools.edge(|| tools.shape(&hint, &here))?;
            if shape.is_body() && at.is_none() {
                if mark.session {
                    stop!("{here}: a session has no body. Take it as a message of the Session.");
                }
                if streams {
                    stop!(
                        "{here} comes from the request body, but a stream has none. Use @query or \
                         @command."
                    );
                }
                if body.is_some() || sources.iter().any(|one| matches!(one, Source::Form(_))) {
                    stop!("{here}: there is only one body. Put both parts into one dataclass.");
                }
                if shape.nullable || parameter.default.is_some() {
                    stop!(
                        "{here} is the body. It is always required, so it needs no default. For a \
                         list or filters in the query, write Annotated[..., Query()]."
                    );
                }
                let (ty, builder) = shape.checked();
                params.push(named(&parameter.name, Slot::Body, ty.clone(), true));
                body = Some(ty);
                taken_body = Some((hint.clone(), sources.len()));
                sources.push(match builder.has_checks() {
                    true => Source::CheckedBody(builder),
                    false => Source::Body(builder),
                });
                continue;
            }
            let outside = match at {
                Some(_) => parameter.name.clone(),
                None => tools.edge(|| tools.outside(&parameter.name, Some(&hint), &here))?,
            };
            let (param, argument) = single(&parameter, &outside, shape, &here)?;
            match at {
                Some(_) if argument.default.is_some() => {
                    stop!("{here} is part of the path and cannot have a default")
                }
                Some(at) => {
                    params.push(named(&parameter.name, Slot::Path(at), param.ty().clone(), true));
                    path_params[at] = Some(param);
                    ids.push((parameter.name.clone(), hint.clone(), sources.len()));
                    sources.push(Source::Path(at, argument));
                }
                None => {
                    let required = argument.default.is_none();
                    params.push(named(&outside, Slot::Query, param.ty().clone(), required));
                    sources.push(Source::Query(query_params.len(), argument));
                    query_params.push(param);
                }
            }
        }
        if mark.session && session.is_none() {
            stop!("{place}: a @session takes `session: Session[In, Out]`. Add it.");
        }
        unique(&params, &query_params, place)?;
        for (at, name) in names.iter().enumerate() {
            if names[..at].contains(name) {
                stop!("{place}: {path} uses the same name twice");
            }
            if path_params[at].is_none() {
                stop!("{place}: {path} has {{{name}}}, but no such parameter");
            }
        }
        // A read with a body is served with QUERY (RFC 10008). It stays a read.
        let method = match &*mark.method {
            "GET" if body.is_some() => Method::QUERY,
            method => Method::from_bytes(method.as_bytes()).expect("checked"),
        };
        if mark.share {
            let client = sources.iter().any(|source| matches!(source, Source::Client));
            let asked_again = said.permission.as_ref().map(|name| self.access.fresh(name)).transpose()?;
            if client
                || asked_again == Some(true)
                || self.asks_rules(said.permission.as_deref())?
            {
                stop!(
                    "{place}: share=True gives one answer to many requests, so it cannot have a \
                     rule with allow or take the ClientAddress. Remove share=True."
                );
            }
            if !self.chain.is_empty() {
                stop!(
                    "{place}: share=True computes once for many requests, so its guards and \
                     arounds would run for one of them only. Remove share=True, or the guards= \
                     and around= of App, of the feature and of the unit."
                );
            }
        }
        if mark.etag && method != Method::GET {
            stop!("{place}: etag=True needs a GET route, and this one is {method}");
        }
        let rules = match &said.permission {
            Some(permission) => self.rules(graph, permission, &path, &ids, taken_body, &mut asked)?,
            None => None,
        };
        let hooks = self.chained(graph, &mut asked)?;
        let door = self.door()?;
        let form = sources.iter().find_map(|one| match one {
            Source::Form(form) => Some(form.clone()),
            _ => None,
        });
        if let (Some(_), Some(door)) = (&form, &door) {
            stop!("{place}: a route with a step of the module {} cannot take a form.", door.module);
        }
        if mark.once && (mark.public || door.is_some() || streams || mark.session) {
            stop!(
                "{place}: once=True keeps one key for each caller, inside the transaction of a command. \
                 A public route has no caller to own the key, and a step of a module around the \
                 route (such as @paid) or a stream is not inside that transaction. Remove once=True."
            );
        }
        if let (true, Some(door)) = (raw, &door) {
            stop!("{place}: a route with a step of the module {} cannot be @raw.", door.module);
        }
        self.check_door_rows(door.as_ref(), said.permission.as_deref())?;
        let command = mark.method != "GET" && !streams && !mark.session;
        let lock = super::lock::of(&mark.lock, self.unit.lock.as_ref(), command, place)?;
        let answers = match streams || mark.session {
            true => None,
            false => tools.edge(|| self.answers(&names, &hints, out.as_deref(), form.as_deref()))?,
        };
        if let (Some(out), Some(said)) = (&out, &answers)
            && !out.reply
            && said.success.status == http::StatusCode::NO_CONTENT
        {
            stop!("{place}: success=NoContent() has no body. Remove it, or return None.");
        }
        // Of a stream the type is `AsyncIterator[T]`: the promise is that of `T`.
        if let (Some(out), Some(said)) = (&out, &answers)
            && (out.file || out.redirect)
            && matches!(said.success.status, http::StatusCode::CREATED | http::StatusCode::ACCEPTED)
        {
            stop!("{place}: a File and a Redirect have statuses of their own. Remove Created or Accepted.");
        }
        let promised = match hints.get_item("return")? {
            Some(hint) if streams => match tools.origin(&hint)? {
                Some(_) => tools.args(&hint)?.into_iter().next(),
                None => None,
            },
            Some(hint) if !mark.session => Some(hint),
            _ => None,
        };
        // What goes in is named by now: the answer is collected apart.
        let taken = tools.names.seen.take();
        let promise = match promised {
            Some(hint) if !mark.session => tools.edge(|| Promise::of(tools, &hint, place))?.map(Arc::new),
            _ => None,
        };
        let answered = tools.names.seen.replace(taken);
        let sent_names = Renames::of(&tools.names.seen.borrow());
        Ok(Draft {
            operation: Operation {
                name: place.clone(),
                method,
                path,
                public: mark.public,
                allow: said.permission,
                fresh: self.fresh()?,
                essential: mark.essential,
                streams,
                passes,
                is_async: tools.is_coroutine(function)?,
                etag: mark.etag,
                client: sources
                    .iter()
                    .any(|source| matches!(source, Source::Client)),
                version: self.version.and_then(|version| version.dates.clone()),
                rate: self.rate()?,
                adaptive: self.adaptive()?,
                unit: self.number,
                function: self.name.clone(),
                gate: unit.max_inflight.map(|most| most as usize),
                path_params: path_params.into_iter().flatten().collect(),
                query_params,
                body,
                sources,
                params,
                about: match self.describe {
                    true => describe::about(tools.py, function)?,
                    false => String::new(),
                },
                output: match streams {
                    _ if !self.describe || mark.session => None,
                    true => tools.edge(|| describe::item(tools, &hints, place)),
                    false => tools.edge(|| describe::output(tools, &hints, place)),
                },
                sent_names,
                answer_names: Renames::of(&answered),
                needs: Request::default(),
                rules,
                hooks,
                share: mark.share,
                once: mark.once,
                lock,
                session,
                door,
                answers,
                promise,
                out,
                unnamed: None,
                caught: Vec::new(),
                after: Vec::new(),
            },
            asked,
        })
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

    fn asks_rules(&self, permission: Option<&str>) -> PyResult<bool> {
        Ok(match permission {
            Some(name) => !self.access.rules_of(name)?.is_empty(),
            None => false,
        })
    }

    /// An `allow=` of a step, such as `@paid`, is checked by its module. It gives the
    /// route no rows of `only`, so it must be the one of the route.
    fn check_door_rows(&self, door: Option<&Gated>, route: Option<&str>) -> PyResult<()> {
        let Some(door) = door else { return Ok(()) };
        for (name, value) in &door.options {
            if let ("allow", Owned::Text(permission)) = (name.as_str(), value)
                && route != Some(permission.as_str())
                && self.access.filters(permission)?
            {
                stop!(
                    "{}: {permission:?} has a rule with only, which counts only for allow= of the route. \
                     Put allow= with it on @query or @command too.",
                    self.place
                );
            }
        }
        Ok(())
    }

    /// The mark of a module with a step around the handler.
    fn door(&self) -> PyResult<Option<Gated>> {
        let plain = self.function.getattr_opt("__func__")?;
        let plain = plain.as_ref().unwrap_or(&self.function);
        let Some(mark) = plain.getattr_opt(DOOR)? else { return Ok(None) };
        let (module, options) = read_mark(self.tools, &mark, &self.place, DOOR)?;
        if self.mark.streams || self.mark.session || self.mark.etag {
            stop!(
                "{}: a route with a step of the module {module} cannot be a stream or a session or \
                 have etag=True. Remove one of them.",
                self.place
            );
        }
        let plain = |value: &Owned| {
            matches!(value, Owned::Null | Owned::Bool(_) | Owned::Int(_) | Owned::Text(_))
        };
        if options.iter().any(|(_, value)| !plain(value)) {
            stop!("{}: an option of {module} around a route is None, a bool, int or str", self.place);
        }
        Ok(Some(Gated { module, options }))
    }

    /// The rules of the permission: their objects are asked of the graph, and
    /// Python works out once what each one needs.
    fn rules(
        &self,
        graph: &mut Wiring<'_, '_, 'py>,
        permission: &str,
        // The whole path of the route: it says which model `{id}` is about.
        address: &str,
        ids: &[(String, Bound<'py, PyAny>, usize)],
        body: Option<(Bound<'py, PyAny>, usize)>,
        asked: &mut Vec<NodeId>,
    ) -> PyResult<Option<Rules>> {
        let rules = self.access.rules_of(permission)?;
        let fresh = self.access.fresh(permission)?;
        if rules.is_empty() && !fresh {
            return Ok(None);
        }
        let py = self.tools.py;
        for class in &rules {
            let name = type_name(class);
            let want = graph.world().want(&name, class, &self.place)?;
            let node = graph.ask(&want, &self.place, &module_of(self.class), self.feature);
            asked.push(node.map_err(|error| raise(graph, error))?);
        }
        let given = ids.iter().map(|(name, hint, _)| (name, hint));
        let given = PyList::new(py, given.collect::<Vec<_>>())?;
        let count = rules.len();
        let classes = PyTuple::new(py, rules)?;
        let planned = py.import("vector2.roles._plan")?.call_method1(
            "route",
            (
                &self.place,
                permission,
                classes,
                given,
                body.as_ref().map(|(hint, _)| hint),
                address,
                fresh,
            ),
        )?;
        let (spec, keys): (Py<PyAny>, Vec<usize>) = planned.extract()?;
        let keys = keys.iter().map(|&at| ids[at].2).collect();
        let check = py.import("vector2.roles._guard")?.getattr("check")?;
        Ok(Some(Rules {
            spec,
            check: check.unbind(),
            keys,
            body: body.map(|(_, at)| at),
            rules: vec![From::Caller; count],
            fresh,
        }))
    }

    /// Asks the graph for the objects of the guards and arounds. `Draft::finish`
    /// says where each one comes from.
    fn chained(
        &self,
        graph: &mut Wiring<'_, '_, 'py>,
        asked: &mut Vec<NodeId>,
    ) -> PyResult<Option<Chained>> {
        if self.chain.is_empty() {
            return Ok(None);
        }
        for class in self.chain.guards.iter().chain(&self.chain.arounds) {
            let name = type_name(class);
            let want = graph.world().want(&name, class, &self.place)?;
            let node = graph.ask(&want, &self.place, &module_of(self.class), self.feature);
            asked.push(node.map_err(|error| raise(graph, error))?);
        }
        Ok(Some(Chained {
            guards: vec![From::Caller; self.chain.guards.len()],
            arounds: vec![From::Caller; self.chain.arounds.len()],
        }))
    }

    fn check_function(&self) -> PyResult<()> {
        let (tools, function, place) = (self.tools, &self.function, &self.place);
        if !tools.is_function(function)? {
            stop!("{place}: @query, @command, @stream or @session must be the top decorator of a method");
        }
        if tools.is_generator(function)? {
            stop!("{place}: a handler cannot yield. Use @stream and async def.");
        }
        let yields = tools.is_async_generator(function)?;
        if self.mark.session && (yields || !tools.is_coroutine(function)?) {
            stop!("{place}: a @session is an `async def` without yield. Send with the session.");
        }
        if yields && !self.mark.streams {
            stop!("{place}: a handler returns one value, it cannot yield. Use @stream.");
        }
        if self.mark.streams && !yields && !self.returns_flow()? {
            stop!(
                "{place}: a @stream is an `async def` with `yield`, or a method that returns \
                 Flow[T]"
            );
        }
        Ok(())
    }

    fn returns_flow(&self) -> PyResult<bool> {
        let hints = self.tools.hints(&self.function, &self.place)?;
        Ok(match hints.get_item("return")? {
            Some(hint) => passed_type(self.tools, &hint)?.is_some(),
            None => false,
        })
    }

    fn check_mark(&self) -> PyResult<()> {
        let (mark, place) = (&self.mark, &self.place);
        if mark.method != "GET" && !COMMANDS.contains(&&*mark.method) {
            stop!(
                "{place}: a command uses one of {}, not '{}'",
                COMMANDS.join(", "),
                mark.method
            );
        }
        Ok(())
    }

    fn fresh(&self) -> PyResult<Option<u32>> {
        let (mark, place) = (&self.mark, &self.place);
        let Some(text) = &mark.fresh else { return Ok(None) };
        if mark.public {
            stop!("{place}: use either public=True or fresh, because a login needs a caller");
        }
        match v2_config::login_age(text) {
            Some(seconds) => Ok(Some(seconds)),
            None => stop!("{place}: fresh is a time such as \"5m\" or \"1h\" (s, m, h or d, at most 30d)"),
        }
    }

    fn rate(&self) -> PyResult<Option<RouteRate>> {
        let Some(rate) = &self.mark.rate else {
            return Ok(None);
        };
        let read = || {
            let seconds = match &*rate.getattr("per").ok()?.extract::<String>().ok()? {
                "second" => 1,
                "minute" => 60,
                "hour" => 3600,
                _ => return None,
            };
            RouteRate::new(rate.getattr("requests").ok()?.extract().ok()?, seconds)
        };
        match read() {
            Some(rate) => Ok(Some(rate)),
            None => stop!(
                "{}: rate needs a Rate with 1 or more requests per 'second', 'minute' or 'hour'",
                self.place
            ),
        }
    }

    fn adaptive(&self) -> PyResult<Option<AdaptiveLimit>> {
        let Some(limit) = &self.mark.adaptive else {
            return Ok(None);
        };
        let read = || {
            let target: u32 = limit.getattr("target_ms").ok()?.extract().ok()?;
            AdaptiveLimit::new(
                limit.getattr("minimum").ok()?.extract().ok()?,
                limit.getattr("maximum").ok()?.extract().ok()?,
                Duration::from_millis(target.into()),
            )
        };
        match read() {
            Some(limit) => Ok(Some(limit)),
            None => stop!(
                "{}: adaptive needs an AdaptiveLimit with 1 <= minimum <= maximum <= 65535 and a \
                 target_ms of 1 or more",
                self.place
            ),
        }
    }

    fn path(&self) -> PyResult<String> {
        let own = |path: &Option<String>, name: &str| match path {
            Some(path) => path.clone(),
            None => format!("/{}", kebab(name)),
        };
        let base = own(&self.unit.path, &type_name(self.class));
        let last = own(&self.mark.path, &self.name);
        for part in [&base, &last] {
            if !part.starts_with('/') {
                stop!("{}: path '{part}' must start with /", self.place);
            }
        }
        let path = format!("{}/{}", base.trim_end_matches('/'), last.trim_matches('/'));
        let path = path.trim_end_matches('/');
        let path = if path.is_empty() { "/" } else { path };
        match self.version {
            Some(version) => version.path(&type_name(self.class), &base, path),
            None => Ok(path.into()),
        }
    }
}

/// Without this a client could send the value in the body.
pub(super) fn refuse_provided<'py>(
    tools: &Tools<'py>,
    graph: &mut Wiring<'_, '_, 'py>,
    hint: &Bound<'py, PyAny>,
    name: &str,
    here: &str,
) -> PyResult<()> {
    let strip = |hint: Bound<'py, PyAny>| match tools.is_origin(&hint, &tools.annotated)? {
        true => Ok(tools.args(&hint)?.remove(0)),
        false => PyResult::Ok(hint),
    };
    let mut wanted = strip(hint.clone())?;
    let many = tools.is_list(&wanted)?;
    if many {
        wanted = strip(tools.args(&wanted)?.remove(0))?;
    }
    if !wanted.is_instance_of::<pyo3::types::PyType>() {
        return Ok(());
    }
    if is_contract(&wanted)? {
        let shown = type_name(hint);
        stop!("{here} is the contract {shown}. Write {name}: Inject[{shown}].");
    }
    let ty = graph.world().type_id(&wanted);
    let found = graph
        .provider_of(ty, many)
        .map(|found| found.map(String::from));
    if let Some(provider) = found.map_err(|error| raise(graph, error))? {
        let shown = type_name(hint);
        stop!("{here} is a {shown}, which {provider} provides. Write {name}: Inject[{shown}].");
    }
    Ok(())
}

/// The error of the graph, or the Python error that caused it.
pub(super) fn raise(graph: &mut Wiring<'_, '_, '_>, error: v2_core::StartupError) -> PyErr {
    graph
        .world()
        .failed
        .take()
        .unwrap_or_else(|| from_core(error))
}

fn named(name: &str, slot: Slot, ty: Type, required: bool) -> Named {
    Named {
        name: name.into(),
        slot,
        ty,
        required,
    }
}

/// Each name that a client sends stands for one parameter, and each name of the
/// query, each header and each cookie is read by one.
fn unique(params: &[Named], query: &[Param], place: &str) -> PyResult<()> {
    for (at, one) in params.iter().enumerate() {
        if params[..at].iter().any(|other| other.name == one.name) {
            stop!("{place}: two parameters are sent as '{}'. Rename one of them.", one.name);
        }
    }
    for (at, one) in query.iter().enumerate() {
        let header = |param: &Param| match param.origin() {
            Origin::Header(name) => Some(name.clone()),
            _ => None,
        };
        let cookie = |param: &Param| matches!(param.origin(), Origin::Cookie).then(|| param.name().to_owned());
        for other in &query[..at] {
            if header(one).is_some() && header(one) == header(other) {
                stop!("{place}: two parameters read the header {}. Keep one.", other.name());
            }
            if cookie(one).is_some() && cookie(one) == cookie(other) {
                stop!("{place}: two parameters read the cookie {}. Keep one.", other.name());
            }
        }
    }
    Ok(())
}

/// A path or query parameter: one value, never null when it is sent.
fn single(parameter: &Parameter<'_>, name: &str, shape: Shape, here: &str) -> PyResult<(Param, Argument)> {
    if shape.is_body() {
        stop!("{here} is part of the path and must be a single value");
    }
    if matches!(shape.builder, Builder::Secret) {
        stop!("{here} is a Secret. Addresses end up in logs, so take it in the body.");
    }
    if matches!(shape.ty, Type::Union(_)) {
        stop!(
            "{here} is a union. A path or query value takes one type, such as str or int. Write \
             that one type."
        );
    }
    if shape.nullable && parameter.default.is_none() {
        stop!("{here} can be None only when it is left out. Add `= None`.");
    }
    let (ty, builder) = shape.checked();
    if let Some(default) = &parameter.default
        && !keeps_rules(&ty, default)
    {
        stop!(
            "{here}: the default {} breaks the parameter's own rules",
            default.repr()?
        );
    }
    let param = Param::new(name, ty);
    let default = parameter
        .default
        .as_ref()
        .map(|value| value.clone().unbind());
    // A sent value is never null, so null stands for the default.
    let param = match default {
        Some(_) => param.or(Value::Null),
        None => param,
    };
    Ok((param, Argument { builder, default }))
}

/// What a flow of a module can pass on to a client.
fn is_value(item: &Bound<'_, PyAny>) -> bool {
    is_class::<PyString>(item) || is_class::<PyInt>(item) || is_class::<PyBool>(item)
}

/// The names in `/orders/{id}`.
fn placeholders(path: &str) -> Vec<String> {
    let inside = |part: &str| part.split_once('}').map(|(name, _)| name.to_string());
    path.split('{').skip(1).filter_map(inside).collect()
}

/// The path without its names.
fn shown(path: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for c in path.chars() {
        inside &= c != '}';
        if !inside {
            out.push(c);
        }
        inside |= c == '{';
    }
    out
}

/// `OrderItems` and `order_items` both become `order-items`.
fn kebab(name: &str) -> String {
    let letters: Vec<char> = name.chars().collect();
    let mut out = String::new();
    for (at, c) in letters.iter().enumerate() {
        let before = at.checked_sub(1).map(|at| letters[at]);
        let after = letters.get(at + 1);
        if c.is_ascii_uppercase()
            && before.is_some_and(|before| {
                before.is_ascii_lowercase()
                    || before.is_ascii_digit()
                    || (before.is_ascii_uppercase() && after.is_some_and(char::is_ascii_lowercase))
            })
        {
            out.push('-');
        }
        out.push(if *c == '_' {
            '-'
        } else {
            c.to_ascii_lowercase()
        });
    }
    out.trim_matches('-').into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_become_paths() {
        for (name, path) in [
            ("Orders", "orders"),
            ("HTTPLogs", "http-logs"),
            ("get_all", "get-all"),
            ("V2Api", "v2-api"),
        ] {
            assert_eq!(kebab(name), path);
        }
        assert_eq!(placeholders("/a/{id}/b/{name}"), ["id", "name"]);
        assert_eq!(shown("/a/{id}/b/{name}"), "/a/{}/b/{}");
    }
}
