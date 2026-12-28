//! Every error the engine itself can answer with, and the one JSON shape all
//! errors share:
//!
//! `{"error":{"code":"E_NOT_FOUND","message":"..."}}`
//!
//! A request that does not fit also has `fields`, a list of
//! `{"in":"body","field":"items[2].price","rule":"min","limit":1,
//! "message":"must be at least 1"}`. 422 says that the request was read and
//! breaks a rule, 400 that it could not be read.

use std::hash::{BuildHasher, RandomState};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use http::StatusCode;
use http::header::{CONTENT_LENGTH, CONTENT_TYPE, RETRY_AFTER, WWW_AUTHENTICATE};
use http::{HeaderName, HeaderValue};

use v2_schema::{Problem, json};

use crate::Response;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The request cannot be read: a broken head, body or JSON.
    BadRequest,
    /// The request was read, and a value in it breaks a rule.
    Invalid,
    UnknownCaller,
    Forbidden,
    NotFound,
    /// The request clashes with the current state, such as a value that is
    /// taken already. See `refusal` for a message of the application.
    Conflict,
    WrongMethod,
    /// The request did not arrive in time.
    SlowRequest,
    BodyTooLarge,
    NotJson,
    Internal,
    /// The tenant sends too much. See `too_many`.
    TooMany,
    Busy,
    Deadline,
    /// All database connections were in use for too long.
    PoolTimeout,
    DatabaseDown,
    /// The roles of the callers could not be read for too long.
    RolesUnknown,
    /// Who sends the token cannot be judged now.
    CallerUnchecked,
}

impl Error {
    /// Status, code and message. The only table of its kind.
    fn parts(self) -> (StatusCode, &'static str, &'static str) {
        use StatusCode as S;
        match self {
            Self::BadRequest => (S::BAD_REQUEST, "E_BAD_REQUEST", "the request cannot be read"),
            Self::Invalid => (
                S::UNPROCESSABLE_ENTITY,
                "E_VALIDATION",
                "the request is not valid",
            ),
            Self::UnknownCaller => (
                S::UNAUTHORIZED,
                "E_UNAUTHORIZED",
                "send one valid bearer token",
            ),
            Self::Forbidden => (
                S::FORBIDDEN,
                "E_FORBIDDEN",
                "request the permission required for this operation",
            ),
            Self::NotFound => (S::NOT_FOUND, "E_NOT_FOUND", "nothing is served here"),
            Self::Conflict => (
                S::CONFLICT,
                "E_CONFLICT",
                "the request clashes with the current state",
            ),
            Self::WrongMethod => (
                S::METHOD_NOT_ALLOWED,
                "E_METHOD",
                "this path does not support the method",
            ),
            Self::SlowRequest => (
                S::REQUEST_TIMEOUT,
                "E_TIMEOUT",
                "the request took too long to arrive",
            ),
            Self::BodyTooLarge => (S::PAYLOAD_TOO_LARGE, "E_TOO_LARGE", "the body is too large"),
            Self::NotJson => (
                S::UNSUPPORTED_MEDIA_TYPE,
                "E_MEDIA_TYPE",
                "send the body as content-type application/json",
            ),
            Self::Internal => (S::INTERNAL_SERVER_ERROR, "E_INTERNAL", "internal error"),
            Self::TooMany => (
                S::TOO_MANY_REQUESTS,
                "E_RATE_LIMIT",
                "too many requests, try again later",
            ),
            Self::Busy => (
                S::SERVICE_UNAVAILABLE,
                "E_OVERLOAD",
                "the server is busy, try again",
            ),
            Self::Deadline => (S::GATEWAY_TIMEOUT, "E_DEADLINE", "the answer took too long"),
            Self::PoolTimeout => (
                S::SERVICE_UNAVAILABLE,
                "E_POOL_TIMEOUT",
                "the database is busy, try again",
            ),
            Self::DatabaseDown => (
                S::SERVICE_UNAVAILABLE,
                "E_DATABASE_DOWN",
                "the database cannot be reached, try again",
            ),
            Self::CallerUnchecked => (
                S::SERVICE_UNAVAILABLE,
                "E_UNAVAILABLE",
                "the caller cannot be checked now, try again",
            ),
            Self::RolesUnknown => (
                S::SERVICE_UNAVAILABLE,
                "E_ROLES_UNKNOWN",
                "the roles cannot be read now, try again",
            ),
        }
    }
}

