//! A value of a document or of the variables, as the JSON that the route reads.
//! Numbers keep every digit: they are never turned into a float and back.

use std::collections::{HashMap, HashSet};

use serde_json::value::RawValue;

use crate::lang::{NameType, Refusal, Value, VariableDefinition};
use crate::schema::{Input, Kind, Scalar, Schema, TypeRef};

/// The deepest value of a variable.
const DEEPEST: usize = 32;

struct Variable {
    ty: TypeRef,
    /// It has a default that is not `null`.
    defaulted: bool,
    /// Nothing when it is left out and has no default.
    json: Option<String>,
}

pub(super) struct Variables<'s> {
    schema: &'s Schema,
    declared: HashMap<String, Variable>,
    used: HashSet<String>,
    /// Bytes of JSON that may still be made from the values. One variable used
    /// at many places must not fill the memory.
    left: usize,
}

fn invalid(message: impl Into<String>) -> Refusal {
    Refusal::Invalid(message.into())
}

pub(crate) fn quoted(text: &str) -> String {
    serde_json::Value::from(text).to_string()
}

/// Whether a variable of type `from` may stand where `to` is wanted.
fn fits(from: &TypeRef, to: &TypeRef) -> bool {
    match (from, to) {
        (TypeRef::NonNull(from), TypeRef::NonNull(to)) => fits(from, to),
        (_, TypeRef::NonNull(_)) => false,
        (TypeRef::NonNull(from), to) => fits(from, to),
        (TypeRef::List(from), TypeRef::List(to)) => fits(from, to),
        (TypeRef::Named(from), TypeRef::Named(to)) => from == to,
        _ => false,
    }
}

impl<'s> Variables<'s> {
    pub(super) fn new(
        schema: &'s Schema,
        definitions: &[VariableDefinition],
        given: &HashMap<String, Box<RawValue>>,
        left: usize,
    ) -> Result<Self, Refusal> {
        let mut variables = Self { schema, declared: HashMap::new(), used: HashSet::new(), left };
        for one in definitions {
            let ty = variables.type_of(&one.ty)?;
            let inner = ty.named();
            if !matches!(schema.get(inner).kind, Kind::Scalar(_) | Kind::Enum(_) | Kind::Input(_)) {
                return Err(invalid(format!("the variable ${} must have an input type", one.name)));
            }
            let default = match &one.default {
                Some(value) => variables.literal(value, &ty, 0)?,
                None => None,
            };
            let defaulted = default.as_deref().is_some_and(|json| json != "null");
            let json = match given.get(&one.name) {
                Some(raw) => Some(variables.given(raw, &ty, 0).map_err(|refusal| match refusal {
                    Refusal::Invalid(why) => invalid(format!("the variable ${}: {why}", one.name)),
                    other => other,
                })?),
                None => default,
            };
            if json.is_none() && matches!(ty, TypeRef::NonNull(_)) {
                return Err(invalid(format!("the variable ${} is missing", one.name)));
            }
            variables.declared.insert(one.name.clone(), Variable { ty, defaulted, json });
        }
        Ok(variables)
    }

    fn type_of(&self, ty: &NameType) -> Result<TypeRef, Refusal> {
        Ok(match ty {
            NameType::Named(name) => {
                let id = self.schema.find(name).ok_or_else(|| invalid(format!("there is no type {name}")))?;
                TypeRef::Named(id)
            }
            NameType::List(inner) => self.type_of(inner)?.list(),
            NameType::NonNull(inner) => self.type_of(inner)?.non_null(),
        })
    }

    /// Takes `bytes` of the budget, before they are copied.
    pub(super) fn spend(&mut self, bytes: usize) -> Result<(), Refusal> {
        let too_large = || Refusal::TooLarge("the values of the document are too large once they are filled in".into());
        self.left = self.left.checked_sub(bytes).ok_or_else(too_large)?;
        Ok(())
    }

    pub(super) fn unused(&self) -> Option<&str> {
        let declared = self.declared.keys();
        declared.map(String::as_str).find(|name| !self.used.contains(*name))
    }

    fn variable(&mut self, name: &str, ty: &TypeRef) -> Result<Option<String>, Refusal> {
        let found = self.declared.get(name).ok_or_else(|| invalid(format!("${name} is not declared")))?;
        // A variable with a default may stand where a value must be.
        let fits = match ty {
            TypeRef::NonNull(inner) if found.defaulted => fits(&found.ty, inner),
            ty => fits(&found.ty, ty),
        };
        if !fits {
            return Err(invalid(format!("${name} has another type than the place it is used in")));
        }
        self.used.insert(name.to_owned());
        self.spend(found.json.as_ref().map_or(0, String::len))?;
        let json = self.declared.get(name).and_then(|one| one.json.clone());
        if matches!(ty, TypeRef::NonNull(_)) && json.as_deref() == Some("null") {
            return Err(invalid(format!("${name} cannot be null here")));
        }
        Ok(json)
    }

