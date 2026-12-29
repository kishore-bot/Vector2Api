//! What `success=` and the wrapper of a route say, made once at the start. The
//! handler answers 200 with its JSON; this gives it the status, the headers and
//! the form around it. It costs a route without them nothing.

use std::borrow::Cow;
use std::fmt::Write;
use std::sync::Arc;

use bytes::Bytes;
use http::header::{CONTENT_LENGTH, CONTENT_TYPE, LOCATION};
use http::{HeaderName, HeaderValue, StatusCode};
use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, Visitor};
use v2_core::{ErrorForm, Response};
use v2_schema::Value;

/// One part of a `Location`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    Text(Box<str>),
    /// The path value with this place.
    Path(usize),
    /// The field of the answer with this name.
    Field(Box<str>),
}

/// What happens to the body of the handler.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum Frame {
    #[default]
    Keep,
    /// 204: there is none.
    Empty,
    /// The wrapper: these bytes stand before and after the data.
    Around(Bytes, Bytes),
}

#[derive(Debug, Default)]
pub struct AnswerForm {
    /// None: 200, as the handler answered.
    pub status: Option<StatusCode>,
    pub headers: Vec<(HeaderName, HeaderValue)>,
    pub location: Option<Vec<Piece>>,
    pub frame: Frame,
    /// The wrapper around the errors of the route.
    pub refusals: Option<Arc<ErrorForm>>,
}

impl AnswerForm {
    pub(crate) fn needs_path(&self) -> bool {
        self.location.as_ref().is_some_and(|pieces| pieces.iter().any(|piece| matches!(piece, Piece::Path(_))))
    }

    /// Whether anything is done to an answer that worked.
    fn shapes(&self) -> bool {
        self.status.is_some() || !self.headers.is_empty() || self.location.is_some() || self.frame != Frame::Keep
    }

    /// The answer that worked, as the client gets it. An error gets the wrapper
    /// later, after its message was translated.
    pub(crate) fn finish(&self, response: &mut Response, path: &[Value]) {
        // 201 and 202: a `Reply` chose its status, which then stays.
        let chosen = matches!(response.status, StatusCode::CREATED | StatusCode::ACCEPTED);
        if (response.status != StatusCode::OK && !chosen) || response.parts.is_some() || !self.shapes() {
            // A file (whole, a part of it or not changed) and a redirect keep their
            // status and body, and still get the fixed headers: `Cache-Control:
            // no-store` must not depend on the size of a file.
            if !response.status.is_client_error() && !response.status.is_server_error() {
                response.headers.extend(self.headers.iter().cloned());
            }
            return;
        }
        if let Some(address) = self.location.as_ref().and_then(|pieces| address(pieces, path, &response.body)) {
            response.headers.push((LOCATION, address));
        }
        if let Some(status) = self.status.filter(|_| !chosen) {
            response.status = status;
        }
        response.headers.extend(self.headers.iter().cloned());
        match &self.frame {
            Frame::Keep => {}
            Frame::Empty => {
                response.body = Bytes::new();
                response.headers.retain(|(name, _)| *name != CONTENT_TYPE && *name != CONTENT_LENGTH);
            }
            // Only JSON may stand inside a wrapper.
            Frame::Around(before, after) if is_json(response) => {
                let mut out = Vec::with_capacity(before.len() + response.body.len() + after.len());
                out.extend_from_slice(before);
                out.extend_from_slice(&response.body);
                out.extend_from_slice(after);
                response.body = out.into();
                response.headers.retain(|(name, _)| *name != CONTENT_LENGTH);
            }
            Frame::Around(..) => {}
        }
    }
}

fn is_json(response: &Response) -> bool {
    response.headers.iter().any(|(name, value)| *name == CONTENT_TYPE && value == "application/json")
}

/// None when a field of the answer is missing: no header is better than a wrong one.
fn address(pieces: &[Piece], path: &[Value], body: &[u8]) -> Option<HeaderValue> {
    let fields = pieces.iter().any(|piece| matches!(piece, Piece::Field(_)));
    let data = match fields {
        true => Named(pieces).deserialize(&mut serde_json::Deserializer::from_slice(body)).ok()?,
        false => Vec::new(),
    };
    let mut out = String::new();
    for piece in pieces {
        match piece {
            Piece::Text(text) => out.push_str(text),
            Piece::Path(at) => match path.get(*at)? {
                Value::Text(text) => encode(&mut out, text),
                Value::Int(number) => write!(out, "{number}").ok()?,
                Value::Bool(flag) => write!(out, "{flag}").ok()?,
                Value::Float(number) => write!(out, "{number}").ok()?,
                Value::Null => return None,
            },
            Piece::Field(name) => match &data.iter().find(|one| one.0 == &**name)?.1 {
                serde_json::Value::String(text) => encode(&mut out, text),
                serde_json::Value::Number(number) => write!(out, "{number}").ok()?,
                serde_json::Value::Bool(flag) => write!(out, "{flag}").ok()?,
                _ => return None,
            },
        }
    }
    HeaderValue::from_str(&out).ok()
}

/// Reads from the body only the fields that a `Location` names; the rest of it
/// is passed over, not built.
struct Named<'a>(&'a [Piece]);

impl<'de, 'a> DeserializeSeed<'de> for Named<'a> {
    type Value = Vec<(&'a str, serde_json::Value)>;

    fn deserialize<D: Deserializer<'de>>(self, from: D) -> Result<Self::Value, D::Error> {
        from.deserialize_map(self)
    }
}

impl<'de, 'a> Visitor<'de> for Named<'a> {
    type Value = Vec<(&'a str, serde_json::Value)>;

    fn expecting(&self, to: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        to.write_str("an object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut found = Vec::new();
        while let Some(key) = map.next_key::<Cow<'de, str>>()? {
            let wanted = self.0.iter().find_map(|piece| match piece {
                Piece::Field(name) if **name == *key => Some(&**name),
                _ => None,
            });
            match wanted {
                Some(name) => found.push((name, map.next_value()?)),
                None => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(found)
    }
}

/// Everything but the unreserved characters of RFC 3986, so a value stays one
/// part of the path.
fn encode(out: &mut String, text: &str) {
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_created_answer_gets_its_status_place_and_wrapper() {
        let form = AnswerForm {
            status: Some(StatusCode::CREATED),
            location: Some(vec![
                Piece::Text("/lists/".into()),
                Piece::Path(0),
                Piece::Text("/tasks/".into()),
                Piece::Field("name".into()),
            ]),
            frame: Frame::Around(Bytes::from_static(b"{\"data\":"), Bytes::from_static(b"}")),
            ..AnswerForm::default()
        };
        let mut response = Response::json(b"{\"name\":\"a b/c\"}".to_vec());
        form.finish(&mut response, &[Value::Int(7)]);
        assert_eq!(response.status, StatusCode::CREATED);
        assert_eq!(&response.body[..], b"{\"data\":{\"name\":\"a b/c\"}}");
        assert!(response.headers.contains(&(LOCATION, HeaderValue::from_static("/lists/7/tasks/a%20b%2Fc"))));
    }

    #[test]
    fn an_error_keeps_its_status_and_waits_for_the_wrapper() {
        let form = AnswerForm {
            status: Some(StatusCode::NO_CONTENT),
            frame: Frame::Empty,
            ..AnswerForm::default()
        };
        let mut response: Response = v2_core::Error::NotFound.into();
        let body = response.body.clone();
        form.finish(&mut response, &[]);
        assert_eq!((response.status, response.body), (StatusCode::NOT_FOUND, body));
    }
}
