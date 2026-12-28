//! `Annotated[NewTask, Form()]`: the body of a route as a form. Read once, at the
//! start: which fields there are, which are files, and how much each may hold.

use std::sync::Arc;

use pyo3::prelude::*;
use pyo3::types::{PyString, PyTuple, PyType};
use v2_schema::{Type, schema_of};

use super::build::Builder;
use super::tools::{Tools, type_name};
use crate::errors::stop;
use crate::host::{FormSlot, Holds, Layout, SNIFFED};

/// The files of one field, when `list[Upload]` names no `MaxLen`.
const MANY_FILES: usize = 10;
const MOST_FILES: usize = 100;
const MOST_FIELDS: usize = 100;

/// What builds the object of the class on the Python thread.
pub(crate) struct FormBody {
    pub class: Py<PyType>,
    /// In the order of `layout.slots`.
    pub fields: Vec<FormValue>,
    /// The class has a `__post_init__`, whose refusal is a 422.
    pub checks: bool,
    pub layout: Arc<Layout>,
}

pub(crate) struct FormValue {
    pub name: Py<PyString>,
    /// None for a file. For a list, that of one item.
    pub builder: Option<Builder>,
}

impl FormBody {
    /// The schema of the body for the API description, as JSON.
    pub fn schema(&self) -> serde_json::Value {
        let mut properties = serde_json::Map::new();
        let mut required = Vec::new();
        let of = |ty: &Type| serde_json::from_str::<serde_json::Value>(&schema_of(ty)).unwrap_or_default();
        let file = serde_json::json!({"type": "string", "format": "binary"});
        for slot in &self.layout.slots {
            let one = match &slot.holds {
                Holds::One(ty) => of(ty),
                Holds::Many { item, min, max, set } => {
                    let mut schema = serde_json::json!({"type": "array", "items": of(item), "minItems": min, "maxItems": max});
                    if set.is_some() {
                        schema["uniqueItems"] = true.into();
                    }
                    schema
                }
                Holds::Files { many, kinds, min, max, .. } => {
                    let mut file = file.clone();
                    if let Some(kind) = kinds.first() {
                        file["contentMediaType"] = serde_json::json!(kind);
                    }
                    match many {
                        true => serde_json::json!({"type": "array", "items": file, "minItems": min, "maxItems": max}),
                        false => file,
                    }
                }
            };
            properties.insert(slot.name.to_string(), one);
            if !slot.has_default && !slot.nullable {
                required.push(slot.name.to_string());
            }
        }
        let files = self.layout.slots.iter().any(|slot| matches!(slot.holds, Holds::Files { .. }));
        serde_json::json!({
            "schema": {"type": "object", "properties": properties, "required": required},
            "files": files,
        })
    }
}

/// None: the parameter is not a form.
pub(crate) fn read<'py>(tools: &Tools<'py>, hint: &Bound<'py, PyAny>, here: &str) -> PyResult<Option<FormBody>> {
    if !tools.is_origin(hint, &tools.annotated)? {
        return Ok(None);
    }
    let forms = tools.py.import("vector2.forms")?;
    let marker = forms.getattr("Form")?;
    let marks = hint.getattr("__metadata__")?.cast_into::<PyTuple>()?;
    if !marks.iter().any(|mark| mark.get_type().is(&marker) || mark.is(&marker)) {
        return Ok(None);
    }
    let class = tools.args(hint)?.remove(0);
    if !class.is_instance_of::<PyType>() || !tools.is_dataclass(&class)? {
        stop!("{here}: Form() stands on a dataclass, such as Annotated[NewTask, Form()].");
    }
    let hints = tools.hints(&class, here)?;
    let upload = forms.getattr("Upload")?;
    let mut slots = Vec::new();
    let mut fields = Vec::new();
    for field in tools.dataclasses.call_method1("fields", (&class,))?.try_iter()? {
        let field = field?;
        if !field.getattr("init")?.is_truthy()? {
            continue;
        }
        let name = field.getattr("name")?.cast_into::<PyString>()?;
        let text = name.to_str()?.to_owned();
        let at = format!("{here}: {}.{text}", type_name(&class));
        let Some(mut hint) = hints.get_item(&text)? else { stop!("{at} needs a type") };
        if tools.placed(&hint, &at)?.is_some() {
            stop!("{at}: Header(), Cookie() and Query() stand on a parameter of a handler, not on a field of a class");
        }
        let outside = tools.outside(&text, Some(&hint), &at)?;
        if slots.iter().any(|other: &FormSlot| *other.name == *outside) {
            stop!("{here}: two fields of the form are sent as '{outside}'. Rename one of them.");
        }
        while let Some(real) = tools.aliased(&hint)? {
            hint = real;
        }
        let has_default = !field.getattr("default")?.is(&tools.missing)
            || !field.getattr("default_factory")?.is(&tools.missing);
        let (holds, builder, nullable) = match files(tools, &upload, &hint, &at)? {
            Some((holds, nullable)) => (holds, None, nullable),
            None => values(tools, &hint, &at)?,
        };
        slots.push(FormSlot { name: outside.into(), holds, has_default, nullable });
        fields.push(FormValue { name: name.unbind(), builder });
    }
    if slots.is_empty() || slots.len() > MOST_FIELDS {
        stop!("{here}: a form has 1 to {MOST_FIELDS} fields");
    }
    let checks = class.hasattr("__post_init__")?;
    let class = class.cast_into::<PyType>()?.unbind();
    Ok(Some(FormBody { class, fields, checks, layout: Arc::new(Layout { slots }) }))
}

