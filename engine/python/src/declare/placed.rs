//! Parameters that say where they come from: `Header()`, `Cookie()` and
//! `Query()` inside `Annotated`. Read once, when the app is made.

use pyo3::prelude::*;
use pyo3::types::PyString;
use v2_router::Param;
use v2_schema::{Field, Named, Slot, Type, Value};

use super::argument::Argument;
use super::build::Builder;
use super::shape::{Shape, keeps_rules};
use super::tools::{Parameter, Tools};
use crate::errors::stop;

/// The most items of a list of the query or of a header, unless `MaxLen` says less.
const MOST_ITEMS: usize = 100;

/// Headers that the engine reads or writes itself, or that carry a secret which
/// it checks. With each: what to write instead.
const OWNED: [(&str, &str); 24] = [
    ("authorization", "The engine checks it: take `caller: Caller`, or name who may enter with allow="),
    ("proxy-authorization", "It is a credential of a proxy, not of the app"),
    ("cookie", "Name one cookie: Annotated[str, Cookie(\"theme\")]"),
    ("set-cookie", "It is a header of answers, not of requests"),
    ("dpop", "The engine checks the proof of the token itself"),
    ("idempotency-key", "Write once=True on the command: the engine reads the key"),
    ("last-event-id", "Take `last: LastEventId`"),
    ("forwarded", "Take `client: ClientAddress`, which believes only trusted proxies"),
    ("x-forwarded-for", "Take `client: ClientAddress`, which believes only trusted proxies"),
    ("x-forwarded-host", "Take `client: ClientAddress`, which believes only trusted proxies"),
    ("x-forwarded-proto", "Take `client: ClientAddress`, which believes only trusted proxies"),
    ("x-real-ip", "Take `client: ClientAddress`, which believes only trusted proxies"),
    ("if-none-match", "Write etag=True on the query"),
    ("accept-language", "Take `language: Language`"),
    ("content-type", "The body says its type, and the engine checks it"),
    ("content-length", "The engine reads the body"),
    ("content-encoding", "The engine reads the body"),
    ("transfer-encoding", "It belongs to the connection"),
    ("connection", "It belongs to the connection"),
    ("keep-alive", "It belongs to the connection"),
    ("upgrade", "It belongs to the connection"),
    ("te", "It belongs to the connection"),
    ("trailer", "It belongs to the connection"),
    ("expect", "It belongs to the connection"),
];

pub(super) enum Mark {
    Header(Option<String>),
    Cookie(Option<String>),
    Query,
}

impl Mark {
    fn word(&self) -> &'static str {
        match self {
            Self::Header(_) => "Header()",
            Self::Cookie(_) => "Cookie()",
            Self::Query => "Query()",
        }
    }
}

/// What a hint says about its place.
pub(super) struct Marked {
    pub mark: Mark,
    /// The hint names a `MaxLen`.
    said_max: bool,
}

impl<'py> Tools<'py> {
    /// The `Header()`, `Cookie()` or `Query()` of a hint, also behind `| None`
    /// and type aliases.
    pub(super) fn placed(&self, hint: &Bound<'py, PyAny>, here: &str) -> PyResult<Option<Marked>> {
        let mut found: Vec<Mark> = Vec::new();
        let mut said_max = false;
        self.marks_of(hint, &mut found, &mut said_max, 0)?;
        if found.len() > 1 {
            stop!("{here}: write one of Header(), Cookie() and Query()");
        }
        Ok(found.pop().map(|mark| Marked { mark, said_max }))
    }

