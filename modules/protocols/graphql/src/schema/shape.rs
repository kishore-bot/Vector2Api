//! One JSON Schema of `engine.routes/1` as a GraphQL type. `None` when GraphQL
//! cannot say it, such as a union or an object without fields.

use serde_json::Value as Json;

use super::{Field, Input, Kind, Scalar, Schema, TypeRef, is_name};

/// The deepest schema that becomes types.
const MAX_DEPTH: usize = 32;

/// Why a schema gives no type.
pub(super) enum Refused {
    /// The route is left out.
    CannotBeSaid,
    /// The app does not start.
    Clash(String),
}

/// The pattern of `Decimal` in the schemas of the engine.
const DECIMAL: &str = r"^-?[0-9]+(\.[0-9]+)?$";

fn pascal(name: &str) -> String {
    let parts = name.split(['_', '.']).filter(|part| !part.is_empty());
    parts
        .map(|part| {
            let mut chars = part.chars();
            let first = chars.next().map(|c| c.to_ascii_uppercase());
            first.into_iter().chain(chars).collect::<String>()
        })
        .collect()
}

/// The field name of a route: `Orders.recent_paid` is `ordersRecentPaid`.
pub(super) fn field_name(route: &str) -> String {
    let joined = pascal(route);
    let mut chars = joined.chars();
    let first = chars.next().map(|c| c.to_ascii_lowercase());
    first.into_iter().chain(chars).collect()
}

/// The start of the type names of a route: its field name with a large letter.
pub(super) fn type_prefix(field: &str) -> String {
    pascal(field)
}

/// The name of the type at a property below `parent`. The `_` keeps a property
/// apart from a route whose name goes on in the same letters.
pub(super) fn below(parent: &str, property: &str) -> String {
    format!("{parent}_{}", pascal(property))
}

pub(super) struct Read<'a> {
    pub schema: &'a mut Schema,
    /// Input types are apart from output types.
    pub input: bool,
}

impl Read<'_> {
    fn scalar(&self, scalar: Scalar) -> TypeRef {
        TypeRef::Named(self.schema.find(scalar.name()).unwrap_or_default())
    }

    /// The type, without `!`, and whether `null` is one of its values.
    pub(super) fn ty(&mut self, json: &Json, name: &str, depth: usize) -> Result<(TypeRef, bool), Refused> {
        if depth > MAX_DEPTH {
            return Err(Refused::CannotBeSaid);
        }
        if let Some(Json::Array(options)) = json.get("anyOf") {
            let is_null = |one: &Json| one.get("type").and_then(Json::as_str) == Some("null");
            return match options.as_slice() {
                [one, null] | [null, one] if is_null(null) && !is_null(one) => {
                    Ok((self.ty(one, name, depth + 1)?.0, true))
                }
                _ => Err(Refused::CannotBeSaid),
            };
        }
        if let Some(Json::Array(values)) = json.get("enum") {
            return Ok((self.choice(values, name)?, false));
        }
        let format = json.get("format").and_then(Json::as_str);
        let ty = match json.get("type").and_then(Json::as_str) {
            Some("boolean") => self.scalar(Scalar::Boolean),
            Some("integer") => {
                let small = |key: &str| json.get(key).and_then(Json::as_i64).is_some_and(|n| i32::try_from(n).is_ok());
                let both = small("minimum") && small("maximum");
                self.scalar(if both { Scalar::Int } else { Scalar::Long })
            }
            Some("number") => self.scalar(Scalar::Float),
            Some("string") => self.scalar(match format {
                Some("date") => Scalar::Date,
                Some("date-time") => Scalar::DateTime,
                Some("time-local") => Scalar::Time,
                Some("iso8601-duration") => Scalar::Duration,
                Some("uuid") => Scalar::Uuid,
                _ if json.get("contentEncoding").is_some() => Scalar::Base64,
                _ if json.get("pattern").and_then(Json::as_str) == Some(DECIMAL) => Scalar::Decimal,
                _ => Scalar::String,
            }),
            // Different types in each place have no GraphQL type: any JSON.
            Some("array") if json.get("prefixItems").is_some() => self.scalar(Scalar::Json),
            Some("array") => {
                let items = json.get("items").ok_or(Refused::CannotBeSaid)?;
                let (item, nullable) = self.ty(items, name, depth + 1)?;
                match nullable {
                    true => item.list(),
                    false => item.non_null().list(),
                }
            }
            Some("object") => self.object(json, name, depth)?,
            _ => return Err(Refused::CannotBeSaid),
        };
        Ok((ty, false))
    }

    /// An enum when every value can be a GraphQL enum value, else its scalar.
    fn choice(&mut self, values: &[Json], name: &str) -> Result<TypeRef, Refused> {
        if values.is_empty() {
            return Err(Refused::CannotBeSaid);
        }
        if values.iter().all(Json::is_i64) {
            let small = values.iter().filter_map(Json::as_i64).all(|n| i32::try_from(n).is_ok());
            return Ok(self.scalar(if small { Scalar::Int } else { Scalar::Long }));
        }
        let texts: Option<Vec<&str>> = values.iter().map(Json::as_str).collect();
        let texts = texts.ok_or(Refused::CannotBeSaid)?;
        let named = |text: &&str| is_name(text) && !["true", "false", "null"].contains(text);
        if !texts.iter().all(named) {
            return Ok(self.scalar(Scalar::String));
        }
        let texts: Vec<String> = texts.into_iter().map(String::from).collect();
        // An input and an output of one name would be two types.
        let name = if self.input { format!("{name}Value") } else { name.to_owned() };
        Ok(TypeRef::Named(self.schema.add(&name, Kind::Enum(texts)).map_err(Refused::Clash)?))
    }

    fn object(&mut self, json: &Json, name: &str, depth: usize) -> Result<TypeRef, Refused> {
        let props = json.get("properties").and_then(Json::as_object);
        let props = props.filter(|props| !props.is_empty() && props.keys().all(|key| is_name(key)));
        let props = props.ok_or(Refused::CannotBeSaid)?;
        let required = json.get("required").and_then(Json::as_array);
        let full = if self.input { format!("{name}Input") } else { name.to_owned() };
        let empty = if self.input { Kind::Input(Vec::new()) } else { Kind::Object(Vec::new()) };
        let id = self.schema.add(&full, empty).map_err(Refused::Clash)?;
        let mut inputs = Vec::new();
        let mut fields = Vec::new();
        for (key, value) in props {
            let (ty, nullable) = self.ty(value, &below(name, key), depth + 1)?;
            let required = required.is_some_and(|all| all.iter().any(|one| one.as_str() == Some(key)));
            let ty = if required && !nullable { ty.non_null() } else { ty };
            match self.input {
                true => inputs.push(Input { name: key.clone(), ty, default: None }),
                false => fields.push(Field {
                    name: key.clone(),
                    about: String::new(),
                    ty,
                    args: Vec::new(),
                    operation: None,
                }),
            }
        }
        self.schema.types[id].kind = match self.input {
            true => Kind::Input(inputs),
            false => Kind::Object(fields),
        };
        Ok(TypeRef::Named(id))
    }
}
