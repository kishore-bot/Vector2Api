//! JSON Schema (2020-12) made from the `Type` that checks requests, so what a
//! module is told and what the engine accepts cannot differ.

use serde_json::{Map, Value as Json, json};

use crate::call_json::Named;
use crate::times::{DURATION_PATTERN, TIME_PATTERN, duration_text};
use crate::{Field, Type, Value};

const DIALECT: &str = "https://json-schema.org/draft/2020-12/schema";

/// The schema of a route's input: one property for each parameter.
#[must_use]
pub fn input_schema(params: &[Named]) -> String {
    let properties = params.iter().map(|param| (param.name.clone(), node(&param.ty))).collect();
    let required = params.iter().filter(|param| param.required).map(|param| Json::from(param.name.clone()));
    document(object(properties, required.collect()))
}

/// The schema of one type, such as the answer of a route.
#[must_use]
pub fn schema_of(ty: &Type) -> String {
    document(node(ty))
}

fn document(mut schema: Json) -> String {
    if let Json::Object(map) = &mut schema {
        map.insert("$schema".into(), DIALECT.into());
    }
    schema.to_string()
}

fn object(properties: Map<String, Json>, required: Vec<Json>) -> Json {
    // The check refuses a name that the type does not have.
    json!({"type": "object", "properties": properties, "required": required, "additionalProperties": false})
}

fn node(ty: &Type) -> Json {
    match ty {
        Type::Bool => json!({"type": "boolean"}),
        Type::Int { min, max } => {
            let mut schema = json!({"type": "integer"});
            if *min != i64::MIN {
                schema["minimum"] = (*min).into();
            }
            if *max != i64::MAX {
                schema["maximum"] = (*max).into();
            }
            schema
        }
        Type::Float { min, max } => {
            let mut schema = json!({"type": "number"});
            // JSON has no infinity, and no limit is the same.
            if min.is_finite() {
                schema["minimum"] = json!(min);
            }
            if max.is_finite() {
                schema["maximum"] = json!(max);
            }
            schema
        }
        Type::Text { min_len, max_len, rule } => {
            let mut schema = json!({"type": "string", "minLength": min_len, "maxLength": max_len});
            if let (Some(rule), Json::Object(map)) = (rule, &mut schema) {
                rule.describe(map);
            }
            schema
        }
        Type::Choice(values) => json!({"enum": values.iter().map(value_json).collect::<Vec<_>>()}),
        Type::Date => json!({"type": "string", "format": "date"}),
        Type::DateTime => json!({"type": "string", "format": "date-time"}),
        // `time` of JSON Schema wants an offset; `time-local` is the one without.
        Type::Time => json!({"type": "string", "format": "time-local", "pattern": TIME_PATTERN}),
        // `duration` of JSON Schema has no sign and no fraction.
        Type::Duration { min, max } => {
            let mut schema = json!({"type": "string", "format": "iso8601-duration", "pattern": DURATION_PATTERN});
            let limits = [(*min, i64::MIN, "Least"), (*max, i64::MAX, "Most")];
            let said: Vec<String> = limits
                .iter()
                .filter(|(limit, none, _)| limit != none)
                .map(|(limit, _, word)| format!("{word} {}.", duration_text(*limit)))
                .collect();
            if !said.is_empty() {
                schema["description"] = said.join(" ").into();
            }
            schema
        }
        Type::Uuid => json!({"type": "string", "format": "uuid"}),
        Type::Decimal => json!({"type": "string", "pattern": r"^-?[0-9]+(\.[0-9]+)?$"}),
        Type::Bytes { max_len } => {
            // The longest text: the padding may be there.
            json!({"type": "string", "contentEncoding": "base64url", "maxLength": max_len.div_ceil(3) * 4})
        }
        Type::List { item, min_len, max_len, unique } => {
            let mut schema = json!({"type": "array", "items": node(item), "minItems": min_len, "maxItems": max_len});
            if *unique {
                schema["uniqueItems"] = true.into();
            }
            schema
        }
        Type::Object(fields) => fields_node(fields),
        Type::Tuple(types) => {
            let places: Vec<Json> = types.iter().map(node).collect();
            json!({"type": "array", "prefixItems": places, "items": false, "minItems": types.len(), "maxItems": types.len()})
        }
        Type::Union(types) => json!({"anyOf": types.iter().map(node).collect::<Vec<_>>()}),
        Type::Nullable(inner) => json!({"anyOf": [node(inner), {"type": "null"}]}),
    }
}

fn fields_node(fields: &[Field]) -> Json {
    let properties = fields.iter().map(|field| (field.name.to_string(), node(&field.ty))).collect();
    let required = fields.iter().filter(|field| field.required).map(|field| Json::from(field.name.to_string()));
    object(properties, required.collect())
}

fn value_json(value: &Value) -> Json {
    match value {
        Value::Null => Json::Null,
        Value::Bool(value) => Json::from(*value),
        Value::Int(value) => Json::from(*value),
        Value::Float(value) => json!(value),
        Value::Text(text) => Json::from(text.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::input_schema;
    use crate::{Named, Slot, Type};

    #[test]
    fn a_query_value_without_a_default_is_required_and_no_limit_is_left_out() {
        let float = Type::Float { min: f64::NEG_INFINITY, max: f64::INFINITY };
        let text = input_schema(&[Named { name: "x".into(), slot: Slot::Query, ty: float, required: true }]);
        let schema: serde_json::Value = serde_json::from_str(&text).expect("JSON");
        assert_eq!(schema["required"][0], "x");
        assert_eq!(schema["additionalProperties"], false);
        assert!(schema["properties"]["x"].get("minimum").is_none());
    }
}

#[cfg(test)]
mod tuples {
    use super::schema_of;
    use crate::json::write_data;
    use crate::{Type, parse_json};

    fn pair() -> Type {
        Type::Tuple(vec![Type::INT, Type::Bool])
    }

    #[test]
    fn a_tuple_checks_each_place_and_its_length() {
        let data = parse_json(&pair(), b"[1,true]").expect("fits");
        let mut out = Vec::new();
        write_data(&mut out, &pair(), &data);
        assert_eq!(out, b"[1,true]");
        for wrong in ["[1]", "[1,true,2]", "[true,1]", "[]", "{}", "null"] {
            assert!(parse_json(&pair(), wrong.as_bytes()).is_err(), "{wrong}");
        }
    }

    #[test]
    fn the_schema_of_a_tuple_names_each_place() {
        let schema: serde_json::Value = serde_json::from_str(&schema_of(&pair())).expect("JSON");
        assert_eq!(schema["prefixItems"][1]["type"], "boolean");
        assert_eq!(schema["items"], false);
        assert_eq!((&schema["minItems"], &schema["maxItems"]), (&2.into(), &2.into()));
    }
}
