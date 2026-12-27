//! One POST to a provider, over the client of the modules: TLS is checked, no
//! redirect is followed, and no error holds a URL, a header or a body.

use std::time::Duration;

use v2_client::{Client, Kind, Options, Request};
use v2_sdk::Error;

/// The time of one request.
const LIMIT: Duration = Duration::from_secs(10);
/// The most bytes read of an answer.
const MOST: usize = 64 * 1024;

pub(crate) fn client() -> Result<Client, Error> {
    let options = Options { first_byte: LIMIT, total: LIMIT, ..Options::default() };
    Client::new(options).map_err(|error| Error::failed("not_ready", format!("notify: {}", error.message())))
}

pub(crate) struct Answer {
    pub(crate) status: u16,
    /// Empty when it could not be read.
    pub(crate) body: Vec<u8>,
}

impl Answer {
    pub(crate) fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).unwrap_or(serde_json::Value::Null)
    }
}

/// No answer: did the provider get the request?
pub(crate) enum Lost {
    NotSent,
    MaybeSent,
}

pub(crate) async fn post(
    client: &Client,
    url: &str,
    authorization: Option<&str>,
    kind: &str,
    body: String,
) -> Result<Answer, Lost> {
    let mut request = Request::post(url).header("content-type", kind).map_err(|_| Lost::NotSent)?;
    if let Some(value) = authorization {
        request = request.header("authorization", value).map_err(|_| Lost::NotSent)?;
    }
    let mut response = client.send(request.body(body.into_bytes())).await.map_err(|error| {
        if error.may_have_sent() && error.kind() != Kind::Refused { Lost::MaybeSent } else { Lost::NotSent }
    })?;
    let status = response.status();
    let body = response.body().read_all(MOST).await.unwrap_or_default();
    Ok(Answer { status, body })
}

/// The fields of an `application/x-www-form-urlencoded` body.
pub(crate) fn form(fields: &[(&str, &str)]) -> String {
    let mut out = String::new();
    for (name, value) in fields {
        if !out.is_empty() {
            out.push('&');
        }
        out.push_str(name);
        out.push('=');
        for byte in value.bytes() {
            if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
                out.push(char::from(byte));
            } else {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    out
}