impl From<Error> for Response {
    fn from(error: Error) -> Self {
        let (status, code, message) = error.parts();
        error_response(status, code, message, &[])
    }
}

/// The answer to a tenant that has to wait.
pub fn too_many(wait: Duration) -> Response {
    // Whole seconds, rounded up, so that the next try has a chance.
    let seconds = wait.as_secs() + u64::from(wait.subsec_nanos() > 0);
    Response::from(Error::TooMany).header(RETRY_AFTER, seconds.max(1).into())
}

/// The answer to a caller whose login is too old for this route (step-up,
/// RFC 9470). The client logs in again and repeats the request.
pub fn login_too_old(max_age: u32) -> Response {
    let message = format!("insufficient_user_authentication: log in again, this needs a login of the last {max_age} seconds");
    let challenge = format!(
        "Bearer error=\"insufficient_user_authentication\", \
         error_description=\"More recent authentication is required\", max_age=\"{max_age}\""
    );
    let mut response = refusal(Error::UnknownCaller, &message);
    response.headers.retain(|(name, _)| *name != WWW_AUTHENTICATE);
    match HeaderValue::from_str(&challenge) {
        Ok(value) => response.header(WWW_AUTHENTICATE, value),
        Err(_) => response,
    }
}

/// The answer to a request that does not fit.
pub fn invalid(problems: &[Problem]) -> Response {
    let error = match problems.iter().any(Problem::unreadable) {
        true => Error::BadRequest,
        false => Error::Invalid,
    };
    let (status, code, message) = error.parts();
    error_response(status, code, message, problems)
}

/// The status and code of `error` with another message, as Python sends a
/// `VectorError`: `refusal(Error::NotFound, "there is no such Order")`.
pub fn refusal(error: Error, message: &str) -> Response {
    let (status, code, _) = error.parts();
    error_response(status, code, message, &[])
}

/// An error that the application raised.
pub fn error_response(
    status: StatusCode,
    code: &str,
    message: &str,
    problems: &[Problem],
) -> Response {
    detailed_response(status, code, message, problems, None)
}

/// The header that ties a 500 to its line in the log.
pub const REQUEST_ID: HeaderName = HeaderName::from_static("x-request-id");

/// The answer to a fault of the app, with an id of its own for the log line.
pub fn fault_response() -> (String, Response) {
    static SEED: LazyLock<RandomState> = LazyLock::new(RandomState::new);
    static MADE: AtomicU64 = AtomicU64::new(0);
    let id = format!("{:016x}", SEED.hash_one(MADE.fetch_add(1, Ordering::Relaxed)));
    let mut response = Response::from(Error::Internal);
    if let Ok(value) = HeaderValue::from_str(&id) {
        response = response.header(REQUEST_ID, value);
    }
    (id, response)
}

