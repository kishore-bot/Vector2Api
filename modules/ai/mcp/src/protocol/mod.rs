//! One MCP request body: read, checked against the headers, and answered. A tool
//! call is given back as a [`Pending`] one, for the service to run.

mod answer;
mod call;
mod era;
mod methods;

pub(crate) use answer::{complete, refuse};
pub(crate) use call::{Pending, unknown_tool};
pub(crate) use era::Era;

use v2_jsonrpc::{Limits, read};

use crate::catalogue::Catalogue;
use crate::http::{Caller, Request, Web};

/// What to do with a request.
#[derive(Debug, PartialEq)]
pub(crate) enum Step {
    Reply(Web),
    Call(Pending),
}

impl From<Web> for Step {
    fn from(web: Web) -> Self {
        Self::Reply(web)
    }
}

/// Decides the answer of a request that passed the gate.
pub(crate) fn step(catalogue: &Catalogue, request: &Request<'_>, caller: &Caller<'_>) -> Step {
    let message = match read(request.body, &Limits::default()) {
        Ok(message) => message,
        Err(fault) => return refuse(400, None, fault.code(), fault.message()).into(),
    };
    // A notification needs no work here: nothing is kept between requests.
    let Some(id) = message.id else {
        return Web::empty(202).into();
    };
    let params = match methods::Params::read(message.params) {
        Ok(params) => params,
        Err(why) => return refuse(400, Some(id), v2_jsonrpc::INVALID_PARAMS, why).into(),
    };
    let era = match era::of(request, &message.method, id, &params) {
        Ok(era) => era,
        Err(web) => return web.into(),
    };
    methods::run(catalogue, caller, era, id, &message.method, &params)
}