    fn marks_of(
        &self,
        hint: &Bound<'py, PyAny>,
        found: &mut Vec<Mark>,
        said_max: &mut bool,
        depth: u8,
    ) -> PyResult<()> {
        if depth > 8 {
            return Ok(());
        }
        if let Some(value) = self.aliased(hint)? {
            return self.marks_of(&value, found, said_max, depth + 1);
        }
        let Some(origin) = self.origin(hint)? else {
            return Ok(());
        };
        if origin.is(&self.annotated) {
            let mut args = self.args(hint)?.into_iter();
            let inner = args.next().expect("Annotated has a type");
            for extra in args {
                if extra.is_instance(&self.fields.getattr("MaxLen")?)? {
                    *said_max = true;
                }
                let name = |extra: &Bound<'py, PyAny>| extra.getattr("name")?.extract::<Option<String>>();
                // A class written without `()` means the same.
                for (class, mark) in [("Header", 0), ("Cookie", 1), ("Query", 2)] {
                    let class = self.fields.getattr(class)?;
                    let bare = extra.is(&class);
                    if !bare && !extra.is_instance(&class)? {
                        continue;
                    }
                    if mark == 0 && !bare && !extra.getattr("value")?.is_none() {
                        stop!("a Header of a parameter has no value: the client sends it");
                    }
                    found.push(match mark {
                        0 => Mark::Header(if bare { None } else { name(&extra)? }),
                        1 => Mark::Cookie(if bare { None } else { name(&extra)? }),
                        _ => Mark::Query,
                    });
                }
            }
            return self.marks_of(&inner, found, said_max, depth + 1);
        }
        if origin.is(&self.union) {
            for member in self.args(hint)? {
                self.marks_of(&member, found, said_max, depth + 1)?;
            }
        }
        Ok(())
    }
}

/// One argument of a handler that comes from the query, a header or a cookie.
pub(super) struct Placed {
    pub param: Param,
    pub argument: Argument,
    /// What a client sends, by name.
    pub params: Vec<Named>,
}

pub(super) fn compile<'py>(
    tools: &Tools<'py>,
    parameter: &Parameter<'py>,
    hint: &Bound<'py, PyAny>,
    marked: Marked,
    here: &str,
) -> PyResult<Placed> {
    let mut shape = tools.shape(hint, here)?;
    let word = marked.mark.word();
    if matches!(shape.ty, Type::Object(_)) {
        if !matches!(marked.mark, Mark::Query) {
            stop!("{here}: {word} takes one value. A class of filters is Annotated[TheClass, Query()].");
        }
        return filter(tools, parameter, shape, here);
    }
    if matches!(shape.ty, Type::Tuple(_) | Type::Union(_)) {
        stop!("{here}: {word} takes one type, such as str or int, or a list of one");
    }
    // Headers and cookies are not logged; addresses are.
    if matches!(marked.mark, Mark::Query) && shape.builder.has_secret() {
        stop!("{here} is a Secret. Addresses end up in logs, so take it in the body.");
    }
    if let Type::List { item, max_len, .. } = &mut shape.ty {
        if matches!(marked.mark, Mark::Cookie(_)) {
            stop!("{here}: a cookie has one value. Write str, int or another single type.");
        }
        listed(item, max_len, marked.said_max, here)?;
    }
    if shape.nullable && parameter.default.is_none() {
        stop!("{here} can be None only when it is left out. Add `= None`.");
    }
    let (ty, builder) = shape.checked();
    let default = default_of(parameter, &ty, here)?;
    let outside = match &marked.mark {
        Mark::Query => tools.outside(&parameter.name, Some(hint), here)?,
        _ => parameter.name.clone(),
    };
    let param = Param::new(&outside, ty.clone());
    let param = match default {
        Some(_) => param.or(Value::Null),
        None => param,
    };
    let (param, slot) = match &marked.mark {
        Mark::Query => (param, Slot::Query),
        Mark::Header(name) => {
            let wire = name.clone().unwrap_or_else(|| header_name(&parameter.name));
            let lower = wire.to_ascii_lowercase();
            if let Some((_, instead)) = OWNED.iter().find(|one| one.0 == lower) {
                stop!("{here}: a handler cannot read the header {wire}. {instead}.");
            }
            let Some(param) = param.header(&wire) else {
                stop!("{here}: '{wire}' is not the name of a header");
            };
            (param, Slot::Header(wire.into()))
        }
        Mark::Cookie(name) => {
            let wire = name.clone().unwrap_or_else(|| parameter.name.clone());
            let token = |b: u8| b.is_ascii_graphic() && !b"()<>@,;:\\\"/[]?={}".contains(&b);
            if wire.is_empty() || !wire.bytes().all(token) {
                stop!("{here}: '{wire}' is not the name of a cookie");
            }
            if wire.starts_with("__Host-") || wire.starts_with("__Secure-") {
                stop!(
                    "{here}: cookies that start with __Host- or __Secure- hold the login of the app, \
                     which the engine checks itself. Take `caller: Caller`, or give the cookie \
                     another name."
                );
            }
            (param.cookie(&wire), Slot::Cookie(wire.into()))
        }
    };
    let named = Named {
        // A query value is sent under its name outside.
        name: match slot {
            Slot::Query => outside,
            _ => parameter.name.clone(),
        },
        slot,
        ty: param.ty().clone(),
        required: param.required(),
    };
    let default = parameter.default.as_ref().map(|value| value.clone().unbind());
    Ok(Placed { param, argument: Argument { builder, default }, params: vec![named] })
}

