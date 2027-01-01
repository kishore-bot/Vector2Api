//! Turns a type hint into the check that runs on the network thread, and the
//! builder that makes the Python object.

use pyo3::prelude::*;
use pyo3::types::{
    PyBool, PyBytes, PyDict, PyEllipsis, PyFloat, PyFrozenSet, PyInt, PyList, PyNone, PySet, PyString,
    PyTuple, PyType,
};
use v2_schema::{Type, Value};

use super::build::Builder;
use super::tools::{Tools, type_name};
use crate::bridge::encode::Encoder;
use crate::errors::stop;
use crate::values::{Secret, is_class};

mod object;
mod rules;
mod sets;

use rules::Rules;

/// Limits that apply when a type names none.
const MAX_TEXT: usize = 4096;
const MAX_ITEMS: usize = 1000;
const MAX_EMAIL: usize = 254;
const MAX_URL: usize = 2048;
/// The longest `MaxLen` of a text: 4 bytes each is 1 MiB.
const MAX_TEXT_CHARS: usize = 262_144;
/// The longest `MaxLen` of `bytes`, the same as of a database field.
const MAX_BYTES: usize = 8 << 20;

const SUPPORTED: &str = "int, float, str, Secret, bool, bytes, date, datetime, time, timedelta, UUID, \
     Decimal, an Enum, a Literal, a dataclass, a list, a tuple or a set of these, one of them with `| None`, \
     or a union of them";

pub(crate) struct Shape {
    pub ty: Type,
    pub builder: Builder,
    pub nullable: bool,
}

impl Shape {
    fn of(ty: Type, builder: Builder) -> Self {
        Self {
            ty,
            builder,
            nullable: false,
        }
    }

    /// Only the body of a request can hold it.
    pub fn is_body(&self) -> bool {
        matches!(self.ty, Type::Object(_) | Type::List { .. } | Type::Tuple(_))
    }

    /// The check, with `null` where that is allowed.
    pub fn checked(self) -> (Type, Builder) {
        match self.nullable {
            true => (Type::Nullable(Box::new(self.ty)), self.builder),
            false => (self.ty, self.builder),
        }
    }
}

impl<'py> Tools<'py> {
    pub fn shape(&self, hint: &Bound<'py, PyAny>, here: &str) -> PyResult<Shape> {
        self.shape_in(hint, here, &mut Vec::new())
    }

    /// `inside` holds the classes around it.
    fn shape_in(
        &self,
        hint: &Bound<'py, PyAny>,
        here: &str,
        inside: &mut Vec<Bound<'py, PyAny>>,
    ) -> PyResult<Shape> {
        let mut hint = hint.clone();
        let mut rules = Rules::new(self, here)?;
        let mut nullable = false;
        loop {
            if let Some(value) = self.aliased(&hint)? {
                hint = value;
                continue;
            }
            let Some(origin) = self.origin(&hint)? else {
                break;
            };
            if let Some(value) = self.aliased(&origin)? {
                // A generic alias, such as `Limited[int]`.
                let arguments = pyo3::types::PyTuple::new(self.py, self.args(&hint)?)?;
                hint = value.get_item(arguments)?;
            } else if origin.is(&self.annotated) {
                let mut args = self.args(&hint)?.into_iter();
                hint = args.next().expect("Annotated has a type");
                rules.add(args)?;
            } else if origin.is(&self.union) {
                let all = self.args(&hint)?;
                let mut members = all.clone();
                members.retain(|member| !is_class::<PyNone>(member) && !member.is_none());
                nullable |= members.len() != all.len();
                if members.len() != 1 {
                    rules.refuse_unused(&hint)?;
                    let mut shape = self.union(&members, here, inside)?;
                    shape.nullable = nullable;
                    return Ok(shape);
                }
                hint = members.remove(0);
            } else {
                break;
            }
        }
        if super::cookie_session::is_cookie_session(self, &hint)? {
            stop!("{here}: CookieSession[...] stands only on a parameter of a @query, @command or @raw method");
        }
        let mut shape = self.base(&hint, here, &mut rules, inside)?;
        rules.refuse_unused(&hint)?;
        shape.nullable = nullable;
        Ok(shape)
    }

