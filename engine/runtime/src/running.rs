//! Runs the operation of a route: first its JSON body, then the count of its rate.

use bytes::Bytes;
use http::StatusCode;
use v2_core::error::invalid;
use v2_core::pulse::SpanKind;
use v2_schema::parse_json;

use crate::admission::rate_refused;
use crate::request::{Call, Waiting};
use crate::route::Route;
use crate::service::Reply;
use crate::session::upgrade_needed;

pub(crate) fn run_route(route: &Route, mut call: Call, body: Bytes, check: Option<Waiting>) -> Reply {
    if route.session.is_some() && call.session.is_none() {
        return after(check, Reply::Now(upgrade_needed()));
    }
    if let Some(ty) = &route.body_type {
        let _validation = call
            .trace
            .as_ref()
            .map(|trace| trace.span(SpanKind::Validation, call.endpoint));
        match parse_json(ty, &body) {
            Ok(data) => call.data = Some(data),
            Err(problems) => {
                let response = invalid(&problems);
                if let Some(way) = &call.way {
                    way.refused("input", &response);
                }
                let reply = match &route.refused {
                    Some(refused) if response.status == StatusCode::UNPROCESSABLE_ENTITY => {
                        refused(call.identity.take(), call.access.take(), response)
                    }
                    _ => Reply::Now(response),
                };
                return after(check, reply);
            }
        }
    }
    if let Some(raw) = call.request.as_deref_mut() {
        raw.body = body.clone();
    }
    if let Some(way) = &call.way {
        way.passed("input", "");
        way.enter(if check.is_some() { "limits" } else { "handler" });
    }
    let Some(check) = check else {
        return (route.operation)(call, body);
    };
    // The operation runs only when the count of the rate says so.
    let operation = route.operation.clone();
    Reply::Later(Box::pin(async move {
        if let Err(refusal) = check.0.await {
            return rate_refused(refusal);
        }
        if let Some(way) = &call.way {
            way.passed("limits", "");
            way.enter("handler");
        }
        match operation(call, body) {
            Reply::Now(response) => response,
            Reply::Later(work) => work.await,
        }
    }))
}

/// `reply`, or the refusal of a rate that another computer counts.
pub(crate) fn after(check: Option<Waiting>, reply: Reply) -> Reply {
    let Some(check) = check else { return reply };
    Reply::Later(Box::pin(async move {
        if let Err(refusal) = check.0.await {
            return rate_refused(refusal);
        }
        match reply {
            Reply::Now(response) => response,
            Reply::Later(work) => work.await,
        }
    }))
}