    /// The arguments of a field or the fields of an input object, as one JSON
    /// object. A variable that is left out leaves its member out.
    pub(super) fn object(
        &mut self,
        wanted: &[Input],
        given: &[(String, Value)],
        depth: usize,
    ) -> Result<String, Refusal> {
        if let Some((name, _)) = given.iter().find(|(name, _)| wanted.iter().all(|one| one.name != *name)) {
            return Err(invalid(format!("there is no argument or field {name} here")));
        }
        let mut out = String::from("{");
        for one in wanted {
            let value = given.iter().find(|(name, _)| *name == one.name);
            let json = match value {
                Some((_, value)) => self.literal(value, &one.ty, depth + 1)?,
                None => None,
            };
            match json {
                Some(json) => member(&mut out, &one.name, &json),
                None if matches!(one.ty, TypeRef::NonNull(_)) && one.default.is_none() => {
                    return Err(invalid(format!("{} is missing", one.name)));
                }
                None => {}
            }
        }
        out.push('}');
        Ok(out)
    }

    /// A value written in the document. None for a variable that is left out.
    pub(super) fn literal(&mut self, value: &Value, ty: &TypeRef, depth: usize) -> Result<Option<String>, Refusal> {
        if let Value::Variable(name) = value {
            return self.variable(name, ty);
        }
        let (ty, required) = match ty {
            TypeRef::NonNull(inner) => (&**inner, true),
            ty => (ty, false),
        };
        if *value == Value::Null {
            return match required {
                true => Err(invalid("null is not allowed here")),
                false => Ok(Some("null".into())),
            };
        }
        let id = match ty {
            TypeRef::List(item) => {
                // One value is a list of one.
                let items = match value {
                    Value::List(items) => items.as_slice(),
                    one => std::slice::from_ref(one),
                };
                let mut out = Vec::with_capacity(items.len());
                for one in items {
                    match self.literal(one, item, depth + 1)? {
                        Some(json) => out.push(json),
                        None if matches!(**item, TypeRef::NonNull(_)) => {
                            return Err(invalid("a list of values that are not null has a missing variable"));
                        }
                        None => out.push("null".into()),
                    }
                }
                return Ok(Some(format!("[{}]", out.join(","))));
            }
            ty => ty.named(),
        };
        let schema = self.schema;
        let name = &schema.get(id).name;
        let wrong = || invalid(format!("this value is not a {name}"));
        let json = match (&schema.get(id).kind, value) {
            (Kind::Input(fields), Value::Object(members)) => self.object(fields, members, depth)?,
            (Kind::Enum(values), Value::Enum(one)) if values.contains(one) => quoted(one),
            (Kind::Scalar(Scalar::Json), value) => self.any(value, depth)?,
            (Kind::Scalar(scalar), value) => match (scalar, value) {
                (Scalar::Boolean, Value::Bool(one)) => one.to_string(),
                (Scalar::Int, Value::Int(digits)) => integer(digits, true).ok_or_else(wrong)?,
                (Scalar::Long, Value::Int(digits) | Value::Text(digits)) => {
                    integer(digits, false).ok_or_else(wrong)?
                }
                (Scalar::Float, Value::Int(digits) | Value::Float(digits)) => digits.clone(),
                (Scalar::Decimal, Value::Int(digits) | Value::Float(digits)) => quoted(digits),
                (
                    Scalar::String
                    | Scalar::Decimal
                    | Scalar::Date
                    | Scalar::DateTime
                    | Scalar::Time
                    | Scalar::Duration
                    | Scalar::Uuid
                    | Scalar::Base64,
                    Value::Text(text),
                ) => quoted(text),
                _ => return Err(wrong()),
            },
            _ => return Err(wrong()),
        };
        Ok(Some(json))
    }

