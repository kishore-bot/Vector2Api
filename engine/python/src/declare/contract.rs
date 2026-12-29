//! `@contract`: what a feature offers to the others. A `Protocol` with `async`
//! methods marked `@query` or `@command`, whose values can travel.

use pyo3::exceptions::PyTypeError;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyNone, PyTuple, PyType};
use v2_schema::{Type, parse_json, schema_of};

use super::build::Builder;
use super::marks::{CONTRACT, OPERATION, OperationMark};
use super::tools::{Parameter, Tools, own, type_name};
use crate::bridge::encode::Encoder;
use crate::errors::stop;
use crate::flows::passed_type;
use crate::values::is_class;

/// One value of a method: how it is checked, and how it is built again.
pub(crate) type Travel = (Type, Builder);

pub(crate) struct Value {
    pub name: String,
    /// It may be passed without its name.
    pub positional: bool,
    /// It has a default, so a caller may leave it out.
    optional: bool,
    travel: Travel,
}

pub(crate) struct Method {
    pub name: String,
    /// A `@command`, so the call may change data.
    pub writes: bool,
    pub values: Vec<Value>,
    /// None: it answers nothing, or a flow.
    answer: Option<Travel>,
    /// It answers `Flow[T]`, which the caller reads.
    pub flows: bool,
    /// One item of the flow, when it can cross services.
    item: Option<Travel>,
}

/// A contract, read once.
pub(crate) struct ContractSpec {
    pub name: String,
    pub methods: Vec<Method>,
    /// Only for the copies of the flavor `dev`.
    encoder: Encoder,
}

#[pyfunction(name = "contract")]
pub(crate) fn mark_contract<'py>(class: Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
    let tools = Tools::new(class.py())?;
    if !class.is_instance_of::<PyType>() || !tools.is_protocol(&class) {
        stop!(
            "@contract goes on a Protocol class, not on {}: write class Name(Protocol).",
            type_name(&class)
        );
    }
    let name = type_name(&class);
    let members = tools.members_of(&class)?;
    if members.is_empty() {
        stop!("{name}: a contract needs a method, marked @query or @command");
    }
    for member in &members {
        let (function, _) = member_of(&class, member)?;
        let place = format!("{name}.{member}");
        let mark = match &function {
            Some(function) if tools.is_coroutine(function)? => function.getattr_opt(OPERATION)?,
            _ => stop!("{place}: a contract holds only `async def` methods"),
        };
        let Some(mark) = mark else {
            stop!("{place}: mark it with @query or @command");
        };
        let mark: OperationMark<'py> = mark.extract()?;
        let optional = mark.path.is_some()
            || mark.public
            || mark.allow.is_some()
            || mark.essential
            || mark.etag
            || mark.rate.is_some()
            || mark.adaptive.is_some()
            || mark.share
            || mark.once
            || !mark.lock.is(pyo3::types::PyEllipsis::get(mark.lock.py()))
            || mark.streams
            || mark.session
            || !["GET", "POST"].contains(&&*mark.method);
        if optional {
            stop!(
                "{place}: write @query or @command without options. A contract method is not a \
                 route: the path, the permissions and the limits belong to the unit that calls it."
            );
        }
        let parameters = tools.parameters(function.as_ref().expect("checked"))?;
        if parameters
            .iter()
            .skip(1)
            .any(|one| one.kind == 0 || one.collects())
        {
            stop!("{place}: use plain parameters, without *args, **kwargs or /");
        }
    }
    class.setattr(CONTRACT, true)?;
    Ok(class)
}

/// The function of a member, and the class that wrote it: the first one of the
/// classes that has the name.
#[allow(clippy::type_complexity)] // Both are read at once.
fn member_of<'py>(
    class: &Bound<'py, PyAny>,
    name: &str,
) -> PyResult<(Option<Bound<'py, PyAny>>, Option<Bound<'py, PyAny>>)> {
    for one in class.cast::<PyType>()?.mro() {
        if let Some(found) = own(one.as_any(), name)? {
            return Ok((Some(found), Some(one)));
        }
    }
    Ok((None, None))
}

/// The contracts that a class names, itself included.
pub(crate) fn contracts_in<'py>(class: &Bound<'py, PyAny>) -> PyResult<Vec<Bound<'py, PyAny>>> {
    let Ok(class) = class.cast::<PyType>() else {
        return Ok(Vec::new());
    };
    let mut found = Vec::new();
    for one in class.mro() {
        if own(one.as_any(), CONTRACT)?.is_some() {
            found.push(one);
        }
    }
    Ok(found)
}

pub(crate) fn is_contract(class: &Bound<'_, PyAny>) -> PyResult<bool> {
    Ok(class.is_instance_of::<PyType>() && own(class, CONTRACT)?.is_some())
}