/// A field of one or many values.
fn values<'py>(tools: &Tools<'py>, hint: &Bound<'py, PyAny>, at: &str) -> PyResult<(Holds, Option<Builder>, bool)> {
    let shape = tools.shape(hint, at)?;
    let nullable = shape.nullable;
    let single = |ty: &Type| {
        !matches!(ty, Type::Object(_) | Type::List { .. } | Type::Tuple(_) | Type::Union(_) | Type::Nullable(_))
    };
    Ok(match (shape.ty, shape.builder) {
        (Type::List { item, min_len, max_len, .. }, Builder::List(builder)) if single(item.unwrapped()) => {
            (Holds::Many { item: *item, min: min_len, max: max_len, set: None }, Some(*builder), nullable)
        }
        (Type::List { item, min_len, max_len, .. }, Builder::Set(builder, frozen)) if single(item.unwrapped()) => {
            (Holds::Many { item: *item, min: min_len, max: max_len, set: Some(frozen) }, Some(*builder), nullable)
        }
        (ty, builder) if single(ty.unwrapped()) => (Holds::One(ty), Some(builder), nullable),
        _ => stop!(
            "{at}: a field of a form is one value, a list of them, or an Upload. Send nested data \
             as JSON."
        ),
    })
}

/// `Upload`, `list[Upload]`, both with `| None` and with the rules in `Annotated`.
fn files<'py>(
    tools: &Tools<'py>,
    upload: &Bound<'py, PyAny>,
    hint: &Bound<'py, PyAny>,
    at: &str,
) -> PyResult<Option<(Holds, bool)>> {
    let none = tools.py.None().into_bound(tools.py).get_type();
    let mut hint = hint.clone();
    let (mut nullable, mut many) = (false, false);
    // The rules, and whether they stand on the list or on one file.
    let mut marks = Vec::new();
    loop {
        if tools.is_origin(&hint, &tools.annotated)? {
            for mark in hint.getattr("__metadata__")?.cast_into::<PyTuple>()?.iter() {
                marks.push((mark, many));
            }
            hint = tools.args(&hint)?.remove(0);
        } else if !many && tools.is_list(&hint)? {
            many = true;
            hint = tools.args(&hint)?.remove(0);
        } else if let Some(origin) = tools.origin(&hint)?
            && (origin.is(&tools.union) || origin.str()?.to_string_lossy().contains("UnionType"))
        {
            let members = tools.args(&hint)?;
            let [first, second] = members.as_slice() else { return Ok(None) };
            hint = match (first.is(&none), second.is(&none)) {
                (true, false) => second.clone(),
                (false, true) => first.clone(),
                _ => return Ok(None),
            };
            nullable = true;
        } else {
            break;
        }
    }
    if !hint.is(upload) {
        return Ok(None);
    }
    let rules = tools.py.import("vector2.fields")?;
    let forms = tools.py.import("vector2.forms")?;
    let (mut size, mut kinds, mut most, mut least) = (None, Vec::new(), None, 0);
    for (mark, inside_list) in marks {
        let kind = mark.get_type();
        if kind.is(&forms.getattr("MaxSize")?) {
            let text: String = mark.getattr("size")?.extract()?;
            let Some(bytes) = bytes_of(&text) else {
                stop!("{at}: MaxSize({text:?}) is a size such as \"500 KB\", \"5 MB\" or \"1 GB\" (at most 16 GB)");
            };
            size = Some(bytes);
        } else if kind.is(&forms.getattr("Types")?) {
            for one in mark.getattr("names")?.try_iter()? {
                let one: String = one?.extract()?;
                let Some(found) = SNIFFED.iter().find(|known| **known == one) else {
                    stop!(
                        "{at}: Types({one:?}): the engine cannot tell this type from the bytes of a file. \
                         It knows {}. Leave Types out and check the file yourself.",
                        SNIFFED.join(", ")
                    );
                };
                kinds.push(*found);
            }
            if kinds.is_empty() {
                stop!("{at}: Types() names no type");
            }
        } else if many && !inside_list && kind.is(&rules.getattr("MaxLen")?) {
            most = Some(mark.getattr("max")?.extract::<usize>()?);
        } else if many && !inside_list && kind.is(&rules.getattr("MinLen")?) {
            least = mark.getattr("min")?.extract::<usize>()?;
        } else if kind.is(&rules.getattr("Json")?) {
            // Its name, which is read already.
        } else {
            stop!("{at}: an Upload takes MaxSize and Types, and a list of them MinLen and MaxLen");
        }
    }
    let max = match many {
        true => most.unwrap_or(MANY_FILES),
        false => 1,
    };
    if max == 0 || max > MOST_FILES || least > max {
        stop!("{at}: a list of files has a MaxLen of 1 to {MOST_FILES}, not below its MinLen");
    }
    Ok(Some((Holds::Files { size, kinds, many, min: least, max }, nullable)))
}

fn bytes_of(text: &str) -> Option<usize> {
    let text = text.trim();
    let end = text.find(|c: char| !c.is_ascii_digit())?;
    let number: usize = text[..end].parse().ok()?;
    let unit: usize = match text[end..].trim() {
        "B" => 1,
        "KB" => 1 << 10,
        "MB" => 1 << 20,
        "GB" => 1 << 30,
        _ => return None,
    };
    number.checked_mul(unit).filter(|bytes| (1..=16 << 30).contains(bytes))
}
