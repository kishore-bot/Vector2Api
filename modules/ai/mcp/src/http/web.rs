//! What goes back through the door.

use v2_sdk::{Reply, Val};

#[derive(Debug, PartialEq)]
pub(crate) enum Web {
    /// 200 `application/json`. The engine sends these bytes without a copy.
    Json(Vec<u8>),
    Other { status: u16, headers: Vec<(&'static str, String)>, body: Option<Vec<u8>> },
}

impl Web {
    /// An answer without a body.
    pub(crate) fn empty(status: u16) -> Self {
        Self::Other { status, headers: Vec::new(), body: None }
    }

    /// A refusal with a `www-authenticate` header.
    pub(crate) fn challenge(status: u16, value: String) -> Self {
        Self::Other { status, headers: vec![("www-authenticate", value)], body: None }
    }

    /// A JSON body with a status.
    pub(crate) fn json(status: u16, body: Vec<u8>) -> Self {
        match status {
            200 => Self::Json(body),
            _ => Self::Other {
                status,
                headers: vec![("content-type", "application/json".to_owned())],
                body: Some(body),
            },
        }
    }

    pub(crate) fn into_reply(self) -> Reply {
        match self {
            Self::Json(body) => Reply::Bytes(body),
            Self::Other { status, headers, body } => {
                let headers = headers
                    .into_iter()
                    .map(|(name, value)| Val::list([Val::from(name), Val::from(value)]));
                Reply::Value(Val::list([
                    Val::from(i64::from(status)),
                    Val::list(headers),
                    body.map_or(Val::Null, Val::from),
                ]))
            }
        }
    }
}
