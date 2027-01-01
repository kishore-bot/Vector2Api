//! One request: admission, body, handler and answer.

use std::future::pending;
use std::net::IpAddr;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use bytes::Bytes;
use futures_util::FutureExt;
use h3::error::Code;
use h3::server::RequestResolver;
use http::{Method, StatusCode};
use tokio::time::{Instant, sleep_until, timeout, timeout_at};
use v2_core::Error;
use v2_core::profile::{self, Checkpoint};
use v2_core::pulse::{Outcome, Pulse, SpanKind};
use v2_runtime::{BodyFault, BodyPieces, Head, Reply};
use v2_security::edge::push_missing;

use super::body::{BodyError, Source, content_length, read_body};
use super::quic::{ClientGone, Connection, HEAD_READ, HeadBudget, STREAM_ENDED};
use super::shared::{End, Shared};
use super::write::{WriteEnd, send, send_parts};
use crate::finishing;
use crate::flowing;
use crate::h1_head::{no_connection_fields, with_host};
use crate::session::Sessions;
use crate::webtransport::{self, Server, Takeover};

#[cold]
#[inline(never)]
fn sample_request() {
    profile::checkpoint(Checkpoint::Http3);
    // Keep this frame on the stack during capture, even if request is inlined.
    // The sampler can change the flag, so read it afterwards to prevent a tail call.
    std::hint::black_box(profile::is_sampling());
}