    /// A literal for the `JSON` scalar.
    fn any(&mut self, value: &Value, depth: usize) -> Result<String, Refusal> {
        if depth > DEEPEST {
            return Err(Refusal::TooLarge("a value nests too deep".into()));
        }
        Ok(match value {
            Value::Variable(name) => {
                let found = self.declared.get(name).ok_or_else(|| invalid(format!("${name} is not declared")))?;
                self.used.insert(name.clone());
                self.spend(found.json.as_ref().map_or(4, String::len))?;
                let json = self.declared.get(name).and_then(|one| one.json.clone());
                json.unwrap_or_else(|| "null".into())
            }
            Value::Int(digits) | Value::Float(digits) => digits.clone(),
            Value::Text(text) | Value::Enum(text) => quoted(text),
            Value::Bool(one) => one.to_string(),
            Value::Null => "null".into(),
            Value::List(items) => {
                let items: Result<Vec<_>, _> = items.iter().map(|one| self.any(one, depth + 1)).collect();
                format!("[{}]", items?.join(","))
            }
            Value::Object(members) => {
                let mut out = String::from("{");
                for (name, value) in members {
                    let json = self.any(value, depth + 1)?;
                    member(&mut out, name, &json);
                }
                out.push('}');
                out
            }
        })
    }

    /// A value of the `variables` of the request.
    fn given(&self, raw: &RawValue, ty: &TypeRef, depth: usize) -> Result<String, Refusal> {
        if depth > DEEPEST {
            return Err(Refusal::TooLarge("a variable nests too deep".into()));
        }
        let text = raw.get();
        let (ty, required) = match ty {
            TypeRef::NonNull(inner) => (&**inner, true),
            ty => (ty, false),
        };
        if text == "null" {
            return match required {
                true => Err(invalid("null is not allowed here")),
                false => Ok("null".into()),
            };
        }
        let first = text.as_bytes().first().copied().unwrap_or_default();
        let id = match ty {
            TypeRef::List(item) => {
                let items: Vec<&RawValue> = match first {
                    b'[' => serde_json::from_str(text).map_err(|_| invalid("the list cannot be read"))?,
                    _ => vec![raw],
                };
                let items: Result<Vec<_>, _> = items.iter().map(|one| self.given(one, item, depth + 1)).collect();
                return Ok(format!("[{}]", items?.join(",")));
            }
            ty => ty.named(),
        };
        let found = &self.schema.get(id);
        let wrong = || invalid(format!("this value is not a {}", found.name));
        let is_text = first == b'"';
        let is_number = first == b'-' || first.is_ascii_digit();
        let unquoted = || serde_json::from_str::<String>(text).map_err(|_| wrong());
        match &found.kind {
            Kind::Input(fields) => {
                let members: HashMap<String, &RawValue> = serde_json::from_str(text).map_err(|_| wrong())?;
                if members.keys().any(|name| fields.iter().all(|one| one.name != *name)) {
                    return Err(invalid(format!("{} has a field that it does not know", found.name)));
                }
                let mut out = String::from("{");
                for one in fields {
                    match members.get(&one.name) {
                        Some(value) => member(&mut out, &one.name, &self.given(value, &one.ty, depth + 1)?),
                        None if matches!(one.ty, TypeRef::NonNull(_)) => {
                            return Err(invalid(format!("{} is missing", one.name)));
                        }
                        None => {}
                    }
                }
                out.push('}');
                Ok(out)
            }
            Kind::Enum(values) if is_text && values.contains(&unquoted()?) => Ok(text.into()),
            Kind::Scalar(scalar) => match scalar {
                Scalar::Json => Ok(text.into()),
                Scalar::Boolean if first == b't' || first == b'f' => Ok(text.into()),
                Scalar::Int if is_number => integer(text, true).ok_or_else(wrong),
                Scalar::Long if is_number => integer(text, false).ok_or_else(wrong),
                Scalar::Long if is_text => integer(&unquoted()?, false).ok_or_else(wrong),
                Scalar::Float if is_number => Ok(text.into()),
                Scalar::String
                | Scalar::Decimal
                | Scalar::Date
                | Scalar::DateTime
                | Scalar::Time
                | Scalar::Duration
                | Scalar::Uuid
                | Scalar::Base64
                    if is_text =>
                {
                    Ok(text.into())
                }
                _ => Err(wrong()),
            },
            _ => Err(wrong()),
        }
    }
}

/// A whole number of 32 or 64 bits, as JSON.
fn integer(digits: &str, small: bool) -> Option<String> {
    let number: i64 = digits.parse().ok()?;
    if small {
        i32::try_from(number).ok()?;
    }
    Some(number.to_string())
}

fn member(out: &mut String, name: &str, json: &str) {
    if out.len() > 1 {
        out.push(',');
    }
    out.push_str(&quoted(name));
    out.push(':');
    out.push_str(json);
}
