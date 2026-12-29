//! The methods: `server/discover`, `initialize`, `ping`, `tools/list`, `tools/call`.

use std::borrow::Cow;

use serde::Deserialize;
use v2_jsonrpc::{INVALID_PARAMS, Id, METHOD_NOT_FOUND, RawValue, text};

use super::answer::SERVER_INFO;
use super::call::tool_call;
use super::era::{LEGACY, MODERN};
use super::{Era, Step, complete, refuse};
use crate::catalogue::Catalogue;
use crate::http::Caller;

/// The members of `params` that the server reads. `arguments` stays raw text.
#[derive(Default, Deserialize)]
pub(super) struct Params<'a> {
    #[serde(borrow, default, rename = "_meta")]
    meta: Option<Meta<'a>>,
    #[serde(borrow, default)]
    name: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    pub arguments: Option<&'a RawValue>,
    #[serde(default)]
    cursor: Option<serde::de::IgnoredAny>,
    #[serde(borrow, default, rename = "protocolVersion")]
    requested: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    capabilities: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Meta<'a> {
    #[serde(borrow, default, rename = "io.modelcontextprotocol/protocolVersion")]
    version: Option<Cow<'a, str>>,
    #[serde(borrow, default, rename = "io.modelcontextprotocol/clientCapabilities")]
    capabilities: Option<&'a RawValue>,
}

impl<'a> Params<'a> {
    pub(super) fn read(raw: Option<&'a RawValue>) -> Result<Self, &'static str> {
        match raw {
            None => Ok(Self::default()),
            Some(raw) => serde_json::from_str(raw.get()).map_err(|_| "Check the types of the params."),
        }
    }

    pub(super) fn version(&self) -> Option<&str> {
        self.meta.as_ref()?.version.as_deref()
    }

    pub(super) fn has_capabilities(&self) -> bool {
        self.meta.as_ref().and_then(|meta| meta.capabilities).is_some_and(is_object)
    }

    pub(super) fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }
}

pub(super) fn is_object(raw: &RawValue) -> bool {
    raw.get().starts_with('{')
}

pub(super) fn run(
    catalogue: &Catalogue,
    caller: &Caller<'_>,
    era: Era,
    id: Id<'_>,
    method: &str,
    params: &Params<'_>,
) -> Step {
    match (method, era) {
        ("server/discover", Era::Modern) => complete(era, id, discover).into(),
        ("initialize", Era::Legacy) => initialize(id, params).into(),
        ("ping", Era::Legacy) => complete(era, id, |_| {}).into(),
        ("tools/list", _) => {
            if params.cursor.is_some() {
                let message = "All tools come in one page. Send no cursor.";
                return refuse(200, Some(id), INVALID_PARAMS, message).into();
            }
            complete(era, id, |out| {
                out.extend_from_slice(b"\"tools\":");
                catalogue.list(|permission| caller.permits(permission), era, out);
                if era == Era::Modern {
                    cache_hints(out);
                }
            })
            .into()
        }
        ("tools/call", _) => tool_call(catalogue, caller, era, id, params),
        _ => {
            // 2026-07-28 tells an unknown method from a missing endpoint by the body.
            let status = if era == Era::Modern { 404 } else { 200 };
            refuse(status, Some(id), METHOD_NOT_FOUND, "Method not found").into()
        }
    }
}

/// The list depends on the caller and changes with a new start of the app.
fn cache_hints(out: &mut Vec<u8>) {
    out.extend_from_slice(b",\"ttlMs\":0,\"cacheScope\":\"private\"");
}

fn discover(out: &mut Vec<u8>) {
    out.extend_from_slice(b"\"supportedVersions\":[");
    for (at, version) in [MODERN, LEGACY[0], LEGACY[1]].into_iter().enumerate() {
        if at > 0 {
            out.push(b',');
        }
        text(out, version);
    }
    out.extend_from_slice(b"],\"capabilities\":{\"tools\":{}}");
    cache_hints(out);
}

fn initialize(id: Id<'_>, params: &Params<'_>) -> crate::http::Web {
    let requested = params.requested.as_deref().filter(|_| params.capabilities.is_some_and(is_object));
    let Some(requested) = requested else {
        return refuse(200, Some(id), INVALID_PARAMS, "Send protocolVersion and capabilities.");
    };
    // The version asked for when the server speaks it, else its newest legacy one.
    let version = LEGACY.into_iter().find(|version| *version == requested).unwrap_or(LEGACY[0]);
    complete(Era::Legacy, id, |out| {
        out.extend_from_slice(b"\"protocolVersion\":");
        text(out, version);
        out.extend_from_slice(b",\"capabilities\":{\"tools\":{}},\"serverInfo\":");
        out.extend_from_slice(SERVER_INFO.as_bytes());
    })
}
