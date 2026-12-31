//! Turns what a module answers to a web path into the response of the engine. A
//! module answers bytes (200, JSON), or `[status, [[name, value]...], body]`,
//! where the body is bytes, nothing, or a flow of bytes (`web_body`). Every
//! header and status the module gives is checked here; a wrong one is a 500 and a log line.

use bytes::Bytes;
use http::header::{CACHE_CONTROL, CONTENT_TYPE, SET_COOKIE, WWW_AUTHENTICATE};
use http::{HeaderName, HeaderValue, StatusCode};
use v2_abi::{Answer, Cell, Value, shape};
use v2_core::error::fault_response;
use v2_core::{Parts, Response};
use v2_loader::{CallError, write_log};
use v2_security::check_set_cookie;

use crate::host::direct::refusal;

/// Headers that a module may not set: the engine frames the answer itself. A
/// `content-length` of an answer to HEAD is the one exception.
const FRAMING: [&str; 4] = ["connection", "transfer-encoding", "content-length", "strict-transport-security"];

/// The response for the answer of a service of a module. A body that is a flow
/// is left empty here: the caller reads it from the answer.
pub(super) fn response_of(answer: Answer, sets_cookies: bool, head_only: bool) -> Response {
    match answer.shape() {
        shape::BYTES => Response::empty(StatusCode::OK)
            .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
            .body(Bytes::from_owner(answer)),
        shape::CELL => cell_response(answer.cell(), sets_cookies, head_only).unwrap_or_else(|wrong| wrong),
        _ => broken("answered nothing"),
    }
}

/// The answer of a route with `trailers = true` that is no flow: also
/// `[status, headers, BYTES body, trailers]`, for a body that is complete. It is
/// sent at once, so it takes no place of `max_live`.
pub(super) fn trailed(answer: Answer) -> Response {
    if answer.shape() == shape::CELL
        && let Value::List([status, headers, body, end]) = answer.cell()
    {
        return whole([*status, *headers, *body], end.get()).unwrap_or_else(|wrong| wrong);
    }
    response_of(answer, false, false)
}

fn whole(head: [Cell<'_>; 3], end: Value<'_>) -> Result<Response, Response> {
    let mut response = cell_response(Value::List(&head), false, false)?;
    // The same names are refused as in the head of the answer.
    let trailers = headers_of(end)?.into_iter().collect();
    let body = std::mem::take(&mut response.body);
    Ok(response.parts(Parts::whole(body, trailers)))
}

/// The status and the headers of an answer that is a list. `Err`: the answer is
/// wrong, and this is the 500 for it.
pub(super) fn head_of(answer: &Answer, sets_cookies: bool, head_only: bool) -> Result<Response, Response> {
    cell_response(answer.cell(), sets_cookies, head_only)
}

/// Reads `[status, [[name, value]...], body]`. With `head_only`, the request is a
/// HEAD: the module may state the length of the body that is not sent.
fn cell_response(value: Value<'_>, sets_cookies: bool, head_only: bool) -> Result<Response, Response> {
    let Value::List(items) = value else {
        return Err(broken("answered a value that is not a list"));
    };
    let [status, headers, body] = items else {
        return Err(broken("answered a list that is not [status, headers, body]"));
    };
    let Value::Int(status) = status.get() else {
        return Err(broken("answered a status that is not a number"));
    };
    let status = match u16::try_from(status).ok().and_then(|code| StatusCode::from_u16(code).ok()) {
        Some(status) if (200..=599).contains(&status.as_u16()) => status,
        _ => return Err(broken("answered a status outside 200 to 599")),
    };
    let mut response = Response::empty(status);
    response.headers = read_headers(headers.get(), sets_cookies, head_only)?;
    // An answer that sets a cookie is for one browser: no cache may keep it.
    if response.headers.iter().any(|(name, _)| name == SET_COOKIE) {
        response.headers.retain(|(name, _)| name != CACHE_CONTROL);
        response.headers.push((CACHE_CONTROL, HeaderValue::from_static("no-store")));
    }
    // As every 401 of the engine: it says how to sign in.
    if status == StatusCode::UNAUTHORIZED && !response.headers.iter().any(|(name, _)| name == WWW_AUTHENTICATE) {
        response.headers.push((WWW_AUTHENTICATE, HeaderValue::from_static("Bearer")));
    }
    match body.get() {
        Value::Null => {}
        Value::List(_) if is_flow(body.get()) => {
            if matches!(status.as_u16(), 204 | 304) {
                return Err(broken("answered a body with a status that has none"));
            }
        }
        Value::Bytes(bytes) => {
            if matches!(status.as_u16(), 204 | 304) && !bytes.is_empty() {
                return Err(broken("answered a body with a status that has none"));
            }
            response.body = Bytes::copy_from_slice(bytes);
        }
        _ => return Err(broken("answered a body that is not bytes, nothing, or a flow")),
    }
    Ok(response)
}

/// The headers of a list `[[name, value]...]` that sets no cookie.
pub(super) fn headers_of(headers: Value<'_>) -> Result<Vec<(HeaderName, HeaderValue)>, Response> {
    read_headers(headers, false, false)
}

fn read_headers(
    headers: Value<'_>,
    sets_cookies: bool,
    head_only: bool,
) -> Result<Vec<(HeaderName, HeaderValue)>, Response> {
    let mut found = Vec::new();
    let Value::List(pairs) = headers else {
        return Err(broken("answered headers that are not a list"));
    };
    for pair in pairs {
        let Value::List([name, value]) = pair.get() else {
            return Err(broken("answered a header that is not [name, value]"));
        };
        let (Value::Text(name), Value::Text(value)) = (name.get(), value.get()) else {
            return Err(broken("answered a header with a value that is not text"));
        };
        let lower = name.to_ascii_lowercase();
        let length = head_only && lower == "content-length" && !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit());
        if FRAMING.contains(&lower.as_str()) && !length {
            return Err(broken("answered a framing header, which the engine sets itself"));
        }
        let (Ok(name), Ok(value)) = (HeaderName::from_bytes(name.as_bytes()), HeaderValue::from_str(value)) else {
            return Err(broken("answered a header that is not valid"));
        };
        if name == SET_COOKIE {
            if !sets_cookies {
                return Err(broken("set a cookie, but its route has no cookies and not sets_cookies = true"));
            }
            // The reason names no value of a cookie.
            if let Err(reason) = check_set_cookie(value.to_str().unwrap_or_default()) {
                return Err(broken(&format!("answered {reason}")));
            }
        }
        found.push((name, value));
    }
    Ok(found)
}

