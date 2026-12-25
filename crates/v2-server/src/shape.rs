//! Shapes and values as `vector build --native` writes them, made into the
//! types that the engine checks with. The same rules as `compile` in
//! `v2-python/src/schema.rs`, which reads the Python objects instead.

use std::sync::Arc;

use serde_json::Value as Json;
use v2_core::{Field, TextRule, Type, Value};
use v2_db::{Fixed, Param};

/// `{"kind": "int", "min": 1, "max": 9, "nullable": false, ...}`
///
/// # Errors
/// What does not fit, for the startup message.
pub fn shape(json: &Json) -> Result<Type, String> {
    let get = |name: &str| json.get(name).unwrap_or(&Json::Null);
    let kind = get("kind").as_str().ok_or("a shape has no kind")?;
    // As `deny_unknown_fields` for the rest of the manifest: a part that is
    // not understood is refused, not left out.
    let known: &[&str] = match kind {
        "int" | "float" => &["min", "max"],
        "str" | "secret" => &["min", "max", "format", "schemes", "pattern"],
        "list" => &["min", "max", "item"],
        "choice" => &["members"],
        "object" => &["fields"],
        "union" => &["members"],
        _ => &[],
    };
    let mut keys = vec!["kind", "nullable"];
    keys.extend_from_slice(known);
    only(json, &keys, kind)?;
    let int = |name: &str| {
        get(name)
            .as_i64()
            .ok_or_else(|| format!("{kind}: {name} is not an int"))
    };
    let size = |name: &str| {
        get(name)
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| format!("{kind}: {name} is not a size"))
    };
    // JSON has no infinity, so an open end is null. A bound is the text of
    // Python's `repr`, which gives back the same bits.
    let float = |name: &str, open: f64| match get(name) {
        Json::Null => Ok(open),
        value => value
            .as_str()
            .and_then(float_text)
            .ok_or_else(|| format!("{kind}: {name} is not a number")),
    };
    let ty = match kind {
        "bool" => Type::Bool,
        "int" => Type::Int {
            min: int("min")?,
            max: int("max")?,
        },
        "float" => Type::Float {
            min: float("min", f64::NEG_INFINITY)?,
            max: float("max", f64::INFINITY)?,
        },
        "str" | "secret" => Type::Text {
            min_len: size("min")?,
            max_len: size("max")?,
            rule: text_rule(json)?,
        },
        "date" => Type::Date,
        "datetime" => Type::DateTime,
        "uuid" => Type::Uuid,
        "decimal" => Type::Decimal,
        "choice" => {
            let members = get("members").as_array().ok_or("a choice has no members")?;
            let values = members
                .iter()
                .map(|member| match member {
                    Json::String(text) => Ok(Value::Text(text.as_str().into())),
                    other => other
                        .as_i64()
                        .map(Value::Int)
                        .ok_or_else(|| "a choice member is text or an int".to_owned()),
                })
                .collect::<Result<_, _>>()?;
            Type::Choice(values)
        }
        "list" => Type::List {
            item: Box::new(shape(get("item"))?),
            min_len: size("min")?,
            max_len: size("max")?,
        },
        "object" => {
            let fields = get("fields").as_array().ok_or("an object has no fields")?;
            let fields = fields
                .iter()
                .map(|field| {
                    only(field, &["name", "shape", "required", "default"], "a field")?;
                    let name = field
                        .get("name")
                        .and_then(Json::as_str)
                        .ok_or("a field has no name")?;
                    let default = match field.get("default") {
                        None | Some(Json::Null) => None,
                        // Kept as the JSON text that Python wrote, so the bytes match.
                        Some(Json::String(text)) => {
                            serde_json::from_str::<Json>(text)
                                .map_err(|_| format!("{name}: the default is not JSON"))?;
                            Some(text.as_bytes().into())
                        }
                        Some(_) => return Err(format!("{name}: the default is JSON text")),
                    };
                    Ok(Field {
                        name: name.into(),
                        ty: shape(field.get("shape").unwrap_or(&Json::Null))?,
                        required: field
                            .get("required")
                            .and_then(Json::as_bool)
                            .unwrap_or(true),
                        default,
                    })
                })
                .collect::<Result<_, String>>()?;
            Type::Object(fields)
        }
        "union" => {
            let members = get("members").as_array().ok_or("a union has no members")?;
            let types = members.iter().map(shape).collect::<Result<Vec<_>, _>>()?;
            // Python refuses these first. Refused here as well, so a manifest cannot slip one by.
            for (at, ty) in types.iter().enumerate() {
                if matches!(ty, Type::Nullable(_)) {
                    return Err("a member of a union may not take null".into());
                }
                if types[..at]
                    .iter()
                    .any(|other| other.json_kind() == ty.json_kind())
                {
                    return Err(format!(
                        "a union has two members that both take JSON {} values",
                        ty.json_kind()
                    ));
                }
            }
            Type::Union(types)
        }
        other => return Err(format!("unknown shape {other}")),
    };
    Ok(if get("nullable").as_bool().unwrap_or(false) {
        Type::Nullable(Box::new(ty))
    } else {
        ty
    })
}