    /// Reads each kind of JSON value with one member. Two of one kind are
    /// refused, because a value could be either of them.
    fn union(
        &self,
        hints: &[Bound<'py, PyAny>],
        here: &str,
        inside: &mut Vec<Bound<'py, PyAny>>,
    ) -> PyResult<Shape> {
        let mut members: Vec<(String, Type, Builder)> = Vec::new();
        for hint in hints {
            let shape = self.shape_in(hint, &format!("{here}, in the union"), inside)?;
            if shape.nullable {
                stop!("{here}: write `| None` once, at the end of the union, and not in a member");
            }
            match (shape.ty, shape.builder) {
                (Type::Union(types), Builder::Union(builders)) => {
                    for (ty, (_, builder)) in types.into_iter().zip(builders) {
                        members.push((type_name(hint), ty, builder));
                    }
                }
                (ty, builder) => members.push((type_name(hint), ty, builder)),
            }
        }
        for (at, (name, ty, _)) in members.iter().enumerate() {
            let kind = ty.json_kind();
            if let Some((first, ..)) = members[..at].iter().find(|one| one.1.json_kind() == kind) {
                let hint = match kind {
                    "number" if first == "float" || name == "float" => {
                        "Write float alone: it takes whole numbers too."
                    }
                    "text" if first == "str" || name == "str" => {
                        "Write str alone and turn the text into the other type in your code."
                    }
                    _ => "Write one of them alone.",
                };
                stop!(
                    "{here}: {first} and {name} both take JSON {kind} values, so a value cannot \
                     tell them apart. {hint}"
                );
            }
        }
        let mut types = Vec::new();
        let mut builders = Vec::new();
        for (_, ty, builder) in members {
            builders.push((ty.json_kind(), builder));
            types.push(ty);
        }
        Ok(Shape::of(Type::Union(types), Builder::Union(builders)))
    }

    fn base(
        &self,
        hint: &Bound<'py, PyAny>,
        here: &str,
        rules: &mut Rules<'_, 'py>,
        inside: &mut Vec<Bound<'py, PyAny>>,
    ) -> PyResult<Shape> {
        let plain = |ty| Ok(Shape::of(ty, Builder::Plain));
        if is_class::<PyBool>(hint) {
            return plain(Type::Bool);
        }
        if is_class::<PyInt>(hint) {
            let (min, max) = rules.range(i64::MIN, i64::MAX)?;
            return plain(Type::Int { min, max });
        }
        if is_class::<PyFloat>(hint) {
            let (min, max) = rules.range(f64::NEG_INFINITY, f64::INFINITY)?;
            return plain(Type::Float { min, max });
        }
        if is_class::<PyString>(hint) {
            return plain(rules.text()?);
        }
        if is_class::<PyBytes>(hint) {
            let max_len = rules.byte_limit()?;
            // The text of the request is checked first, so this cannot fail.
            let build = self.fields.getattr("bytes_of_text")?.unbind();
            return Ok(Shape::of(Type::Bytes { max_len }, Builder::FromText(build)));
        }
        if is_class::<Secret>(hint) {
            return Ok(Shape::of(rules.text()?, Builder::Secret));
        }
        for (class, ty, build) in [
            (&self.date, Type::Date, Some("fromisoformat")),
            (&self.datetime, Type::DateTime, Some("fromisoformat")),
            (&self.time, Type::Time, Some("fromisoformat")),
            (&self.uuid, Type::Uuid, None),
            (&self.decimal, Type::Decimal, None),
        ] {
            if hint.is(class) {
                let build = match build {
                    Some(name) => class.getattr(name)?,
                    None => class.clone(),
                };
                return Ok(Shape::of(ty, Builder::FromText(build.unbind())));
            }
        }
        if hint.is(&self.timedelta) {
            return self.duration(rules, here);
        }
        let origin = self.origin(hint)?;
        if let Some(origin) = &origin {
            let frozen = is_class::<PyFrozenSet>(origin);
            if frozen || is_class::<PySet>(origin) {
                return self.set(hint, frozen, here, rules, inside);
            }
        }
        if origin
            .as_ref()
            .is_some_and(|origin| origin.is(&self.literal))
        {
            let members = PyDict::new(self.py);
            for value in self.args(hint)? {
                members.set_item(&value, &value)?;
            }
            return self.choice(members, hint, here);
        }
        if self.is_subclass(hint, &self.enum_class)? {
            let members = PyDict::new(self.py);
            for member in hint.try_iter()? {
                let member = member?;
                members.set_item(member.getattr("value")?, &member)?;
            }
            return self.choice(members, hint, here);
        }
        if origin.as_ref().is_some_and(is_class::<PyList>) {
            let (min_len, max_len) = rules.length(MAX_ITEMS)?;
            let item = self.args(hint)?.remove(0);
            let (item, builder) = self
                .shape_in(&item, &format!("{here}, in the list"), inside)?
                .checked();
            let ty = Type::List {
                item: Box::new(item),
                min_len,
                max_len,
                unique: false,
            };
            return Ok(Shape::of(ty, Builder::List(Box::new(builder))));
        }
        if origin.as_ref().is_some_and(is_class::<PyTuple>) {
            return self.tuple(hint, here, rules, inside);
        }
        let class = origin.as_ref().unwrap_or(hint);
        if class.is_instance_of::<PyType>() && self.is_dataclass(class)? {
            // `Page[Order]` fills in the type parameters of `Page`.
            let bound = PyDict::new(self.py);
            if origin.is_some() {
                let names = class.getattr("__type_params__")?;
                for (name, value) in names.try_iter()?.zip(self.args(hint)?) {
                    bound.set_item(name?, value)?;
                }
            }
            return self.object(class, &bound, here, inside);
        }
        let upload = self.py.import("vector2.forms")?.getattr("Upload")?;
        if hint.is(&upload) {
            let class = here.split('.').next().unwrap_or("New");
            stop!("{here}: a file comes in a form, and this class is read as JSON. Write Annotated[{class}, Form()] where the handler takes it.");
        }
        stop!(
            "{here}: {} is not supported yet. Use {SUPPORTED}.",
            type_name(hint)
        )
    }

    /// `tuple[X, ...]` and `tuple[X, X]` are lists. Different places need a
    /// type of their own.
    fn tuple(
        &self,
        hint: &Bound<'py, PyAny>,
        here: &str,
        rules: &mut Rules<'_, 'py>,
        inside: &mut Vec<Bound<'py, PyAny>>,
    ) -> PyResult<Shape> {
        let mut args = self.args(hint)?;
        let repeated = args.len() == 2 && args[1].is_instance_of::<PyEllipsis>();
        if repeated {
            args.truncate(1);
        }
        if args.is_empty() {
            stop!("{here}: tuple[()] holds nothing. Leave it out, or use None.");
        }
        let place = format!("{here}, in the tuple");
        let mut same = true;
        for other in &args[1..] {
            same &= other.eq(&args[0])?;
        }
        if repeated || same {
            let (min_len, max_len) = match repeated {
                true => rules.length(MAX_ITEMS)?,
                false => (args.len(), args.len()),
            };
            let (item, builder) = self.shape_in(&args[0], &place, inside)?.checked();
            let ty = Type::List {
                item: Box::new(item),
                min_len,
                max_len,
                unique: false,
            };
            return Ok(Shape::of(ty, Builder::Many(Box::new(builder))));
        }
        let mut types = Vec::with_capacity(args.len());
        let mut builders = Vec::with_capacity(args.len());
        for arg in &args {
            let (ty, builder) = self.shape_in(arg, &place, inside)?.checked();
            types.push(ty);
            builders.push(builder);
        }
        Ok(Shape::of(Type::Tuple(types), Builder::Tuple(builders)))
    }

    fn choice(
        &self,
        members: Bound<'py, PyDict>,
        hint: &Bound<'py, PyAny>,
        here: &str,
    ) -> PyResult<Shape> {
        let mut values = Vec::new();
        for value in members.keys() {
            if let Ok(text) = value.cast_exact::<PyString>() {
                values.push(Value::Text(text.to_str()?.into()));
            } else if value.is_exact_instance_of::<PyInt>() {
                match value.extract() {
                    Ok(number) => values.push(Value::Int(number)),
                    Err(_) => stop!(
                        "{here}: a value of {} does not fit in 64 bits",
                        type_name(hint)
                    ),
                }
            } else {
                values.clear();
                break;
            }
        }
        let texts = values
            .iter()
            .filter(|value| matches!(value, Value::Text(_)))
            .count();
        if values.is_empty() || (texts != 0 && texts != values.len()) {
            stop!(
                "{here}: the values of {} must be all str or all int, and not empty",
                type_name(hint)
            );
        }
        Ok(Shape::of(
            Type::Choice(values),
            Builder::Choice(members.unbind()),
        ))
    }

}

/// Whether a default written in Python keeps the rules of its own type.
pub(crate) fn keeps_rules(ty: &Type, value: &Bound<'_, PyAny>) -> bool {
    let json = Encoder::default().encode(value);
    json.is_ok_and(|json| v2_schema::parse_json(ty, &json).is_ok())
}
