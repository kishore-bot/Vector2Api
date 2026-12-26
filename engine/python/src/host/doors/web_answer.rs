//! Turns what a module answers to a web path into the response of the engine. A
//! module answers bytes (200, JSON), or `[status, [[name, value]...], body]`. Every
//! header and status the module gives is checked here; a wrong one is a 500 and a log line.

use bytes::Bytes;
use http::header::CONTENT_TYPE;
use http::{HeaderName, HeaderValue, StatusCode};
use v2_abi::{Answer, Value, shape};
use v2_core::error::error_response;
use v2_core::{Error, Response};
use v2_loader::{CallError, write_log};

use crate::host::direct::refusal;

/// Headers that a module may not set: the engine frames the answer itself.
const FRAMING: [&str; 4] = ["connection", "transfer-encoding", "content-length", "strict-transport-security"];

/// The response for the result of a call to a service of a module.
pub(super) fn response_of(result: Result<Answer, CallError>) -> Response {
    let answer = match result {
        Ok(answer) => answer,
        Err(error) => return refusal(&error),
    };
    match answer.shape {
        shape::BYTES => Response::empty(StatusCode::OK)
            .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
            .body(Bytes::from_owner(answer)),
        shape::CELL => cell_response(answer.cell()),
        _ => broken("answered nothing"),
    }
}

/// Reads `[status, [[name, value]...], body]`.
fn cell_response(value: Value<'_>) -> Response {
    let Value::List(items) = value else {
        return broken("answered a value that is not a list");
    };
    let [status, headers, body] = items else {
        return broken("answered a list that is not [status, headers, body]");
    };
    let Value::Int(status) = status.get() else {
        return broken("answered a status that is not a number");
    };
    let status = match u16::try_from(status).ok().and_then(|code| StatusCode::from_u16(code).ok()) {
        Some(status) if (200..=599).contains(&status.as_u16()) => status,
        _ => return broken("answered a status outside 200 to 599"),
    };
    let mut response = Response::empty(status);
    let Value::List(pairs) = headers.get() else {
        return broken("answered headers that are not a list");
    };
    for pair in pairs {
        let Value::List([name, value]) = pair.get() else {
            return broken("answered a header that is not [name, value]");
        };
        let (Value::Text(name), Value::Text(value)) = (name.get(), value.get()) else {
            return broken("answered a header with a value that is not text");
        };
        if FRAMING.contains(&name.to_ascii_lowercase().as_str()) {
            return broken("answered a framing header, which the engine sets itself");
        }
        let (Ok(name), Ok(value)) = (HeaderName::from_bytes(name.as_bytes()), HeaderValue::from_str(value)) else {
            return broken("answered a header that is not valid");
        };
        response.headers.push((name, value));
    }
    match body.get() {
        Value::Null => {}
        Value::Bytes(bytes) => {
            if matches!(status.as_u16(), 204 | 304) && !bytes.is_empty() {
                return broken("answered a body with a status that has none");
            }
            response.body = Bytes::copy_from_slice(bytes);
        }
        _ => return broken("answered a body that is not bytes, nothing, or a stream"),
    }
    response
}

/// A module's wrong answer: the log gets the reason, the client gets a plain 500.
fn broken(reason: &str) -> Response {
    write_log(v2_abi::level::ERROR, &format!("a module route {reason}; the request was failed"));
    Error::Internal.into()
}

/// A refusal of the size of a body, in the words of the engine.
pub(super) fn too_large() -> Response {
    error_response(StatusCode::PAYLOAD_TOO_LARGE, "E_VALIDATION", "the body is larger than this route takes", &[])
}