/// `json` is an object with no other keys than `known`.
fn only(json: &Json, known: &[&str], what: &str) -> Result<(), String> {
    let object = json
        .as_object()
        .ok_or_else(|| format!("{what} is not an object"))?;
    match object.keys().find(|key| !known.contains(&key.as_str())) {
        Some(key) => Err(format!("{what}: unknown field {key}")),
        None => Ok(()),
    }
}

/// A value of the conditions of a page: `["int", 5]`, `["text", "open"]`,
/// `["list", [...]]` or `["tenant"]` where the caller's tenant goes.
///
/// # Errors
/// A value that is not written like that.
pub fn fixed(json: &Json) -> Result<Fixed, String> {
    if json.as_array().and_then(|tag| tag.first()?.as_str()) == Some("tenant") {
        return Ok(Fixed::Tenant);
    }
    if json.as_array().and_then(|tag| tag.first()?.as_str()) == Some("list") {
        let items = json
            .get(1)
            .and_then(Json::as_array)
            .ok_or("a list value has no items")?;
        return items
            .iter()
            .map(single)
            .collect::<Result<_, _>>()
            .map(|v| Fixed::Value(Param::List(v)));
    }
    single(json).map(|value| Fixed::Value(Param::One(value)))
}

fn single(json: &Json) -> Result<Value, String> {
    let tag = json
        .get(0)
        .and_then(Json::as_str)
        .ok_or("a value is written as [kind, value]")?;
    let value = json.get(1).unwrap_or(&Json::Null);
    let wrong = || format!("a value of kind {tag} does not fit");
    Ok(match tag {
        "null" => Value::Null,
        "bool" => Value::Bool(value.as_bool().ok_or_else(wrong)?),
        "int" => Value::Int(value.as_i64().ok_or_else(wrong)?),
        "float" => Value::Float(value.as_str().and_then(float_text).ok_or_else(wrong)?),
        "text" => Value::Text(value.as_str().ok_or_else(wrong)?.into()),
        _ => return Err(format!("unknown value kind {tag}")),
    })
}

/// A finite float written as text, such as `0.1` or `1e-07`.
/// The format and pattern of a text. A manifest leaves them out for plain text.
fn text_rule(json: &Json) -> Result<Option<Arc<TextRule>>, String> {
    let text = |name: &str| json.get(name).and_then(Json::as_str).unwrap_or_default();
    let schemes = match json.get("schemes") {
        None => Vec::new(),
        Some(found) => serde_json::from_value(found.clone())
            .map_err(|_| "schemes are a list of text".to_owned())?,
    };
    TextRule::new(text("format"), schemes, text("pattern"))
}