/// A method of a contract as `vector2 explain` says it.
pub(crate) struct Signature<'a> {
    pub name: &'a str,
    pub writes: bool,
    /// `(name, type, required)`
    pub values: Vec<(&'a str, &'a Type, bool)>,
    pub answer: Option<&'a Type>,
}

impl ContractSpec {
    /// The methods, for `vector2 explain`.
    pub fn signatures(&self) -> impl Iterator<Item = Signature<'_>> {
        self.methods.iter().map(|method| Signature {
            name: &method.name,
            writes: method.writes,
            values: method
                .values
                .iter()
                .map(|value| (value.name.as_str(), &value.travel.0, !value.optional))
                .collect(),
            answer: method.answer.as_ref().map(|answer| &answer.0),
        })
    }

    /// Reads a contract. Every value must be able to travel, in every flavor.
    pub fn read<'py>(tools: &Tools<'py>, class: &Bound<'py, PyAny>) -> PyResult<Self> {
        let name = type_name(class);
        let mut methods = Vec::new();
        for member in tools.members_of(class)? {
            let place = format!("{name}.{member}");
            let Some(function) = member_of(class, &member)?.0 else {
                stop!("{place}: the method is gone");
            };
            let mark: OperationMark<'py> = function.getattr(OPERATION)?.extract()?;
            let hints = tools.hints(&function, &place)?;
            let mut values = Vec::new();
            for parameter in tools.parameters(&function)?.into_iter().skip(1) {
                let here = format!("{place}({})", parameter.name);
                let Some(hint) = hints.get_item(&parameter.name)? else {
                    stop!("{here} needs a type");
                };
                values.push(Value {
                    travel: travel(tools, &hint, &here)?,
                    optional: parameter.default.is_some(),
                    positional: parameter.kind == Parameter::PLAIN,
                    name: parameter.name,
                });
            }
            let flows = match hints.get_item("return")? {
                Some(hint) => passed_type(tools, &hint)?,
                None => None,
            };
            let answer = match &flows {
                Some(item) => {
                    if mark.method != "GET" {
                        stop!("{place}: a method that answers a Flow only reads. Mark it @query.");
                    }
                    // The items are written by who sends them; only their type is checked.
                    tools.check_value(item, &place)?;
                    None
                }
                None => {
                    tools.check_answer(&hints, &place)?;
                    let answer = hints.get_item("return")?.expect("checked");
                    match answer.is_none() || is_class::<PyNone>(&answer) {
                        true => None,
                        false => Some(travel(tools, &answer, &format!("{place} answers"))?),
                    }
                }
            };
            methods.push(Method {
                flows: flows.is_some(),
                // In one process any item that passes the check will do.
                item: flows.as_ref().and_then(|item| travel(tools, item, &place).ok()),
                writes: mark.method != "GET",
                name: member,
                values,
                answer,
            });
        }
        Ok(Self {
            name,
            methods,
            encoder: Encoder::default(),
        })
    }

    /// An argument as a remote service would get it.
    pub fn argument<'py>(
        &self,
        method: &Method,
        value: &Value,
        given: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let place = || format!("{}.{}({})", self.name, method.name, value.name);
        self.copy(&value.travel, given, place)
    }

    /// The answer as a remote caller would get it.
    pub fn answer<'py>(
        &self,
        method: &Method,
        given: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let place = || format!("{}.{} answers", self.name, method.name);
        match &method.answer {
            Some(travel) => self.copy(travel, given, place),
            None if given.is_none() => Ok(given.clone()),
            None => Err(PyTypeError::new_err(format!(
                "{}: the contract says None",
                place()
            ))),
        }
    }

    /// Writes the value as JSON, checks it, and builds it again.
    fn copy<'py>(
        &self,
        travel: &Travel,
        given: &Bound<'py, PyAny>,
        place: impl Fn() -> String,
    ) -> PyResult<Bound<'py, PyAny>> {
        let json = self.write(given, &place)?;
        read(given.py(), travel, &json, &place)
    }

    /// The value as it travels.
    fn write(&self, given: &Bound<'_, PyAny>, place: impl Fn() -> String) -> PyResult<Vec<u8>> {
        let json = self.encoder.encode(given);
        json.map_err(|error| {
            let why = error.value(given.py()).to_string();
            PyTypeError::new_err(format!("{}: {why}", place()))
        })
    }

    pub fn method(&self, name: &str) -> PyResult<&Method> {
        let found = self.methods.iter().find(|one| one.name == name);
        found.ok_or_else(|| PyTypeError::new_err(format!("{} has no {name}", self.name)))
    }

    /// The arguments of one call as a JSON object, by name. Each one is checked
    /// here, so a wrong one fails at the caller.
    pub fn outgoing<'py>(
        &self,
        method: &Method,
        args: &Bound<'py, PyTuple>,
        kwargs: Option<&Bound<'py, PyDict>>,
    ) -> PyResult<Vec<u8>> {
        let place = |name: &str| format!("{}.{}({name})", self.name, method.name);
        let named = |name: &str| match kwargs {
            Some(kwargs) => kwargs.get_item(name),
            None => Ok(None),
        };
        let positional = method.values.iter().filter(|one| one.positional).count();
        if args.len() > positional {
            return Err(PyTypeError::new_err(place("too many arguments")));
        }
        let mut body = vec![b'{'];
        let (mut taken, mut by_name) = (args.iter(), 0);
        for value in &method.values {
            let name = value.name.as_str();
            let given = match value.positional.then(|| taken.next()).flatten() {
                Some(_) if named(name)?.is_some() => {
                    return Err(PyTypeError::new_err(place("given twice")));
                }
                Some(given) => given,
                None => match named(name)? {
                    Some(given) => {
                        by_name += 1;
                        given
                    }
                    None if value.optional => continue,
                    None => return Err(PyTypeError::new_err(place("is missing"))),
                },
            };
            let json = self.write(&given, || place(name))?;
            read(given.py(), &value.travel, &json, || place(name))?;
            if body.len() > 1 {
                body.push(b',');
            }
            body.extend(serde_json::to_vec(name).expect("a text is JSON"));
            body.push(b':');
            body.extend(json);
        }
        if kwargs.is_some_and(|kwargs| kwargs.len() != by_name) {
            return Err(PyTypeError::new_err(place("an argument that the contract does not have")));
        }
        body.push(b'}');
        Ok(body)
    }

    /// The arguments that another service sent, checked and built.
    pub fn incoming<'py>(&self, py: Python<'py>, method: &Method, body: &[u8]) -> PyResult<Bound<'py, PyDict>> {
        let wrong = |why: String| PyTypeError::new_err(format!("{}.{}: {why}", self.name, method.name));
        let given: serde_json::Map<String, serde_json::Value> =
            serde_json::from_slice(body).map_err(|error| wrong(error.to_string()))?;
        let found = PyDict::new(py);
        let mut used = 0;
        for value in &method.values {
            let Some(json) = given.get(&value.name) else {
                match value.optional {
                    true => continue,
                    false => return Err(wrong(format!("{} is missing", value.name))),
                }
            };
            used += 1;
            let json = serde_json::to_vec(json).map_err(|error| wrong(error.to_string()))?;
            let built = read(py, &value.travel, &json, || value.name.clone());
            found.set_item(&value.name, built.map_err(|error| wrong(error.value(py).to_string()))?)?;
        }
        if used != given.len() {
            return Err(wrong("an argument that the contract does not have".into()));
        }
        Ok(found)
    }

    /// The answer of a method as it travels back.
    pub fn outgoing_answer(&self, method: &Method, given: &Bound<'_, PyAny>) -> PyResult<Vec<u8>> {
        let place = || format!("{}.{} answers", self.name, method.name);
        match &method.answer {
            Some(travel) => {
                let json = self.write(given, place)?;
                read(given.py(), travel, &json, place)?;
                Ok(json)
            }
            None if given.is_none() => Ok(b"null".to_vec()),
            None => Err(PyTypeError::new_err(format!("{}: the contract says None", place()))),
        }
    }

    /// The answer that came from another service.
    pub fn incoming_answer<'py>(&self, py: Python<'py>, method: &Method, body: &[u8]) -> PyResult<Bound<'py, PyAny>> {
        let place = || format!("{}.{} answers", self.name, method.name);
        match &method.answer {
            Some(travel) => read(py, travel, body, place),
            None => Ok(py.None().into_bound(py)),
        }
    }

    /// The first method whose items cannot cross services.
    pub fn stays_here(&self) -> Option<&str> {
        let stays = self.methods.iter().find(|one| one.flows && one.item.is_none());
        stays.map(|one| one.name.as_str())
    }

    /// One item of a flow as it travels.
    pub fn outgoing_item(&self, method: &Method, given: &Bound<'_, PyAny>) -> PyResult<Vec<u8>> {
        let place = || format!("{}.{} gives", self.name, method.name);
        let travel = method.item.as_ref().ok_or_else(|| PyTypeError::new_err(format!("{} no flow", place())))?;
        let json = self.write(given, place)?;
        read(given.py(), travel, &json, place)?;
        Ok(json)
    }

    /// One item that came from another service.
    pub fn incoming_item<'py>(&self, py: Python<'py>, method: &Method, json: &[u8]) -> PyResult<Bound<'py, PyAny>> {
        let place = || format!("{}.{} gives", self.name, method.name);
        let travel = method.item.as_ref().ok_or_else(|| PyTypeError::new_err(format!("{} no flow", place())))?;
        read(py, travel, json, place)
    }

    /// What both sides of a split app must agree on.
    pub fn describe(&self) -> serde_json::Value {
        let schema = |travel: &Travel| {
            serde_json::from_str::<serde_json::Value>(&schema_of(&travel.0)).unwrap_or_default()
        };
        let methods = self.methods.iter().map(|method| {
            let values = method.values.iter();
            let fields: serde_json::Map<_, _> =
                values.map(|one| (one.name.clone(), schema(&one.travel))).collect();
            let needed = method.values.iter().filter(|one| !one.optional);
            let needed: Vec<&str> = needed.map(|one| one.name.as_str()).collect();
            let described = serde_json::json!({
                "writes": method.writes,
                "args": {"type": "object", "properties": fields, "required": needed},
                "answer": method.answer.as_ref().map(schema),
                "flow": method.item.as_ref().map(schema),
            });
            (method.name.clone(), described)
        });
        serde_json::Value::Object(methods.collect())
    }
}

