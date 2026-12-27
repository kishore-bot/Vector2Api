//! Reading one answer: is it a finding, and of which kind.

use serde_json::Value;

/// How deep an answer is compared with its type.
const MAX_DEPTH: usize = 32;
/// The limits that the engine gives to a `str` and a `list` without one. They
/// are for what comes in, and the developer did not declare them for an answer.
const DEFAULT_CHARS: u64 = 4096;
const DEFAULT_ITEMS: u64 = 1000;

/// What is wrong with a route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// The status and the error code.
    ServerError(i64, String),
    NoAnswer,
    Crash,
    /// Where the answer leaves its declared type.
    WrongType(String),
    /// A 2xx without a caller on a route that is not public.
    Open(i64),
}

impl Kind {
    /// One finding is kept for each route and each of these words.
    #[must_use]
    pub fn word(&self) -> &'static str {
        match self {
            Self::ServerError(..) => "server error",
            Self::NoAnswer => "no answer in time",
            Self::Crash => "crash",
            Self::WrongType(_) => "answer does not fit its type",
            Self::Open(_) => "open without a caller",
        }
    }

    #[must_use]
    pub fn detail(&self) -> String {
        match self {
            Self::ServerError(status, code) => format!("server error: status {status} {code}"),
            Self::NoAnswer => "no answer in time".to_owned(),
            Self::Crash => "crash: the process of the app ended".to_owned(),
            Self::WrongType(place) => format!("answer does not fit its type: {place}"),
            Self::Open(status) => format!("open without a caller: status {status} on a route that is not public"),
        }
    }
}

/// The error code of a refusal in either error form of an app.
fn code(body: &str) -> String {
    let Ok(body) = serde_json::from_str::<Value>(body) else { return String::new() };
    let found = body.get("error").unwrap_or(&body);
    found["code"].as_str().unwrap_or_default().chars().take(64).collect()
}

/// An answer of a call with a caller. A 4xx is right.
#[must_use]
pub fn answer(status: i64, body: &str, output: Option<&Value>) -> Option<Kind> {
    match status {
        // The engine ended the wait at `request_deadline`.
        504 if code(body) == "E_DEADLINE" => Some(Kind::NoAnswer),
        500.. => Some(Kind::ServerError(status, code(body))),
        200..300 => {
            let schema = output?;
            if status == 204 || (body.is_empty() && schema["type"] == "null") {
                return None;
            }
            let Ok(value) = serde_json::from_str::<Value>(body) else {
                return Some(Kind::WrongType("the body is not JSON".to_owned()));
            };
            misfit(&value, schema, "answer", 0).map(Kind::WrongType)
        }
        _ => None,
    }
}

/// The first place where `value` leaves `schema`, in the words of the engine's
/// own JSON Schema (`engine/schema/src/json_schema.rs`).
fn misfit(value: &Value, schema: &Value, place: &str, depth: usize) -> Option<String> {
    if depth > MAX_DEPTH {
        return None;
    }
    let wrong = |what: &str| Some(format!("{place} {what}"));
    if let Some(choices) = schema["anyOf"].as_array() {
        let fits = choices.iter().any(|one| misfit(value, one, place, depth + 1).is_none());
        return if fits { None } else { wrong("is none of its types") };
    }
    if let Some(choices) = schema["enum"].as_array() {
        return if choices.contains(value) { None } else { wrong("is not one of its values") };
    }
    let outside = |size: f64, low: &str, high: &str| {
        schema[low].as_f64().is_some_and(|low| size < low) || schema[high].as_f64().is_some_and(|high| size > high)
    };
    match (schema["type"].as_str()?, value) {
        ("null", Value::Null) | ("boolean", Value::Bool(_)) => None,
        ("integer", Value::Number(number)) if number.is_i64() || number.is_u64() => {
            if outside(number.as_f64()?, "minimum", "maximum") { wrong("is outside its limits") } else { None }
        }
        ("number", Value::Number(number)) => {
            if outside(number.as_f64()?, "minimum", "maximum") { wrong("is outside its limits") } else { None }
        }
        ("string", Value::String(text)) => {
            // The limit of bytes counts the text of their base64url, not characters.
            let chars = text.chars().count() as f64;
            let long = schema["maxLength"].as_u64() != Some(DEFAULT_CHARS) && outside(chars, "", "maxLength");
            if long || outside(chars, "minLength", "") { wrong("has a wrong length") } else { None }
        }
        ("array", Value::Array(items)) => {
            let size = items.len() as f64;
            let long = schema["maxItems"].as_u64() != Some(DEFAULT_ITEMS) && outside(size, "", "maxItems");
            if long || outside(size, "minItems", "") {
                return wrong("has a wrong number of items");
            }
            items.iter().enumerate().find_map(|(at, item)| {
                let schema = schema["prefixItems"].get(at).unwrap_or(&schema["items"]);
                misfit(item, schema, &format!("{place}[{at}]"), depth + 1)
            })
        }
        ("object", Value::Object(members)) => {
            let fields = &schema["properties"];
            for name in schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                if !members.contains_key(name) {
                    return Some(format!("{place}.{name} is missing"));
                }
            }
            members.iter().find_map(|(name, member)| match fields.get(name) {
                Some(field) => misfit(member, field, &format!("{place}.{name}"), depth + 1),
                None if fields.is_object() && schema["additionalProperties"] == false => {
                    Some(format!("{place}.{name} is not a field of the type"))
                }
                None => None,
            })
        }
        (kind, _) => wrong(&format!("is not of the type {kind}")),
    }
}