fn float_text(text: &str) -> Option<f64> {
    text.parse::<f64>().ok().filter(|x| x.is_finite())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn reads_every_kind() {
        let text = shape(&json!({"kind": "str", "min": 0, "max": 40, "nullable": true})).unwrap();
        assert!(matches!(
            text,
            Type::Nullable(inner) if matches!(*inner, Type::Text { min_len: 0, max_len: 40, .. })
        ));
        let open = shape(&json!({"kind": "float", "min": null, "max": "5.5"})).unwrap();
        assert!(matches!(open, Type::Float { min, max } if min == f64::NEG_INFINITY && max == 5.5));
        assert!(shape(&json!({"kind": "float", "min": 1.5, "max": null})).is_err());
        let choice = shape(&json!({"kind": "choice", "members": ["open", "done"]})).unwrap();
        assert!(matches!(choice, Type::Choice(values) if values.len() == 2));
        let object = shape(&json!({"kind": "object", "fields": [
            {"name": "width", "shape": {"kind": "int", "min": 0, "max": 9}, "required": true, "default": null},
            {"name": "unit", "shape": {"kind": "str", "min": 0, "max": 9}, "required": false, "default": "\"mm\""}
        ]}))
        .unwrap();
        let Type::Object(fields) = object else {
            panic!("an object")
        };
        assert_eq!(fields[1].default.as_deref(), Some(&b"\"mm\""[..]));
        assert!(
            shape(&json!({"kind": "list", "item": {"kind": "uuid"}, "min": 0, "max": 3})).is_ok()
        );
        assert!(shape(&json!({"kind": "bytes"})).is_err());
        // A key that this server does not know is refused, as elsewhere in the manifest.
        for wrong in [
            json!({"kind": "int", "min": 0, "max": 9, "pattern": "x"}),
            json!({"kind": "bool", "min": 0}),
            json!({"kind": "object", "fields": [
                {"name": "a", "shape": {"kind": "bool"}, "required": true, "default": null, "x": 1}
            ]}),
            json!({"kind": "list", "item": {"kind": "uuid", "max_len": 3}, "min": 0, "max": 3}),
            json!(["int"]),
        ] {
            let error = shape(&wrong).unwrap_err();
            assert!(
                error.contains("unknown field") || error.contains("no kind"),
                "{error}"
            );
        }
        assert!(shape(&json!({"kind": "int", "min": "a", "max": 1})).is_err());
    }

    #[test]
    fn reads_a_union_and_refuses_two_members_of_one_kind() {
        let union = shape(&json!({"kind": "union", "nullable": true, "members": [
            {"kind": "int", "min": 0, "max": 9, "nullable": false},
            {"kind": "str", "min": 0, "max": 9, "nullable": false}
        ]}))
        .unwrap();
        assert_eq!(union.json_kind(), "union");
        assert!(
            matches!(&union, Type::Nullable(inner) if matches!(&**inner, Type::Union(m) if m.len() == 2))
        );
        let clash = json!({"kind": "union", "nullable": false, "members": [
            {"kind": "int", "min": 0, "max": 9, "nullable": false},
            {"kind": "float", "min": null, "max": null, "nullable": false}
        ]});
        assert!(
            shape(&clash)
                .unwrap_err()
                .contains("both take JSON number values")
        );
    }

    #[test]
    fn reads_tagged_values() {
        assert!(matches!(fixed(&json!(["tenant"])).unwrap(), Fixed::Tenant));
        let Fixed::Value(Param::One(Value::Int(5))) = fixed(&json!(["int", 5])).unwrap() else {
            panic!("an int")
        };
        let Fixed::Value(Param::List(items)) =
            fixed(&json!(["list", [["text", "a"], ["null"]]])).unwrap()
        else {
            panic!("a list")
        };
        assert_eq!(items, vec![Value::Text("a".into()), Value::Null]);
        assert!(fixed(&json!(["float", "x"])).is_err());
        assert!(fixed(&json!(["float", "inf"])).is_err());
        let Fixed::Value(Param::One(Value::Float(x))) = fixed(&json!(["float", "0.1"])).unwrap()
        else {
            panic!("a float")
        };
        assert_eq!(x.to_bits(), 0.1f64.to_bits());
        assert!(fixed(&json!(5)).is_err());
    }
}
