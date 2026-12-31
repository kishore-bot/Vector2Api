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
                return match &route.refused {
                    Some(refused) if response.status == StatusCode::UNPROCESSABLE_ENTITY => {
                        let (refused, identity, access) = (refused.clone(), call.identity.take(), call.access.take());
                        after_made(check, move || refused(identity, access, response))
                    }
                    _ => after(check, Reply::Now(response)),
                };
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

/// Like [`after`], for an answer that runs code of the app: it starts only when
/// the count says so.
pub(crate) fn after_made(check: Option<Waiting>, make: impl FnOnce() -> Reply + Send + 'static) -> Reply {
    let Some(check) = check else { return make() };
    Reply::Later(Box::pin(async move {
        if let Err(refusal) = check.0.await {
            return rate_refused(refusal);
        }
        match make() {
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::task::{Context, Poll, Waker};

    use v2_core::Response;
    use v2_security::RateRefusal;

    use super::*;

    #[test]
    fn an_answer_is_not_made_before_the_rate_says_yes() {
        for (counted, made_then) in [(Ok(()), true), (Err(RateRefusal::Busy), false)] {
            let made = Arc::new(AtomicBool::new(false));
            let seen = made.clone();
            let check = Waiting(Box::pin(async move { counted }));
            let reply = after_made(Some(check), move || {
                seen.store(true, Ordering::SeqCst);
                Reply::Now(Response::empty(StatusCode::UNPROCESSABLE_ENTITY))
            });
            assert!(!made.load(Ordering::SeqCst), "made before the count");
            let Reply::Later(mut work) = reply else { panic!("the count is not done") };
            let Poll::Ready(response) = work.as_mut().poll(&mut Context::from_waker(Waker::noop())) else {
                panic!("the count is ready");
            };
            assert_eq!(made.load(Ordering::SeqCst), made_then);
            assert_eq!(response.status == StatusCode::UNPROCESSABLE_ENTITY, made_then);
        }
    }
}