/// `user_agent` is the header `User-Agent`.
fn header_name(parameter: &str) -> String {
    let word = |part: &str| {
        let mut letters = part.chars();
        let first = letters.next().map(|c| c.to_ascii_uppercase());
        first.into_iter().chain(letters).collect::<String>()
    };
    parameter.split('_').filter(|part| !part.is_empty()).map(word).collect::<Vec<_>>().join("-")
}

/// A list holds single values, at most 100 of them.
fn listed(item: &Type, max_len: &mut usize, said_max: bool, here: &str) -> PyResult<()> {
    if matches!(item, Type::Object(_) | Type::List { .. } | Type::Tuple(_) | Type::Union(_) | Type::Nullable(_)) {
        stop!("{here}: a list in the query or in a header holds single values, such as list[str]");
    }
    if *max_len > MOST_ITEMS {
        if said_max {
            stop!("{here}: a list here has at most {MOST_ITEMS} items. Lower MaxLen.");
        }
        *max_len = MOST_ITEMS;
    }
    Ok(())
}

fn default_of<'py>(
    parameter: &Parameter<'py>,
    ty: &Type,
    here: &str,
) -> PyResult<Option<Py<PyAny>>> {
    let Some(default) = &parameter.default else {
        return Ok(None);
    };
    // `tags: list[str] = []` and `= ()` say: none sent is an empty list.
    let empty = matches!(ty.unwrapped(), Type::List { .. }) && default.len().is_ok_and(|len| len == 0);
    if !empty && !keeps_rules(ty, default) {
        stop!("{here}: the default {} breaks the parameter's own rules", default.repr()?);
    }
    Ok(Some(default.clone().unbind()))
}

/// A dataclass whose fields are each a value of the query.
fn filter<'py>(
    tools: &Tools<'py>,
    parameter: &Parameter<'py>,
    shape: Shape,
    here: &str,
) -> PyResult<Placed> {
    if shape.nullable || parameter.default.is_some() {
        stop!("{here} is a class of filters. It is always built, so it needs no default and no `| None`.");
    }
    let Shape { ty: Type::Object(mut fields), builder: Builder::Object(class, builders, checks, said), .. } = shape else {
        stop!("{here}: Query() takes a dataclass, a list or one value");
    };
    let hints = tools.hints(class.bind(tools.py), here)?;
    for (field, (key, _)) in fields.iter_mut().zip(&builders) {
        let key: &Bound<'py, PyString> = key.bind(tools.py);
        let place = format!("{here}, field {}", key.to_string_lossy());
        if matches!(field.ty.unwrapped(), Type::Object(_) | Type::Tuple(_) | Type::Union(_)) {
            stop!("{place}: a field of a filter is one value or a list of one type");
        }
        if let Type::List { item, max_len, .. } = unwrapped_mut(&mut field.ty) {
            let mut said = false;
            if let Some(hint) = hints.get_item(key)? {
                tools.marks_of(&hint, &mut Vec::new(), &mut said, 0)?;
            }
            listed(item, max_len, said, &place)?;
        }
    }
    for (key, builder) in &builders {
        // A secret would end up in the logs of addresses.
        if builder.has_secret() {
            let place = format!("{here}, field {}", key.bind(tools.py).to_string_lossy());
            stop!("{place} is a Secret. Addresses end up in logs, so take it in the body.");
        }
    }
    let param = Param::group(&parameter.name, &fields);
    let params = fields.iter().map(|field: &Field| Named {
        name: field.name.to_string(),
        slot: Slot::Filter(parameter.name.as_str().into()),
        ty: field.ty.clone(),
        required: field.required,
    });
    let params = params.collect();
    let builder = Builder::Object(class, builders, checks, said);
    Ok(Placed { param, argument: Argument { builder, default: None }, params })
}

fn unwrapped_mut(ty: &mut Type) -> &mut Type {
    match ty {
        Type::Nullable(inner) => unwrapped_mut(inner),
        other => other,
    }
}
