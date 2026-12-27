//! Turns a type hint into the check that runs on the network thread, and the
//! builder that makes the Python object.

use pyo3::prelude::*;
use pyo3::types::{
    PyBool, PyBytes, PyDict, PyEllipsis, PyFloat, PyInt, PyList, PyNone, PyString, PyTuple, PyType,
};
use v2_schema::{Field, TextRule, Type, Value};

use super::build::Builder;
use super::tools::{Tools, type_name};
use crate::bridge::encode::Encoder;
use crate::errors::stop;
use crate::values::{Secret, is_class};

/// Limits that apply when a type names none.
const MAX_TEXT: usize = 4096;
const MAX_ITEMS: usize = 1000;
const MAX_EMAIL: usize = 254;
const MAX_URL: usize = 2048;
/// The longest `MaxLen` of a text: 4 bytes each is 1 MiB.
const MAX_TEXT_CHARS: usize = 262_144;
/// The longest `MaxLen` of `bytes`, the same as of a database field.
const MAX_BYTES: usize = 8 << 20;

const SUPPORTED: &str = "int, float, str, Secret, bool, bytes, date, datetime, UUID, Decimal, an Enum, a \
     Literal, a dataclass, a list or a tuple of these, one of them with `| None`, or a union of them";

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
        let origin = self.origin(hint)?;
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

    fn object(
        &self,
        class: &Bound<'py, PyAny>,
        bound: &Bound<'py, PyDict>,
        here: &str,
        inside: &mut Vec<Bound<'py, PyAny>>,
    ) -> PyResult<Shape> {
        let name = type_name(class);
        if inside.iter().any(|one| one.is(class)) {
            stop!("{here}: {name} contains itself, which is not supported yet");
        }
        let hints = self.hints(class, &name)?;
        let parameters = self.parameters(class)?;
        let mut fields = Vec::new();
        let mut builders: Vec<(Py<PyString>, Builder)> = Vec::new();
        // The names outside, in the order of the fields.
        let mut said: Vec<Box<str>> = Vec::new();
        inside.push(class.clone());
        for field in self
            .dataclasses
            .call_method1("fields", (class,))?
            .try_iter()?
        {
            let field = field?;
            if !field.getattr("init")?.is_truthy()? {
                continue;
            }
            let key: Bound<'py, PyString> = field.getattr("name")?.cast_into()?;
            let hint = hints.get_item(&key)?.expect("a field has a type");
            let hint = self.bound(&hint, bound)?;
            let place = format!("{name}.{key}");
            if self.placed(&hint, &place)?.is_some() {
                stop!(
                    "{place}: Header(), Cookie() and Query() stand on a parameter of a handler, \
                     not on a field of a class"
                );
            }
            let (ty, builder) = self.shape_in(&hint, &place, inside)?.checked();
            let default = self.default_of(&field)?;
            let outside = self.outside(key.to_str()?, Some(&hint), &place)?;
            if fields.iter().any(|other: &Field| *other.name == *outside) {
                stop!("{here}: two fields of {name} are '{outside}' in JSON. Rename one of them.");
            }
            said.push(outside.as_str().into());
            fields.push(Field {
                name: outside.into(),
                ty,
                required: default.is_none(),
                // One that JSON cannot write stays out of a stored value.
                default: default
                    .and_then(|value| Encoder::default().encode(&value).ok())
                    .map(Vec::into_boxed_slice),
            });
            builders.push((key.unbind(), builder));
        }
        inside.pop();
        // The constructor must work with exactly these fields.
        let mut keys = Vec::with_capacity(builders.len());
        for (key, _) in &builders {
            keys.push(key.bind(self.py).to_str()?.to_owned());
        }
        for parameter in &parameters {
            if parameter.default.is_none() && !parameter.collects() && !keys.contains(&parameter.name) {
                stop!(
                    "{here}: {name} cannot be built, because '{}' is not a field",
                    parameter.name
                );
            }
        }
        for key in &keys {
            if !parameters.iter().any(|parameter| parameter.name == *key) {
                stop!("{here}: {name}(...) does not take '{key}'");
            }
        }
        let checks = class.hasattr("__post_init__")?;
        let builder = Builder::Object(class.clone().unbind(), builders, checks, said.into());
        Ok(Shape::of(Type::Object(fields), builder))
    }

    fn default_of(&self, field: &Bound<'py, PyAny>) -> PyResult<Option<Bound<'py, PyAny>>> {
        let value = field.getattr("default")?;
        if !value.is(&self.missing) {
            return Ok(Some(value));
        }
        let factory = field.getattr("default_factory")?;
        match factory.is(&self.missing) {
            true => Ok(None),
            false => factory.call0().map(Some),
        }
    }

    /// The hint with the type parameters of its class filled in.
    fn bound(
        &self,
        hint: &Bound<'py, PyAny>,
        bound: &Bound<'py, PyDict>,
    ) -> PyResult<Bound<'py, PyAny>> {
        if bound.is_empty() {
            return Ok(hint.clone());
        }
        if let Ok(Some(value)) = bound.get_item(hint) {
            return Ok(value);
        }
        let Ok(names) = hint.getattr("__parameters__") else {
            return Ok(hint.clone());
        };
        let mut values = Vec::new();
        for name in names.try_iter()? {
            let name = name?;
            values.push(bound.get_item(&name)?.unwrap_or(name));
        }
        match values.is_empty() {
            true => Ok(hint.clone()),
            false => hint.get_item(pyo3::types::PyTuple::new(self.py, values)?),
        }
    }
}