/// [`error_response`] with the object `details`, which is JSON already. A 503 says
/// when to come back, so that clients pause instead of asking again at once.
pub fn detailed_response(
    status: StatusCode,
    code: &str,
    message: &str,
    problems: &[Problem],
    details: Option<&[u8]>,
) -> Response {
    let mut out = b"{\"error\":{\"code\":".to_vec();
    json::write_str(&mut out, code);
    out.extend_from_slice(b",\"message\":");
    json::write_str(&mut out, message);
    for (i, problem) in problems.iter().enumerate() {
        out.extend_from_slice(if i == 0 { b",\"fields\":[" } else { b"," });
        out.extend_from_slice(b"{\"in\":");
        json::write_str(&mut out, problem.place.name());
        out.extend_from_slice(b",\"field\":");
        json::write_str(&mut out, &problem.field);
        out.extend_from_slice(b",\"rule\":");
        json::write_str(&mut out, &problem.rule);
        if let Some(limit) = &problem.limit {
            out.extend_from_slice(b",\"limit\":");
            out.extend_from_slice(limit.as_bytes());
        }
        out.extend_from_slice(b",\"message\":");
        json::write_str(&mut out, &problem.message);
        out.push(b'}');
    }
    if !problems.is_empty() {
        out.push(b']');
    }
    if let Some(details) = details {
        out.extend_from_slice(b",\"details\":");
        out.extend_from_slice(details);
    }
    out.extend_from_slice(b"}}");
    let response = Response::empty(status)
        .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
        .body(out);
    match status {
        StatusCode::SERVICE_UNAVAILABLE => response.header(RETRY_AFTER, HeaderValue::from_static("1")),
        // RFC 9110, 15.5.2: every 401 says how to sign in, also one of a handler.
        StatusCode::UNAUTHORIZED => response.header(WWW_AUTHENTICATE, HeaderValue::from_static("Bearer")),
        _ => response,
    }
}

/// Format a Vector HTTP error as RFC 9457 problem details at the HTTP boundary.
pub fn problem_details(mut response: Response) -> Response {
    if !(response.status.is_client_error() || response.status.is_server_error())
        || response.parts.is_some()
    {
        return response;
    }
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&response.body) else {
        return response;
    };
    let Some(error) = value.get("error") else {
        return response;
    };
    let (Some(code), Some(detail)) = (
        error.get("code").and_then(serde_json::Value::as_str),
        error.get("message").and_then(serde_json::Value::as_str),
    ) else {
        return response;
    };
    let status = response.status;
    let mut problem = serde_json::json!({
        "type": "about:blank",
        "title": status.canonical_reason().unwrap_or("HTTP error"),
        "status": status.as_u16(),
        "detail": detail,
        "code": code,
    });
    for extra in ["fields", "details"] {
        if let Some(found) = error.get(extra) {
            problem[extra] = found.clone();
        }
    }
    if let Ok(body) = serde_json::to_vec(&problem) {
        response.body = body.into();
        response
            .headers
            .retain(|(name, _)| *name != CONTENT_TYPE && *name != CONTENT_LENGTH);
        response.headers.push((
            CONTENT_TYPE,
            HeaderValue::from_static("application/problem+json"),
        ));
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_503_says_once_when_to_come_back() {
        let all = || {
            let own = error_response(StatusCode::SERVICE_UNAVAILABLE, "E_UNAVAILABLE", "try again", &[]);
            [own, Error::Busy.into(), Error::CallerUnchecked.into(), Error::RolesUnknown.into()]
        };
        for response in all().into_iter().chain(all().map(problem_details)) {
            let found = response.headers.iter().filter(|(name, _)| *name == RETRY_AFTER);
            assert_eq!(found.map(|(_, value)| value.as_bytes()).collect::<Vec<_>>(), [b"1"]);
        }
        let other = Response::from(Error::Conflict);
        assert!(other.headers.iter().all(|(name, _)| *name != RETRY_AFTER));
    }

    #[test]
    fn problem_details_preserve_auth_headers_and_status() {
        let reply = problem_details(Error::UnknownCaller.into());
        let problem: serde_json::Value = serde_json::from_slice(&reply.body).unwrap();
        assert_eq!(problem["type"], "about:blank");
        assert_eq!(problem["status"], 401);
        assert_eq!(problem["title"], "Unauthorized");
        assert_eq!(problem["code"], "E_UNAUTHORIZED");
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
        assert!(
            reply
                .headers
                .contains(&(WWW_AUTHENTICATE, HeaderValue::from_static("Bearer")))
        );
        assert!(reply.headers.contains(&(
            CONTENT_TYPE,
            HeaderValue::from_static("application/problem+json")
        )));
    }
}
