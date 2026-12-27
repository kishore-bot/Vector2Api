//! What goes out: `[status, [[name, value]...], body]`. No answer is stored by a browser.

use serde::Serialize;
use v2_sdk::{Reply, Val};

use crate::fault::Fault;

pub(crate) struct Web {
    pub(crate) status: u16,
    pub(crate) headers: Vec<(&'static str, String)>,
    pub(crate) body: Option<Vec<u8>>,
}

#[derive(Serialize)]
struct ErrorBody<'a> {
    error: ErrorText<'a>,
}

#[derive(Serialize)]
struct ErrorText<'a> {
    code: &'a str,
    message: &'a str,
}

impl Web {
    fn new(status: u16, body: Option<Vec<u8>>) -> Self {
        let mut headers = vec![("cache-control", "no-store".to_owned())];
        if body.is_some() {
            headers.push(("content-type", "application/json".to_owned()));
        }
        Self { status, headers, body }
    }

    /// The one kind of answer that may be kept by anybody: what is public.
    pub(crate) fn public(value: &impl Serialize, max_age: u32) -> Result<Self, Fault> {
        let mut web = Self::json(200, value)?;
        web.headers[0].1 = format!("public, max-age={max_age}");
        Ok(web)
    }

    pub(crate) fn empty(status: u16) -> Self {
        Self::new(status, None)
    }

    pub(crate) fn json(status: u16, value: &impl Serialize) -> Result<Self, Fault> {
        let body = serde_json::to_vec(value).map_err(|_| Fault::internal("an answer could not be written"))?;
        Ok(Self::new(status, Some(body)))
    }

    /// The error form of the engine.
    pub(crate) fn fault(fault: &Fault) -> Self {
        let error = ErrorText { code: fault.code(), message: fault.message() };
        let body = serde_json::to_vec(&ErrorBody { error }).ok();
        Self::new(fault.status(), body)
    }

    pub(crate) fn into_reply(self) -> Reply {
        let headers = self.headers.into_iter().map(|(n, v)| Val::list([Val::from(n), Val::from(v)]));
        Reply::Value(Val::list([
            Val::Int(i64::from(self.status)),
            Val::list(headers),
            self.body.map_or(Val::Null, Val::Bytes),
        ]))
    }
}
