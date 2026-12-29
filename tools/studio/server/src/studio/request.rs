//! The values of the form as the request: the path with its query, and the
//! body. Text becomes the type the schema says; the app checks the rules.

use std::collections::BTreeMap;

use serde_json::{Map, Value};
use v2_studio_format::{In, Route, Schema};

use super::form::body_fields;

#[derive(Debug, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub body: Vec<u8>,
}

fn encode(text: &str) -> String {
    let mut safe = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            safe.push(char::from(byte));
        } else {
            safe.push_str(&format!("%{byte:02X}"));
        }
    }
    safe
}

fn typed(schema: &Schema, text: &str) -> Result<Value, &'static str> {
    Ok(match schema {
        Schema::Bool => Value::Bool(text.parse().map_err(|_| "true or false")?),
        Schema::Int { .. } => {
            Value::from(text.trim().parse::<i64>().map_err(|_| "a whole number")?)
        }
        Schema::Float { .. } => {
            let number: f64 = text.trim().parse().map_err(|_| "a number")?;
            serde_json::Number::from_f64(number)
                .map(Value::Number)
                .ok_or("a number")?
        }
        Schema::Text { .. }
        | Schema::Date
        | Schema::DateTime
        | Schema::Time
        | Schema::Duration
        | Schema::Uuid
        | Schema::Decimal => {
            Value::String(text.to_string())
        }
        Schema::Choice { values } => match values.first() {
            Some(v2_studio_format::Choice::Int(_)) => {
                Value::from(text.parse::<i64>().map_err(|_| "one of the list")?)
            }
            _ => Value::String(text.to_string()),
        },
        Schema::Nullable { of } if text == "null" => {
            let _ = of;
            Value::Null
        }
        Schema::Nullable { of } => typed(of, text)?,
        Schema::List { .. } | Schema::Object { .. } | Schema::Union { .. } | Schema::Unknown => {
            serde_json::from_str(text).map_err(|_| "valid JSON")?
        }
    })
}

/// Empty fields are left out. An error names the field and what it needs.
pub fn build(route: &Route, values: &BTreeMap<String, String>) -> Result<Request, String> {
    let filled = |name: &str| {
        values
            .get(name)
            .map(String::as_str)
            .filter(|text| !text.is_empty())
    };
    let need = |name: &str| format!("{name} is required");
    let mut path = route.path.clone();
    let mut query = Vec::new();
    let mut body = None;
    for param in &route.input {
        match param.place {
            In::Path => {
                let value =
                    filled(&format!("path.{}", param.name)).ok_or_else(|| need(&param.name))?;
                // `.` and `..` would name another route.
                if value == "." || value == ".." {
                    return Err(format!("{} cannot be {value}", param.name));
                }
                path = path.replace(&format!("{{{}}}", param.name), &encode(value));
            }
            In::Query => match filled(&format!("query.{}", param.name)) {
                Some(value) => query.push(format!("{}={}", encode(&param.name), encode(value))),
                None if param.required => return Err(need(&param.name)),
                None => {}
            },
            In::Body => match body_fields(&param.schema) {
                Some(fields) => {
                    let mut object = Map::new();
                    for field in fields {
                        match filled(&format!("body.{}", field.name)) {
                            Some(text) => {
                                let value = typed(&field.schema, text)
                                    .map_err(|wants| format!("{} must be {wants}", field.name))?;
                                object.insert(field.name.clone(), value);
                            }
                            None if field.required => return Err(need(&field.name)),
                            None => {}
                        }
                    }
                    body = Some(Value::Object(object));
                }
                None => match filled("body") {
                    Some(text) => {
                        let value = typed(&param.schema, text)
                            .map_err(|wants| format!("the body must be {wants}"))?;
                        body = Some(value);
                    }
                    None if param.required => return Err(need("body")),
                    None => {}
                },
            },
            In::Header | In::Cookie | In::Unknown => {}
        }
    }
    if !query.is_empty() {
        path = format!("{path}?{}", query.join("&"));
    }
    Ok(Request {
        method: route.method.clone(),
        path,
        body: body.map_or_else(Vec::new, |value| value.to_string().into_bytes()),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{build, encode};
    use crate::features::sample;

    #[test]
    fn fields_become_a_typed_body() {
        let explain = sample::explain();
        let mut values = BTreeMap::from([("body.item".to_string(), "7".to_string())]);
        values.insert("body.qty".into(), "12".into());
        let request = build(&explain.routes[0], &values).expect("request");
        let body: serde_json::Value = serde_json::from_slice(&request.body).expect("json");
        assert_eq!(body, serde_json::json!({"item": "7", "qty": 12}));
        values.insert("body.qty".into(), "many".into());
        assert_eq!(
            build(&explain.routes[0], &values).unwrap_err(),
            "qty must be a whole number"
        );
        assert_eq!(
            build(&explain.routes[0], &BTreeMap::new()).unwrap_err(),
            "item is required"
        );
    }

    #[test]
    fn a_value_stays_one_part_of_the_path() {
        assert_eq!(encode("../a?b"), "..%2Fa%3Fb");
    }
}