/// Reads JSON as the value of one type.
fn read<'py>(
    py: Python<'py>,
    (ty, builder): &Travel,
    json: &[u8],
    place: impl Fn() -> String,
) -> PyResult<Bound<'py, PyAny>> {
    let data = parse_json(ty, json).map_err(|problems| {
        let lines = problems.iter().map(|one| match &*one.field {
            "" => one.message.clone(),
            field => format!("{field}: {}", one.message),
        });
        let lines = lines.collect::<Vec<_>>().join("; ");
        PyTypeError::new_err(format!("{}: {lines}", place()))
    })?;
    builder.data(py, &data)
}

pub(crate) fn travel<'py>(tools: &Tools<'py>, hint: &Bound<'py, PyAny>, here: &str) -> PyResult<Travel> {
    let (ty, builder) = tools.shape(hint, here)?.checked();
    travels(tools, &builder, here)?;
    Ok((ty, builder))
}

/// What a check reads but a writer cannot write, or writes too much of.
fn travels(tools: &Tools<'_>, builder: &Builder, here: &str) -> PyResult<()> {
    match builder {
        Builder::Secret => stop!("{here}: a Secret cannot travel. Pass what stands for it."),
        Builder::List(item) | Builder::Many(item) | Builder::Set(item, _) => travels(tools, item, here),
        Builder::Tuple(places) => places.iter().try_for_each(|place| travels(tools, place, here)),
        Builder::Union(members) => members
            .iter()
            .try_for_each(|(_, member)| travels(tools, member, here)),
        Builder::Object(class, fields, ..) => {
            let class = class.bind(tools.py);
            let all = tools.dataclasses.call_method1("fields", (class,))?;
            if all.len()? != fields.len() {
                stop!(
                    "{here}: {} has a field with init=False, which cannot travel",
                    type_name(class)
                );
            }
            fields
                .iter()
                .try_for_each(|(_, field)| travels(tools, field, here))
        }
        Builder::Plain | Builder::FromText(_) | Builder::Duration | Builder::Choice(_) => Ok(()),
    }
}

