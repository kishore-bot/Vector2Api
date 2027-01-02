//! One request in the hands of a protocol.

use std::net::IpAddr;
use std::panic::AssertUnwindSafe;
use std::time::Duration;

use bytes::Bytes;
use futures_util::FutureExt;
use http::request::Parts as RequestHead;
use http::{HeaderMap, Method, StatusCode, Version};
use hyper::body::{Body, Incoming};
use tokio::time::{Instant, timeout_at};
use v2_core::Response;
use v2_core::pulse::Pulse;
use v2_runtime::{Asked, BodyRule, Call};

use super::body::{TcpBody, Trailed};
use super::finish::Finish;
use super::read::{ReadError, header_size_fits, read_body};
use super::requests::TcpRequests;
use crate::protocol::{CallProtocol, ReadFailure};
use crate::{Limits, finishing};

/// Reads the body, asks the application and holds the places of one request.
pub struct Exchange<'r> {
    requests: &'r TcpRequests,
    input: Incoming,
    finish: Finish,
    peer: IpAddr,
    start: Instant,
    deadline: Instant,
}

impl Exchange<'_> {
    pub fn limits(&self) -> &Limits {
        &self.requests.limits
    }

    /// When the answer must be ready.
    pub fn deadline(&self) -> std::time::Instant {
        self.deadline.into_std()
    }

    /// Takes a shorter deadline that the client asked for, counted from the start.
    pub fn shorten_deadline(&mut self, time: Duration) {
        self.deadline = self.deadline.min(self.start + time);
    }

    /// Whether a head, also one made by the protocol, is within the limit.
    pub fn head_fits(&self, head: &RequestHead) -> bool {
        header_size_fits(head, self.requests.limits.max_header_bytes)
    }

    /// The whole body, of at most `max` bytes.
    pub async fn read_body(&mut self, max: usize) -> Result<Bytes, ReadFailure> {
        let read = read_body(&mut self.input, BodyRule::Allowed, None, max);
        match timeout_at(self.deadline, read).await {
            Err(_) => Err(ReadFailure::Deadline),
            Ok(Ok(body)) => Ok(body),
            Ok(Err(ReadError::Gone)) => Err(ReadFailure::Gone),
            Ok(Err(ReadError::Refuse(v2_core::Error::BodyTooLarge))) => Err(ReadFailure::TooLarge),
            Ok(Err(ReadError::Refuse(_))) => Err(ReadFailure::Invalid),
        }
    }

    /// Checks the route, the caller and the limits before the body is read, so
    /// a refused call costs no read and no decode. `path` is the path of the
    /// route as it is declared, such as `/orders/{id}`.
    pub fn admit_early(
        &mut self,
        method: &Method,
        path: &str,
        headers: &HeaderMap,
    ) -> Result<Call, Response> {
        self.requests
            .admit_early(method, path, headers, &mut self.finish, self.peer)
    }

    /// Reads the values of a call that `admit_early` admitted.
    pub fn admit_late(&mut self, call: Call, head: &RequestHead) -> Result<Call, Response> {
        self.requests
            .admit_late(call, head, &mut self.finish, self.peer)
    }

    /// Runs an admitted call until the deadline.
    pub async fn run(&mut self, call: Call, body: Bytes) -> Response {
        self.requests
            .execute(call, body, self.deadline, &mut self.finish)
            .await
    }

    /// Gives the place of this request back, before a protocol makes several
    /// calls that take one each.
    pub fn leave(&mut self) {
        self.finish.leave();
    }

    /// One whole call with its own admission, place and record.
    pub async fn call(&mut self, head: &RequestHead, body: Bytes) -> Response {
        self.requests
            .whole_call(head, body, self.deadline, self.peer)
            .await
    }
}

impl TcpRequests {
    /// The answer to a head that must not reach a route or a protocol.
    pub(super) async fn misaddressed(&self, method: &Method, headers: &HeaderMap) -> http::Response<TcpBody> {
        let mut finish = Finish::new(self.counters.clone(), self.service.pulse().map(Pulse::start));
        finish.shed = !finish.enter(self.limits.max_inflight);
        let refusal = if finish.shed { v2_core::Error::Busy } else { v2_core::Error::BadRequest };
        let mut answer = self.service.format_error(refusal.into());
        let asked = self.service.asked(method, headers);
        let until = Instant::now() + self.limits.write_timeout;
        finishing::finish(&self.service, asked, &mut answer, until, None).await;
        self.response(answer, finish, method == Method::HEAD, false)
    }

    pub(super) async fn speak(
        &self,
        protocol: &dyn CallProtocol,
        head: RequestHead,
        input: Incoming,
        peer: IpAddr,
        asked: Option<Asked>,
    ) -> http::Response<TcpBody> {
        let start = Instant::now();
        let mut exchange = Exchange {
            requests: self,
            input,
            finish: Finish::new(
                self.counters.clone(),
                self.service.pulse().map(Pulse::start),
            ),
            peer,
            start,
            deadline: start + self.limits.request_deadline,
        };
        let http2 = head.version == Version::HTTP_2;
        let answer = if !exchange.finish.enter(self.limits.max_inflight) {
            exchange.finish.shed = true;
            protocol.refuse(StatusCode::SERVICE_UNAVAILABLE)
        } else if !exchange.head_fits(&head) {
            protocol.refuse(StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE)
        } else {
            AssertUnwindSafe(protocol.answer(head, &mut exchange))
                .catch_unwind()
                .await
                .unwrap_or_else(|_| protocol.refuse(StatusCode::INTERNAL_SERVER_ERROR))
        };
        let Exchange {
            input,
            mut finish,
            deadline,
            ..
        } = exchange;
        finish.result = answer.outcome.or(finish.result);
        let close = !http2 && !input.is_end_stream();
        match answer.end {
            None => {
                let mut response = answer.response;
                finishing::finish(&self.service, asked, &mut response, deadline, None).await;
                self.response(response, finish, false, close)
            }
            Some(end) => {
                let mut response = answer.response;
                let trailed = Trailed::new(response.parts.take(), end, deadline);
                self.trailed(response, trailed, finish, close)
            }
        }
    }
}