/// `["flow", number]` or `["given", number]`, as the contract names a flow.
fn is_flow(value: Value<'_>) -> bool {
    let Value::List([tag, number]) = value else {
        return false;
    };
    matches!(tag.get(), Value::Text(v2_abi::FLOW_TAG | v2_abi::GIVEN_TAG)) && matches!(number.get(), Value::Int(_))
}

/// The refusal of a call that failed.
pub(super) fn failed(error: &CallError) -> Response {
    refusal(error)
}

/// A module's wrong answer: the log gets the reason, the client gets a plain 500.
fn broken(reason: &str) -> Response {
    let (id, response) = fault_response();
    let said = format!("a module route {reason}; the request was failed, request {id}");
    write_log(v2_abi::level::ERROR, &said);
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answered(headers: &[[&str; 2]], sets_cookies: bool) -> Response {
        let pairs: Vec<[Cell<'_>; 2]> = headers
            .iter()
            .map(|[name, value]| [Cell::text(name).unwrap(), Cell::text(value).unwrap()])
            .collect();
        let rows: Vec<Cell<'_>> = pairs.iter().map(|pair| Cell::list(pair).unwrap()).collect();
        let items = [Cell::int(200), Cell::list(&rows).unwrap(), Cell::NULL];
        cell_response(Cell::list(&items).unwrap().get(), sets_cookies, false).unwrap_or_else(|wrong| wrong)
    }

    #[test]
    fn a_body_may_be_a_flow_and_only_with_a_status_that_has_one() {
        let tag = [Cell::text(v2_abi::FLOW_TAG).unwrap(), Cell::int(7)];
        for (status, good) in [(200, true), (503, true), (204, false)] {
            let items = [Cell::int(status), Cell::list(&[]).unwrap(), Cell::list(&tag).unwrap()];
            assert_eq!(cell_response(Cell::list(&items).unwrap().get(), false, false).is_ok(), good, "{status}");
        }
    }

    #[test]
    fn a_complete_body_with_trailers_stays_not_open() {
        let status = [Cell::text("grpc-status").unwrap(), Cell::text("0").unwrap()];
        let framing = [Cell::text("transfer-encoding").unwrap(), Cell::text("chunked").unwrap()];
        for (pair, good) in [(status, true), (framing, false)] {
            let rows = [Cell::list(&pair).unwrap()];
            let head = [Cell::int(200), Cell::list(&[]).unwrap(), Cell::bytes(b"ab").unwrap()];
            let found = whole(head, Cell::list(&rows).unwrap().get());
            assert_eq!(found.is_ok_and(|one| !one.stays_open() && one.parts.is_some()), good);
        }
    }

    #[test]
    fn only_a_head_answer_states_a_length() {
        let header = [Cell::text("Content-Length").unwrap(), Cell::text("12").unwrap()];
        let rows = [Cell::list(&header).unwrap()];
        for head_only in [true, false] {
            let items = [Cell::int(200), Cell::list(&rows).unwrap(), Cell::NULL];
            let found = cell_response(Cell::list(&items).unwrap().get(), false, head_only);
            assert_eq!(found.is_ok(), head_only);
        }
    }

    #[test]
    fn a_cookie_needs_a_route_that_may_and_the_answer_is_not_stored() {
        let cookie = ["Set-Cookie", "__Host-a=b; Secure; HttpOnly; Path=/; SameSite=Lax"];
        let cached = ["cache-control", "public, max-age=60"];
        assert_eq!(answered(&[cookie], false).status, StatusCode::INTERNAL_SERVER_ERROR);
        let plain = ["set-cookie", "a=b"];
        assert_eq!(answered(&[plain], true).status, StatusCode::INTERNAL_SERVER_ERROR);
        let response = answered(&[cached, cookie], true);
        assert_eq!(response.status, StatusCode::OK);
        let caching: Vec<_> = response.headers.iter().filter(|(name, _)| name == CACHE_CONTROL).collect();
        assert_eq!(caching.len(), 1);
        assert_eq!(caching[0].1, "no-store");
    }
}