/// Whether the service has every method of the contract, written the same way.
pub(crate) fn check_service<'py>(
    tools: &Tools<'py>,
    contract: &Bound<'py, PyAny>,
    service: &Bound<'py, PyAny>,
) -> PyResult<()> {
    let (wanted, name) = (type_name(contract), type_name(service));
    for member in tools.members_of(contract)? {
        let place = format!("{name}.{member}");
        let promised = member_of(contract, &member)?.0.expect("a member");
        let function = match member_of(service, &member)? {
            (Some(function), Some(class)) if !tools.is_protocol(&class) => function,
            _ => stop!(
                "{name} names {wanted}, but does not write {member}. Add `async def {member}`."
            ),
        };
        if !tools.is_coroutine(&function)? {
            stop!("{place}: {wanted} has `async def {member}`, so write it the same way");
        }
        let (mine, theirs) = (tools.parameters(&function)?, tools.parameters(&promised)?);
        let mut same = mine.len() == theirs.len();
        for (one, other) in mine.iter().zip(&theirs) {
            same &= one.name == other.name && one.kind == other.kind;
            same &= match (&one.default, &other.default) {
                (Some(one), Some(other)) => one.eq(other)?,
                (one, other) => one.is_none() && other.is_none(),
            };
        }
        let (mine, theirs) = (
            tools.hints(&function, &place)?,
            tools.hints(&promised, &place)?,
        );
        for (key, hint) in &theirs {
            same &= match mine.get_item(&key)? {
                Some(found) => found.eq(hint)?,
                None => false,
            };
        }
        if !same {
            stop!(
                "{place} is not as {wanted}.{member} says. Give it the same parameters, defaults \
                 and types."
            );
        }
    }
    Ok(())
}
