//! `tools/call`, up to the point where the route runs.

use v2_jsonrpc::{INVALID_PARAMS, Id};

use super::methods::{Params, is_object};
use super::{Era, Step, refuse};
use crate::catalogue::Catalogue;
use crate::http::Caller;

/// A tool call that the service runs through `engine.call/1`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Pending {
    /// The raw id of the request, to answer with.
    pub id: String,
    pub era: Era,
    pub tool: String,
    pub number: i64,
    pub handle: i64,
    /// The arguments as the client wrote them: one JSON object.
    pub input: Vec<u8>,
    /// The caller does not hold the permission of the route. The engine still
    /// decides; a refusal then says nothing about the tool.
    pub hidden: bool,
}

pub(super) fn tool_call(
    catalogue: &Catalogue,
    caller: &Caller<'_>,
    era: Era,
    id: Id<'_>,
    params: &Params<'_>,
) -> Step {
    let Some(name) = params.name() else {
        return refuse(200, Some(id), INVALID_PARAMS, "Send the name of a tool from tools/list.").into();
    };
    let Some(tool) = catalogue.find(name) else {
        return unknown_tool(id).into();
    };
    if params.arguments.is_some_and(|arguments| !is_object(arguments)) {
        return refuse(200, Some(id), INVALID_PARAMS, "Send the arguments as an object.").into();
    }
    Step::Call(Pending {
        id: id.raw().to_owned(),
        era,
        tool: tool.name.clone(),
        number: tool.number,
        handle: caller.handle,
        input: params.arguments.map_or_else(|| b"{}".to_vec(), |raw| raw.get().as_bytes().to_vec()),
        hidden: tool.allow.as_deref().is_some_and(|permission| !caller.permits(permission)),
    })
}

/// The same words for a tool that is not there and one the caller may not use.
pub(crate) fn unknown_tool(id: Id<'_>) -> crate::http::Web {
    refuse(200, Some(id), INVALID_PARAMS, "Unknown tool. Choose one from tools/list.")
}