/// The rules of one `Annotated`. Each must fit the type it stands on.
struct Rules<'t, 'py> {
    tools: &'t Tools<'py>,
    here: String,
    classes: [(&'static str, Bound<'py, PyAny>); 6],
    found: Vec<(&'static str, Bound<'py, PyAny>)>,
}

impl<'t, 'py> Rules<'t, 'py> {
    fn new(tools: &'t Tools<'py>, here: &str) -> PyResult<Self> {
        let class = |name| tools.fields.getattr(name).map(|class| (name, class));
        Ok(Self {
            tools,
            here: here.into(),
            classes: [
                class("Range")?,
                class("MinLen")?,
                class("MaxLen")?,
                class("Pattern")?,
                class("Schemes")?,
                class("EmailRule")?,
            ],
            found: Vec::new(),
        })
    }

    fn add(&mut self, extras: impl Iterator<Item = Bound<'py, PyAny>>) -> PyResult<()> {
        for extra in extras {
            for (name, class) in &self.classes {
                if extra.is_instance(class)? {
                    self.found.push((name, extra));
                    break;
                }
            }
        }
        Ok(())
    }

    fn take(&mut self, wanted: &str) -> PyResult<Option<Bound<'py, PyAny>>> {
        let count = self
            .found
            .iter()
            .filter(|(name, _)| *name == wanted)
            .count();
        if count > 1 {
            stop!("{} has more than one {wanted}", self.here);
        }
        let at = self.found.iter().position(|(name, _)| *name == wanted);
        Ok(at.map(|at| self.found.remove(at).1))
    }

    fn range<T>(&mut self, lowest: T, highest: T) -> PyResult<(T, T)>
    where
        T: Copy + PartialOrd + std::fmt::Display + for<'a> FromPyObjectOwned<'a>,
    {
        let Some(rule) = self.take("Range")? else {
            return Ok((lowest, highest));
        };
        let side = |name: &str, usual: T| -> PyResult<T> {
            let value = rule.getattr(name)?;
            if value.is_none() {
                return Ok(usual);
            }
            match value.extract::<T>() {
                Ok(value) => Ok(value),
                Err(_) => stop!("{}: Range({name}={value}) does not fit its type", self.here),
            }
        };
        self.check(side("min", lowest)?, side("max", highest)?, lowest, highest)
    }

    fn length(&mut self, longest: usize) -> PyResult<(usize, usize)> {
        let (low, high) = (self.take("MinLen")?, self.take("MaxLen")?);
        let read = |rule: Option<Bound<'py, PyAny>>, name| match rule {
            None => Ok(None),
            Some(rule) => match rule.getattr(name)?.extract::<usize>() {
                Ok(value) => Ok(Some(value)),
                Err(_) => stop!("{}: a length is a whole number, 0 or more", self.here),
            },
        };
        let low = read(low, "min")?.unwrap_or(0);
        // An explicit minimum may be above the usual limit.
        let high = read(high, "max")?.unwrap_or(longest.max(low));
        self.check(low, high, 0, usize::MAX)
    }

    fn check<T>(&self, low: T, high: T, lowest: T, highest: T) -> PyResult<(T, T)>
    where
        T: PartialOrd + std::fmt::Display,
    {
        if !(lowest <= low && low <= high && high <= highest) {
            stop!("{}: no value can be between {low} and {high}", self.here);
        }
        Ok((low, high))
    }

    fn byte_limit(&mut self) -> PyResult<usize> {
        let Some(rule) = self.take("MaxLen")? else {
            stop!("{}: bytes need a size limit, such as Annotated[bytes, MaxLen(65536)]", self.here);
        };
        match rule.getattr("max")?.extract::<usize>() {
            Ok(max) if (1..=MAX_BYTES).contains(&max) => Ok(max),
            _ => stop!("{}: MaxLen of bytes is from 1 to {MAX_BYTES}", self.here),
        }
    }

    fn text(&mut self) -> PyResult<Type> {
        let email = self.take("EmailRule")?.is_some();
        let schemes: Option<Vec<String>> = match self.take("Schemes")? {
            Some(rule) => Some(rule.getattr("names")?.extract()?),
            None => None,
        };
        let pattern: Option<String> = match self.take("Pattern")? {
            Some(rule) => Some(rule.getattr("regex")?.extract()?),
            None => None,
        };
        let here = self.here.clone();
        if email && schemes.is_some() {
            stop!("{here}: a str is an e-mail address or a URL, not both");
        }
        if pattern.as_deref() == Some("") {
            stop!("{here}: Pattern needs a regular expression");
        }
        if schemes.as_ref().is_some_and(Vec::is_empty) {
            stop!("{here}: Schemes needs a scheme, such as Schemes(\"https\")");
        }
        let (format, longest) = match (email, &schemes) {
            (true, _) => ("email", MAX_EMAIL),
            (_, Some(_)) => ("url", MAX_URL),
            _ => ("", MAX_TEXT),
        };
        let (min_len, max_len) = self.length(longest)?;
        if max_len > MAX_TEXT_CHARS {
            stop!("{here}: MaxLen is at most {MAX_TEXT_CHARS} characters, which is 1 MiB of UTF-8");
        }
        let rule = TextRule::new(
            format,
            schemes.unwrap_or_default(),
            &pattern.unwrap_or_default(),
        );
        match rule {
            Ok(rule) => Ok(Type::Text {
                min_len,
                max_len,
                rule,
            }),
            Err(why) => stop!("{here}: {why}"),
        }
    }

    fn refuse_unused(&self, hint: &Bound<'py, PyAny>) -> PyResult<()> {
        let _ = self.tools;
        match self.found.first() {
            Some((name, _)) => stop!(
                "{}: {name} does not apply to {}",
                self.here,
                type_name(hint)
            ),
            None => Ok(()),
        }
    }
}

/// Whether a default written in Python keeps the rules of its own type.
pub(crate) fn keeps_rules(ty: &Type, value: &Bound<'_, PyAny>) -> bool {
    let json = Encoder::default().encode(value);
    json.is_ok_and(|json| v2_schema::parse_json(ty, &json).is_ok())
}
