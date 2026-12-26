//! Compiles the methods of a unit into operations: what the network thread
//! checks, and where each argument of the handler comes from.

use std::collections::HashMap;
use std::time::Duration;

use http::Method;
use pyo3::prelude::*;
use v2_inject::{From, Graph, NodeId, Plan, Provider, Request};
use v2_router::Param;
use v2_runtime::Version;
use v2_schema::{Named, Slot, Type, Value};
use v2_security::{AdaptiveLimit, RouteRate, valid_permission};

use super::build::Builder;
use super::contract::is_contract;
use super::describe;
use super::marks::{OPERATION, OperationMark, UNIT, UnitMark};
use super::shape::{Shape, keeps_rules};
use super::tools::{Parameter, Tools, module_of, own, type_name};
use super::version::{self, Versioned};
use super::world::PyWorld;
use crate::errors::{from_core, stop};
use crate::values::{Caller, ClientAddress, is_class};

const COMMANDS: [&str; 4] = ["POST", "PUT", "PATCH", "DELETE"];

/// A path or query parameter on its way to Python.
pub(crate) struct Argument {
    builder: Builder,
    /// Used as it is, when the parameter was not sent.
    default: Option<Py<PyAny>>,
}

impl Argument {
    pub fn parts(&self) -> (&Builder, Option<&Py<PyAny>>) {
        (&self.builder, self.default.as_ref())
    }

    pub fn build<'py>(&self, py: Python<'py>, value: &Value) -> PyResult<Bound<'py, PyAny>> {
        match (value, &self.default) {
            (Value::Null, Some(default)) => Ok(default.bind(py).clone()),
            _ => self.builder.value(py, value),
        }
    }
}

/// Where an argument of a handler comes from.
pub(crate) enum Source {
    Caller,
    Client,
    Path(usize, Argument),
    Query(usize, Argument),
    Body(Builder),
    Injected(From),
}

/// One handler, ready to be served.
pub(crate) struct Operation {
    /// `Orders.get`
    pub name: String,
    pub method: Method,
    pub path: String,
    pub public: bool,
    pub allow: Option<String>,
    pub essential: bool,
    pub streams: bool,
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
    /// The docstring and the type of the answer. Empty without modules in use.
    pub about: String,
    pub output: Option<Type>,
    /// What is made for each request.
    pub needs: Request,
}