pub(super) async fn request(
    resolver: RequestResolver<Connection, Bytes>,
    gone: Option<ClientGone>,
    head_budget: Option<HeadBudget>,
    shared: Arc<Shared>,
    peer: IpAddr,
    takeover: Option<Takeover>,
) {
    if profile::is_sampling() {
        sample_request();
    }
    let limits = &shared.limits;
    let mut deadline = Instant::now() + limits.request_deadline;
    let mut record = shared.pulse.as_ref().map(Pulse::start);
    // On bad or oversized headers h3 has already answered or reset the stream.
    let (head, mut stream) = match timeout_at(deadline, resolver.resolve_request()).await {
        Ok(Ok(resolved)) => {
            if let Some(budget) = &head_budget
                && budget.load(Relaxed) != STREAM_ENDED
            {
                budget.store(HEAD_READ, Relaxed);
            }
            with_host(resolved)
        }
        failed => {
            if let Some(record) = record {
                let outcome = if failed.is_err() {
                    Outcome::Deadline
                } else {
                    Outcome::Error
                };
                record.finish(None, outcome);
            }
            return;
        }
    };
    if let Some(takeover) = takeover.filter(|_| webtransport::asks(&head) && no_connection_fields(head.headers())) {
        // A session has its own seats and no request deadline.
        let sessions = shared
            .event_sessions
            .get_or_init(|| Arc::new(Sessions::of(&shared.limits)));
        let server = Server { service: &shared.service, sessions, limits: &shared.limits };
        let status = webtransport::serve(head, stream, server, peer, takeover).await;
        if let Some(record) = record {
            let outcome = match status {
                StatusCode::OK => Outcome::Completed,
                StatusCode::SERVICE_UNAVAILABLE | StatusCode::TOO_MANY_REQUESTS => Outcome::Overload,
                _ => Outcome::Error,
            };
            record.finish(Some(status.as_u16()), outcome);
        }
        return;
    }
    let asked = shared.service.asked(head.method(), head.headers());
    let place = shared.enter();
    if let Some(record) = &mut record {
        let rss = shared.memory_bytes.load(Relaxed);
        record.resources((rss != 0).then_some(rss), shared.in_flight.load(Relaxed));
    }
    let Some(mut place) = place else {
        let mut busy = shared.service.format_error(Error::Busy.into());
        let until = Instant::now() + limits.write_timeout;
        finishing::finish(&shared.service, asked, &mut busy, until, None).await;
        push_missing(&mut busy.headers, shared.service.default_headers());
        let writing = record.as_mut().map(|record| {
            record.response_status(StatusCode::SERVICE_UNAVAILABLE.as_u16());
            record.trace().span(SpanKind::Response, None)
        });
        send(&mut stream, head.method(), busy, limits.write_timeout).await;
        stream.stop_sending(Code::H3_NO_ERROR);
        drop(writing);
        if let Some(record) = record {
            record.finish(
                Some(StatusCode::SERVICE_UNAVAILABLE.as_u16()),
                Outcome::Overload,
            );
        }
        return;
    };
    let view = Head {
        method: head.method(),
        path: head.uri().path(),
        query: head.uri().query().unwrap_or(""),
        headers: head.headers(),
        peer: Some(peer),
    };
    let mut body_read = false;
    let mut shed = false;
    let mut timed_out = false;
    // Held until the response has been sent.
    let mut permits = Default::default();
    let mut adaptive_permit = None;
    let mut gone = client_gone(gone);
    let trace = record.as_ref().map(|record| record.trace());
    let mut endpoint = None;
    let mut event_seat = None;
    let mut live_body = None;
    let admitted = catch_unwind(AssertUnwindSafe(|| match trace {
        _ if !no_connection_fields(head.headers()) => Err(Error::BadRequest.into()),
        None => shared.service.admit(&view),
        Some(trace) => {
            let admission = trace.span(SpanKind::Admission, None);
            shared.service.admit_traced(&view, trace, admission.id())
        }
    }));
    let admitted = admitted.map(|result| {
        result.and_then(|call| {
            if call.live_body {
                let sessions = shared
                    .event_sessions
                    .get_or_init(|| Arc::new(Sessions::of(&shared.limits)));
                live_body = Some(sessions.claim(&call));
            }
            if call.events {
                let sessions = shared
                    .event_sessions
                    .get_or_init(|| Arc::new(Sessions::of(&shared.limits)));
                event_seat = Some(sessions.enter(&call)?);
            }
            Ok(call)
        })
    });
    let (refusals, known) = match &admitted {
        Ok(Ok(call)) => (shared.service.refusal_of(call), call.caller.is_some() || call.identity.is_some()),
        _ => (0, false),
    };
    let mut response = match admitted {
        Err(_) => Error::Internal.into(),
        Ok(Err(refusal)) => {
            shed = matches!(
                refusal.status,
                StatusCode::SERVICE_UNAVAILABLE | StatusCode::TOO_MANY_REQUESTS
            );
            refusal
        }
        Ok(Ok(call)) if !call.essential && shared.is_tight() => {
            shed = true;
            Error::Busy.into()
        }
        Ok(Ok(mut call)) if call.request.as_ref().is_some_and(|request| request.flow) => {
            permits = std::mem::take(&mut call.permits);
            adaptive_permit = call.adaptive_permit.take();
            let (pieces, demands) = BodyPieces::channel();
            if let Some(request) = call.request.as_mut() {
                request.pieces = Some(pieces);
            }
            endpoint = trace.map(|trace| trace.span(SpanKind::Endpoint, None));
            call.endpoint = endpoint.as_ref().and_then(|span| span.id());
            let max = call.max_body;
            match content_length(head.headers()) {
                Err(()) => Error::BadRequest.into(),
                Ok(declared) => match catch_unwind(AssertUnwindSafe(|| shared.service.run(call, Bytes::new()))) {
                    Err(_) => Error::Internal.into(),
                    Ok(Reply::Now(response)) => response,
                    Ok(Reply::Later(work)) => {
                        let work = async {
                            AssertUnwindSafe(work).catch_unwind().await.unwrap_or_else(|_| Error::Internal.into())
                        };
                        let bounds = flowing::Limits { max, declared, patience: limits.request_deadline };
                        let mut source = Source::new(&mut stream, head_budget.as_ref());
                        // Boxed, so that other requests keep a small future.
                        let pumping = Box::pin(flowing::pump(work, &mut source, demands, bounds));
                        let flowed = tokio::select! {
                            biased;
                            flowed = pumping => flowed,
                            () = &mut gone => return,
                        };
                        timed_out = flowed.fault == Some(BodyFault::Slow);
                        // The body may have taken long: what is left gets its own time.
                        deadline = Instant::now() + limits.request_deadline;
                        flowed.response
                    }
                },
            }
        }
        Ok(Ok(mut call)) => {
            permits = std::mem::take(&mut call.permits);
            adaptive_permit = call.adaptive_permit.take();
            let read = {
                let _body = trace.map(|trace| trace.span(SpanKind::Body, None));
                let read = read_body(
                    &mut stream,
                    head_budget.as_ref(),
                    head.headers(),
                    call.body,
                    limits.max_body_bytes.min(call.max_body),
                );
                timeout_at(deadline, read).await
            };
            match read {
                Err(_) => {
                    timed_out = true;
                    Error::SlowRequest.into()
                }
                Ok(Err(BodyError::Gone)) => return,
                Ok(Err(BodyError::Refuse(error))) => error.into(),
                Ok(Ok(body)) => {
                    body_read = true;
                    endpoint = trace.map(|trace| trace.span(SpanKind::Endpoint, None));
                    call.endpoint = endpoint.as_ref().and_then(|span| span.id());
                    let reply = catch_unwind(AssertUnwindSafe(|| shared.service.run(call, body)));
                    match reply {
                        Err(_) => Error::Internal.into(),
                        Ok(Reply::Now(response)) => response,
                        Ok(Reply::Later(work)) => tokio::select! {
                            biased;
                            done = AssertUnwindSafe(work).catch_unwind() => {
                                done.unwrap_or_else(|_| Error::Internal.into())
                            }
                            () = &mut gone => return,
                            () = sleep_until(deadline) => {
                                timed_out = true;
                                Error::Deadline.into()
                            }
                        },
                    }
                }
            }
        }
    };
    // The same seat as an event stream, once the answer is known to stay open.
    if let Some(claim) = live_body.filter(|_| response.stays_open()) {
        match claim.take() {
            Ok(seat) => event_seat = Some(seat),
            Err(refusal) => {
                shed = true;
                response = refusal;
            }
        }
    }
    if response.status.is_client_error() || response.status.is_server_error() {
        if response.refusal == 0 {
            response.refusal = refusals;
        }
        response = shared.service.format_error(response);
    }
    finishing::finish(&shared.service, asked, &mut response, deadline, known.then_some(view)).await;
    push_missing(&mut response.headers, shared.service.default_headers());
    let response_span = trace.map(|trace| trace.span(SpanKind::Response, None));
    let status = response.status;
    if let Some(record) = &mut record {
        record.response_status(status.as_u16());
    }
    let parts = response
        .parts
        .take()
        .filter(|_| head.method() != Method::HEAD);
    if parts.is_none() {
        drop(endpoint.take());
    }
    let written = match parts {
        None => {
            WriteEnd::sent(send(&mut stream, head.method(), response, limits.write_timeout).await)
        }
        Some(parts)
            if response.headers.iter().any(|(name, value)| {
                name == http::header::CONTENT_TYPE && value == "text/event-stream"
            }) =>
        {
            match timeout(
                Duration::from_secs(3600),
                send_parts(&mut stream, response, parts, gone, limits),
            )
            .await
            {
                Ok(written) => written,
                Err(_) => {
                    timed_out = true;
                    stream.stop_stream(Code::H3_REQUEST_CANCELLED);
                    WriteEnd::Cancelled
                }
            }
        }
        Some(parts) => send_parts(&mut stream, response, parts, gone, limits).await,
    };
    drop(permits);
    drop(adaptive_permit);
    drop(event_seat);
    place.end = match (shed, written == WriteEnd::Sent) {
        (true, _) => End::Shed,
        (false, true) => End::Served,
        (false, false) => End::Cancelled,
    };
    if !body_read {
        // Tells the client to stop uploading. The answer is already complete.
        stream.stop_sending(Code::H3_NO_ERROR);
    }
    drop(response_span);
    drop(endpoint);
    if let Some(record) = record {
        let outcome = if shed {
            Outcome::Overload
        } else if timed_out {
            Outcome::Deadline
        } else if written == WriteEnd::Cancelled {
            Outcome::Cancelled
        } else if written == WriteEnd::Failed
            || status.is_client_error()
            || status.is_server_error()
        {
            Outcome::Error
        } else {
            Outcome::Completed
        };
        record.finish(Some(status.as_u16()), outcome);
    }
}

fn client_gone(gone: Option<ClientGone>) -> ClientGone {
    gone.unwrap_or_else(|| Box::pin(pending()))
}
