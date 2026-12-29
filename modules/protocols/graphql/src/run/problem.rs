//! Errors as GraphQL says them. A refusal ends the request before any route; a
//! problem belongs to one field of the answer.

use std::collections::HashMap;

use serde_json::value::RawValue;

use crate::lang::Refusal;
use crate::plan::quoted;

/// A request that runs nothing.
pub(crate) struct Refused {
    pub status: u16,
    pub code: &'static str,
    pub message: String,
}

impl Refused {
    pub(crate) fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        Self { status, code, message: message.into() }
    }

    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Self::new(400, "E_VALIDATION", message)
    }

    pub(crate) fn body(&self) -> Vec<u8> {
        format!(r#"{{"errors":{}}}"#, self.errors()).into_bytes()
    }

    /// The list of errors, as the `payload` of an `error` message.
    pub(crate) fn errors(&self) -> String {
        format!(r#"[{{"message":{},"extensions":{{"code":"{}"}}}}]"#, quoted(&self.message), self.code)
    }
}

impl From<Refusal> for Refused {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::Invalid(message) => Self::invalid(message),
            Refusal::TooLarge(message) => Self::new(400, "E_TOO_LARGE", message),
        }
    }
}

/// Why a field has no value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Problem {
    pub code: String,
    pub message: String,
    /// The `fields` of a refusal of the route, as it wrote them.
    pub fields: Option<String>,
}

impl Problem {
    pub(crate) fn new(code: &str, message: &str) -> Self {
        Self { code: code.into(), message: message.into(), fields: None }
    }

    /// The list of errors of one field that could not be opened or went on to fail.
    pub(crate) fn errors(&self, key: &str) -> String {
        let fields = self.fields.as_ref().map_or_else(String::new, |fields| format!(r#","fields":{fields}"#));
        format!(
            r#"[{{"message":{},"path":[{}],"extensions":{{"code":{}{fields}}}}}]"#,
            quoted(&self.message),
            quoted(key),
            quoted(&self.code),
        )
    }

    pub(crate) fn internal() -> Self {
        Self::new("E_INTERNAL", "internal error")
    }
}

/// The class of a status, and what may be said without the words of the route.
fn class(status: i64) -> (&'static str, &'static str) {
    match status {
        400 => ("E_BAD_REQUEST", "the request cannot be read"),
        422 => ("E_VALIDATION", "the request is not valid"),
        401 => ("E_UNAUTHORIZED", "send one valid bearer token"),
        402 => ("E_PAYMENT_REQUIRED", "this field has to be paid"),
        403 => ("E_FORBIDDEN", "not permitted"),
        404 => ("E_NOT_FOUND", "not found"),
        409 => ("E_CONFLICT", "the request clashes with the current state"),
        413 => ("E_TOO_LARGE", "too large"),
        429 => ("E_RATE_LIMIT", "too many requests, try again later"),
        503 => ("E_OVERLOAD", "the server is busy, try again"),
        504 => ("E_DEADLINE", "the answer took too long"),
        _ => ("E_INTERNAL", "internal error"),
    }
}

fn members(json: &[u8]) -> Option<HashMap<String, Box<RawValue>>> {
    serde_json::from_slice(json).ok()
}

fn text(members: &HashMap<String, Box<RawValue>>, name: &str) -> Option<String> {
    serde_json::from_str(members.get(name)?.get()).ok()
}

fn is_code(code: &str) -> bool {
    code.starts_with("E_") && code.len() <= 64 && code.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

/// The refusal of a route. Its answer is already what a client of the route would
/// see, so its code, message and fields are passed on. A body of another form
/// gives only the class of the status.
pub(crate) fn of_route(status: i64, body: &[u8]) -> Problem {
    let (code, message) = class(status);
    let mut problem = Problem::new(code, message);
    let Some(top) = members(body) else { return problem };
    // `{"error":{code,message,fields}}`, or problem details `{code,detail,fields}`.
    let (inner, said) = match top.get("error").and_then(|one| members(one.get().as_bytes())) {
        Some(inner) => (inner, "message"),
        None => (top, "detail"),
    };
    let (Some(code), Some(message)) = (text(&inner, "code").filter(|code| is_code(code)), text(&inner, said)) else {
        return problem;
    };
    problem.code = code;
    problem.message = message;
    problem.fields = inner.get("fields").map(|fields| fields.get().to_owned());
    problem
}