/// An operation whose needs have no place in the plan yet.
pub(crate) struct Draft {
    operation: Operation,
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

type Wiring<'w, 't, 'py> = Graph<'w, PyWorld<'t, 'py>>;

/// Every operation of the units, in order.
pub(crate) fn compile<'py>(
    tools: &Tools<'py>,
    graph: &mut Wiring<'_, '_, 'py>,
    units: &[(Provider, Bound<'py, PyAny>)],
    // Modules are in use, so the routes are described for them.
    describe: bool,
) -> PyResult<Vec<Draft>> {
    let mut drafts: Vec<Draft> = Vec::new();
    let mut taken: HashMap<(Method, String), String> = HashMap::new();
    for (number, (provider, class)) in units.iter().enumerate() {
        let unit = own(class, UNIT)?.expect("a unit has its mark");
        let unit: UnitMark = unit.extract()?;
        let version = version::of(class)?;
        for name in class.dir()? {
            let name: String = name.extract()?;
            let member = tools.getattr_static.call1((class, &name))?;
            let plain = member
                .getattr_opt("__func__")?
                .unwrap_or_else(|| member.clone());
            let Some(mark) = plain.getattr_opt(OPERATION)? else {
                continue;
            };
            let draft = Handler {
                tools,
                class,
                unit: &unit,
                version: version.as_ref(),
                number,
                feature: provider.feature,
                place: format!("{}.{name}", type_name(class)),
                name,
                function: member,
                mark: mark.extract()?,
                describe,
            }
            .compile(graph)?;
            let operation = &draft.operation;
            // `{id}` and `{name}` match the same requests.
            let place = (operation.method.clone(), shown(&operation.path));
            if let Some(other) = taken.insert(place, operation.name.clone()) {
                stop!(
                    "{} and {other} both serve {} {}. Give one of them another path.",
                    operation.name,
                    operation.method,
                    operation.path
                );
            }
            drafts.push(draft);
        }
    }
    Ok(drafts)
}

struct Handler<'a, 'py> {
    tools: &'a Tools<'py>,
    class: &'a Bound<'py, PyAny>,
    unit: &'a UnitMark,
    version: Option<&'a Versioned>,
    number: usize,
    /// The feature of the unit.
    feature: Option<u32>,
    name: String,
    place: String,
    function: Bound<'py, PyAny>,
    mark: OperationMark<'py>,
    describe: bool,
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
        if unit.max_inflight.is_some_and(|most| most < 1) {
            stop!("max_inflight of {} must be 1 or more", type_name(class));
        }
        let path = self.path()?;
        if !v2_runtime::valid_path(&path) {
            stop!("{place}: the path '{path}' is not valid. A {{name}} fills a whole part of it.");
        }
        let names = placeholders(&path);
        let hints = tools.hints(function, place)?;
        tools.check_answer(&hints, place)?;

        let mut path_params: Vec<Option<Param>> = vec![None; names.len()];
        let mut query_params = Vec::new();
        let mut body = None;
        let mut sources = Vec::new();
        let mut asked = Vec::new();
        let mut params = Vec::new();
        for parameter in tools.parameters(function)?.into_iter().skip(1) {
            let here = format!("{place}({})", parameter.name);
            if parameter.kind != Parameter::PLAIN {
                stop!("{here}: use plain parameters, without *, ** or /");
            }
            let Some(hint) = hints.get_item(&parameter.name)? else {
                stop!("{here} needs a type, such as {}: int", parameter.name);
            };
            if let Some(wanted) = tools.injected(&hint)? {
                let mut want = graph.world().want(&parameter.name, &wanted, &here)?;
                want.optional = parameter.default.is_some();
                let node = graph.ask(&want, &here, &module_of(class), self.feature);
                asked.push(node.map_err(|error| self.raise(graph, error))?);
                sources.push(Source::Injected(From::Caller));
                continue;
            }
            self.refuse_provided(graph, &hint, &parameter.name, &here)?;
            if is_class::<Caller>(&hint) {
                if mark.public {
                    stop!("{here}: a public handler has no caller");
                }
                sources.push(Source::Caller);
                continue;
            }
            if is_class::<ClientAddress>(&hint) {
                sources.push(Source::Client);
                continue;
            }
            let shape = tools.shape(&hint, &here)?;
            let at = names.iter().position(|name| *name == parameter.name);
            if shape.is_body() && at.is_none() {
                if streams {
                    stop!(
                        "{here} comes from the request body, but a stream has none. Use @query or \
                         @command."
                    );
                }
                if body.is_some() {
                    stop!("{here}: there is only one body. Put both parts into one dataclass.");
                }
                if shape.nullable || parameter.default.is_some() {
                    stop!("{here} is the body. It is always required, so it needs no default.");
                }
                let (ty, builder) = shape.checked();
                params.push(named(&parameter.name, Slot::Body, ty.clone(), true));
                body = Some(ty);
                sources.push(Source::Body(builder));
                continue;
            }
            let (param, argument) = single(&parameter, shape, &here)?;
            match at {
                Some(_) if argument.default.is_some() => {
                    stop!("{here} is part of the path and cannot have a default")
                }
                Some(at) => {
                    params.push(named(&parameter.name, Slot::Path(at), param.ty().clone(), true));
                    path_params[at] = Some(param);
                    sources.push(Source::Path(at, argument));
                }
                None => {
                    let required = argument.default.is_none();
                    params.push(named(&parameter.name, Slot::Query, param.ty().clone(), required));
                    sources.push(Source::Query(query_params.len(), argument));
                    query_params.push(param);
                }
            }
        }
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
        if mark.etag && method != Method::GET {
            stop!("{place}: etag=True needs a GET route, and this one is {method}");
        }
        Ok(Draft {
            operation: Operation {
                name: place.clone(),
                method,
                path,
                public: mark.public,
                allow: mark.allow.clone(),
                essential: mark.essential,
                streams,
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
                output: (self.describe && !streams)
                    .then(|| describe::output(tools, &hints, place))
                    .flatten(),
                needs: Request::default(),
            },
            asked,
        })
    }

    /// Without this a client could send the value in the body.
    fn refuse_provided(
        &self,
        graph: &mut Wiring<'_, '_, 'py>,
        hint: &Bound<'py, PyAny>,
        name: &str,
        here: &str,
    ) -> PyResult<()> {
        let tools = self.tools;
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
        if let Some(provider) = found.map_err(|error| self.raise(graph, error))? {
            let shown = type_name(hint);
            stop!("{here} is a {shown}, which {provider} provides. Write {name}: Inject[{shown}].");
        }
        Ok(())
    }

    fn raise(&self, graph: &mut Wiring<'_, '_, 'py>, error: v2_core::StartupError) -> PyErr {
        graph
            .world()
            .failed
            .take()
            .unwrap_or_else(|| from_core(error))
    }

    fn check_function(&self) -> PyResult<()> {
        let (tools, function, place) = (self.tools, &self.function, &self.place);
        if !tools.is_function(function)? {
            stop!("{place}: @query, @command or @stream must be the top decorator of a method");
        }
        if tools.is_generator(function)? {
            stop!("{place}: a handler cannot yield. Use @stream and async def.");
        }
        let yields = tools.is_async_generator(function)?;
        if yields && !self.mark.streams {
            stop!("{place}: a handler returns one value, it cannot yield. Use @stream.");
        }
        if self.mark.streams && !yields {
            stop!("{place}: a @stream is an `async def` with `yield`");
        }
        Ok(())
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
        if let Some(allow) = &mark.allow {
            if mark.public {
                stop!(
                    "{place}: use either public=True or allow, because a permission needs a caller"
                );
            }
            if !valid_permission(allow) {
                stop!(
                    "{place}: allow is a permission name up to 256 UTF-8 bytes without whitespace \
                     or controls"
                );
            }
        }
        Ok(())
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

fn named(name: &str, slot: Slot, ty: Type, required: bool) -> Named {
    Named {
        name: name.into(),
        slot,
        ty,
        required,
    }
}

/// A path or query parameter: one value, never null when it is sent.
fn single(parameter: &Parameter<'_>, shape: Shape, here: &str) -> PyResult<(Param, Argument)> {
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
    let param = Param::new(&parameter.name, ty);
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
