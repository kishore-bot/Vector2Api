//! The token of a browser. `new WebSocket(address, protocols)` can set no header,
//! so a page gives its token among the protocols: `["vector2", "bearer.TOKEN"]`.
//! It becomes the `Authorization` header before anything else looks at the request,
//! so every check is that of a normal route, and nobody after this sees it as a
//! protocol. It is never read from the address, which ends up in logs.

use http::header::{AUTHORIZATION, SEC_WEBSOCKET_PROTOCOL};
use http::{HeaderMap, HeaderValue};

/// What the engine answers to a page that offers no other known protocol. A
/// browser drops a connection whose answer names none of its protocols.
const OWN: &str = "vector2";
const TOKEN: &str = "bearer.";

/// More than one token, or one without [`OWN`] or another protocol beside it.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Wrong;

/// Moves the token into `Authorization`. An `Authorization` header that is there
/// wins. Gives [`OWN`] when the client offers it, for the answer.
pub(super) fn take(headers: &mut HeaderMap) -> Result<Option<&'static str>, Wrong> {
    if !headers.contains_key(SEC_WEBSOCKET_PROTOCOL) {
        return Ok(None);
    }
    let (mut token, mut own, mut rest) = (None, None, Vec::new());
    for value in headers.get_all(SEC_WEBSOCKET_PROTOCOL) {
        for offered in value.to_str().map_err(|_| Wrong)?.split(',').map(str::trim) {
            if let Some(found) = offered.strip_prefix(TOKEN) {
                if token.replace(found.to_owned()).is_some() {
                    return Err(Wrong);
                }
            } else if offered == OWN {
                own = Some(OWN);
            } else {
                rest.push(offered.to_owned());
            }
        }
    }
    let Some(token) = token else { return Ok(own) };
    if token.is_empty() || (own.is_none() && rest.is_empty()) {
        return Err(Wrong);
    }
    headers.remove(SEC_WEBSOCKET_PROTOCOL);
    if !rest.is_empty() {
        let rest = HeaderValue::from_str(&rest.join(", ")).map_err(|_| Wrong)?;
        headers.insert(SEC_WEBSOCKET_PROTOCOL, rest);
    }
    if !headers.contains_key(AUTHORIZATION) {
        let mut value = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| Wrong)?;
        value.set_sensitive(true);
        headers.insert(AUTHORIZATION, value);
    }
    Ok(own)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offered(lines: &[&'static str]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for line in lines {
            headers.append(SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static(line));
        }
        headers
    }

    #[test]
    fn the_token_of_a_page_becomes_the_authorization_header() {
        let mut headers = offered(&["vector2, bearer.a.b-c_d"]);
        assert_eq!(take(&mut headers), Ok(Some("vector2")));
        assert_eq!(headers[AUTHORIZATION], "Bearer a.b-c_d");
        assert!(headers[AUTHORIZATION].is_sensitive());
        assert!(!headers.contains_key(SEC_WEBSOCKET_PROTOCOL), "nobody sees the token as a protocol");
    }

    #[test]
    fn protocols_of_a_module_stay_without_the_token() {
        let mut headers = offered(&["graphql-transport-ws", "bearer.abc"]);
        assert_eq!(take(&mut headers), Ok(None));
        assert_eq!(headers[SEC_WEBSOCKET_PROTOCOL], "graphql-transport-ws");
        assert_eq!(headers[AUTHORIZATION], "Bearer abc");
    }

    #[test]
    fn a_header_wins_and_a_doubtful_offer_is_refused() {
        let mut headers = offered(&["vector2, bearer.abc"]);
        headers.insert(AUTHORIZATION, HeaderValue::from_static("Bearer own"));
        assert_eq!(take(&mut headers), Ok(Some("vector2")));
        assert_eq!(headers[AUTHORIZATION], "Bearer own");
        for wrong in ["vector2, bearer.a, bearer.b", "bearer.a", "vector2, bearer."] {
            assert_eq!(take(&mut offered(&[wrong])), Err(Wrong), "{wrong}");
        }
        let mut plain = offered(&["chat.v1"]);
        assert_eq!(take(&mut plain), Ok(None));
        assert!(!plain.contains_key(AUTHORIZATION) && plain.contains_key(SEC_WEBSOCKET_PROTOCOL));
    }
}
