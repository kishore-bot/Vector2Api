//! The wrapper around the errors of a wrapped route. The engine writes every
//! error as `{"error":{...}}`; this puts it into the form of the app, after the
//! message of it was translated.

use bytes::Bytes;
use http::header::{CONTENT_LENGTH, CONTENT_TYPE};
use serde_json::Value;

use crate::Response;
use v2_schema::json;

/// One piece of the form, in order. `Text` is made once, at the start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorPart {
    Text(Bytes),
    /// The message of the error, as a JSON text.
    Message,
    /// The error object without its message: code, fields and the rest.
    Error,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ErrorForm(pub Vec<ErrorPart>);

impl ErrorForm {
    /// Rewrites an error of the engine. Any other body stays as it is.
    pub fn apply(&self, response: &mut Response) {
        let failed = response.status.is_client_error() || response.status.is_server_error();
        let json_body = response
            .headers
            .iter()
            .any(|(name, value)| *name == CONTENT_TYPE && value == "application/json");
        if !failed || !json_body || response.parts.is_some() {
            return;
        }
        let Ok(Value::Object(mut body)) = serde_json::from_slice::<Value>(&response.body) else {
            return;
        };
        let Some(Value::Object(mut error)) = body.remove("error") else {
            return;
        };
        let Some(Value::String(message)) = error.remove("message") else {
            return;
        };
        let Ok(error) = serde_json::to_vec(&error) else {
            return;
        };
        let mut out = Vec::with_capacity(response.body.len() + 64);
        for part in &self.0 {
            match part {
                ErrorPart::Text(text) => out.extend_from_slice(text),
                ErrorPart::Message => json::write_str(&mut out, &message),
                ErrorPart::Error => out.extend_from_slice(&error),
            }
        }
        response.body = out.into();
        response.headers.retain(|(name, _)| *name != CONTENT_LENGTH);
    }
}
