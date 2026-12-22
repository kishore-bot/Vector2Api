//! Dispatch HTTP requests from the TCP listeners through the normal application.

use std::fmt;
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::{Pin, pin};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicU64, AtomicUsize};
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use futures_util::FutureExt;
use http::header::{ALT_SVC, CONNECTION, CONTENT_LENGTH, CONTENT_TYPE, TRANSFER_ENCODING};
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode, Version};
use http_body_util::BodyExt;
use hyper::body::{Body, Frame, Incoming, SizeHint};
use tokio::time::{Instant, Sleep, sleep_until, timeout_at};
use v2_core::limits::Permit;
use v2_core::pulse::{Outcome, Pulse, Request as PulseRequest, Span, SpanKind};
use v2_core::{BodyRule, Error, Head, Parts, Reply, Response as AppResponse, Service};

use crate::session::{Seat, Sessions};
use crate::{Limits, Stats};

#[derive(Default)]
struct Counters {
    in_flight: AtomicUsize,
    served: AtomicU64,
    shed: AtomicU64,
    cancelled: AtomicU64,
    memory_bytes: AtomicU64,
}

#[derive(Clone)]
pub(crate) struct TcpRequests {
    service: Arc<dyn Service>,
    limits: Limits,
    alt_svc: HeaderValue,
    counters: Arc<Counters>,
    events: Arc<OnceLock<Arc<Sessions>>>,
    authenticated: Arc<Sessions>,
}

impl TcpRequests {
    pub(crate) fn new(service: Arc<dyn Service>, limits: Limits, udp_port: u16) -> Self {
        let inflight = limits.max_inflight;
        Self {
            service,
            limits,
            alt_svc: HeaderValue::from_str(&format!("h3=\":{udp_port}\"; ma=86400"))
                .expect("numeric port forms a valid header"),
            counters: Arc::default(),
            events: Arc::default(),
            authenticated: Arc::new(Sessions::with_limits(
                inflight,
                (inflight / 4).max(1),
                (inflight / 8).max(1),
            )),
        }
    }

    pub(crate) fn stats(&self) -> Stats {
        Stats {
            in_flight: self.counters.in_flight.load(Relaxed),
            served: self.counters.served.load(Relaxed),
            shed: self.counters.shed.load(Relaxed),
            cancelled: self.counters.cancelled.load(Relaxed),
            refused_connections: 0,
        }
    }

    pub(crate) fn set_memory_bytes(&self, bytes: Option<u64>) {
        self.counters
            .memory_bytes
            .store(bytes.unwrap_or(0), Relaxed);
    }

    pub(crate) async fn respond(&self, req: Request<Incoming>) -> Response<TcpBody> {
        let deadline = Instant::now() + self.limits.request_deadline;
        let (head, mut incoming) = req.into_parts();
        let mut finish = Finish::new(
            self.counters.clone(),
            self.service.pulse().map(Pulse::start),
        );
        let response = if !finish.enter(self.limits.max_inflight) {
            finish.shed = true;
            Error::Busy.into()
        } else if !header_size_fits(&head, self.limits.max_header_bytes) {
            v2_core::error::error_response(
                StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE,
                "E_HEADERS_TOO_LARGE",
                "send fewer or smaller request headers",
                &[],
            )
        } else if let Ok(declared) = content_length(head.version, &head.headers) {
            self.dispatch(&head, &mut incoming, declared, deadline, &mut finish)
                .await
        } else {
            Error::BadRequest.into()
        };
        let close = head.version != Version::HTTP_2 && !incoming.is_end_stream();
        self.response(response, finish, head.method == Method::HEAD, close)
    }

    async fn dispatch(
        &self,
        head: &http::request::Parts,
        incoming: &mut Incoming,
        declared: Option<u64>,
        deadline: Instant,
        finish: &mut Finish,
    ) -> AppResponse {
        let view = Head {
            method: &head.method,
            path: head.uri.path(),
            query: head.uri.query().unwrap_or(""),
            headers: &head.headers,
        };
        let trace = finish.record.as_ref().map(|record| record.trace().clone());
        let admitted = catch_unwind(AssertUnwindSafe(|| match &trace {
            None => self.service.admit(&view),
            Some(trace) => {
                let span = trace.span(SpanKind::Admission, None);
                self.service.admit_traced(&view, trace, span.id())
            }
        }));
        let mut call = match admitted {
            Err(_) => return Error::Internal.into(),
            Ok(Err(refusal)) => {
                finish.refused(refusal.status);
                return refusal;
            }
            Ok(Ok(call)) => call,
        };
        finish.permits = std::mem::take(&mut call.permits);
        let max = self.limits.max_inflight;
        let memory = self.counters.memory_bytes.load(Relaxed);
        if !call.essential
            && (self.counters.in_flight.load(Relaxed) > max - max / 16
                || self.limits.max_memory.is_some_and(|limit| memory > limit))
        {
            finish.shed = true;
            return Error::Busy.into();
        }
        if call.events {
            let sessions = self.events.get_or_init(Arc::default);
            match sessions.enter(&call) {
                Ok(seat) => finish.session = Some(seat),
                Err(refusal) => {
                    finish.refused(refusal.status);
                    return refusal;
                }
            }
        }
        if call.caller.is_some() || call.identity.is_some() {
            match self.authenticated.enter(&call) {
                Ok(seat) => finish.authenticated = Some(seat),
                Err(refusal) => {
                    finish.refused(refusal.status);
                    return refusal;
                }
            }
        }
        let result = {
            let _span = trace.as_ref().map(|trace| trace.span(SpanKind::Body, None));
            timeout_at(
                deadline,
                read_body(incoming, call.body, declared, self.limits.max_body_bytes),
            )
            .await
        };
        let body = match result {
            Err(_) => {
                finish.result = Some(Outcome::Deadline);
                return Error::SlowRequest.into();
            }
            Ok(Err(ReadError::Gone)) => {
                finish.result = Some(Outcome::Cancelled);
                return Error::BadRequest.into();
            }
            Ok(Err(ReadError::Refuse(error))) => return error.into(),
            Ok(Ok(body)) => body,
        };
        finish.endpoint = trace
            .as_ref()
            .map(|trace| trace.span(SpanKind::Endpoint, None));
        call.endpoint = finish.endpoint.as_ref().and_then(Span::id);
        if Instant::now() >= deadline {
            finish.result = Some(Outcome::Deadline);
            return Error::Deadline.into();
        }
        match catch_unwind(AssertUnwindSafe(|| self.service.run(call, body))) {
            Err(_) => Error::Internal.into(),
            Ok(Reply::Now(response)) => response,
            Ok(Reply::Later(work)) => {
                match timeout_at(deadline, AssertUnwindSafe(work).catch_unwind()).await {
                    Ok(Ok(response)) => response,
                    Ok(Err(_)) => Error::Internal.into(),
                    Err(_) => {
                        finish.result = Some(Outcome::Deadline);
                        Error::Deadline.into()
                    }
                }
            }
        }
    }

    fn response(
        &self,
        app: AppResponse,
        mut finish: Finish,
        head_only: bool,
        close: bool,
    ) -> Response<TcpBody> {
        let AppResponse {
            status,
            headers,
            mut body,
            mut parts,
        } = app;
        let events = headers
            .iter()
            .any(|(name, value)| *name == CONTENT_TYPE && value == "text/event-stream");
        if head_only
            || status.is_informational()
            || status == StatusCode::NO_CONTENT
            || status == StatusCode::NOT_MODIFIED
        {
            body.clear();
            parts = None;
        }
        if parts.is_none() {
            finish.endpoint.take();
        }
        finish.status = Some(status);
        if let Some(record) = finish.record.as_mut() {
            record.response_status(status.as_u16());
            finish.writing = Some(record.trace().span(SpanKind::Response, None));
        }
        let is_empty = body.is_empty() && parts.is_none();
        if is_empty {
            finish.handled();
        }
        let stream = parts.map(|parts| Stream {
            parts,
            heartbeat: self.limits.idle_timeout / 3,
            quiet: Box::pin(sleep_until(Instant::now() + self.limits.idle_timeout / 3)),
            expires: events
                .then(|| Box::pin(sleep_until(Instant::now() + Duration::from_secs(3600)))),
        });
        let mut response = Response::new(TcpBody {
            first: body,
            stream,
            finish: Some(finish),
        });
        *response.status_mut() = status;
        for (name, value) in headers {
            response.headers_mut().append(name, value);
        }
        response.headers_mut().insert(ALT_SVC, self.alt_svc.clone());
        if close {
            response
                .headers_mut()
                .insert(CONNECTION, HeaderValue::from_static("close"));
        }
        response
    }
}

struct Finish {
    counters: Arc<Counters>,
    entered: bool,
    sent: bool,
    shed: bool,
    status: Option<StatusCode>,
    result: Option<Outcome>,
    record: Option<PulseRequest>,
    endpoint: Option<Span>,
    writing: Option<Span>,
    permits: [Option<Permit>; 2],
    session: Option<Seat>,
    authenticated: Option<Seat>,
}

impl Finish {
    fn new(counters: Arc<Counters>, record: Option<PulseRequest>) -> Self {
        Self {
            counters,
            entered: false,
            sent: false,
            shed: false,
            status: None,
            result: None,
            record,
            endpoint: None,
            writing: None,
            permits: [None, None],
            session: None,
            authenticated: None,
        }
    }

    fn enter(&mut self, max: usize) -> bool {
        let admission = self
            .counters
            .in_flight
            .try_update(Relaxed, Relaxed, |n| (n < max).then(|| n + 1));
        let in_flight = match admission {
            Ok(previous) => {
                self.entered = true;
                previous + 1
            }
            Err(current) => current,
        };
        if let Some(record) = self.record.as_mut() {
            let memory = self.counters.memory_bytes.load(Relaxed);
            record.resources((memory != 0).then_some(memory), in_flight);
        }
        self.entered
    }

    fn refused(&mut self, status: StatusCode) {
        self.shed = matches!(
            status,
            StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE
        );
    }

    fn handled(&mut self) {
        self.sent = true;
        self.result.get_or_insert(match self.status {
            Some(status) if status.is_client_error() || status.is_server_error() => Outcome::Error,
            _ => Outcome::Completed,
        });
    }
}

impl Drop for Finish {
    fn drop(&mut self) {
        if self.entered {
            self.counters.in_flight.fetch_sub(1, Relaxed);
        }
        let counter = if self.shed {
            Some(&self.counters.shed)
        } else if self.sent && !matches!(self.result, Some(Outcome::Cancelled)) {
            Some(&self.counters.served)
        } else {
            self.entered.then_some(&self.counters.cancelled)
        };
        if let Some(counter) = counter {
            counter.fetch_add(1, Relaxed);
        }
        self.writing.take();
        self.endpoint.take();
        if let Some(record) = self.record.take() {
            let outcome = if self.shed {
                Outcome::Overload
            } else {
                self.result.unwrap_or(Outcome::Cancelled)
            };
            record.finish(self.status.map(|status| status.as_u16()), outcome);
        }
    }
}

struct Stream {
    parts: Parts,
    heartbeat: Duration,
    quiet: Pin<Box<Sleep>>,
    expires: Option<Pin<Box<Sleep>>>,
}

pub(crate) struct TcpBody {
    first: Bytes,
    stream: Option<Stream>,
    finish: Option<Finish>,
}

impl TcpBody {
    /// A small standalone response, for example a listener's upgrade refusal.
    pub(crate) fn full(first: Bytes) -> Self {
        Self {
            first,
            stream: None,
            finish: None,
        }
    }
}

#[derive(Debug)]
pub(crate) enum BodyFailure {
    Source,
    Deadline,
}

impl fmt::Display for BodyFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Source => "response stream failed",
            Self::Deadline => "response stream expired",
        })
    }
}

impl std::error::Error for BodyFailure {}

impl Body for TcpBody {
    type Data = Bytes;
    type Error = BodyFailure;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, BodyFailure>>> {
        let this = self.get_mut();
        if !this.first.is_empty() {
            let first = std::mem::take(&mut this.first);
            if this.stream.is_none()
                && let Some(finish) = &mut this.finish
            {
                finish.handled();
            }
            return Poll::Ready(Some(Ok(Frame::data(first))));
        }
        let Some(stream) = this.stream.as_mut() else {
            return Poll::Ready(None);
        };
        let frame = stream.poll(cx);
        match frame {
            Poll::Ready(None) => {
                this.stream = None;
                if let Some(finish) = &mut this.finish {
                    finish.handled();
                }
            }
            Poll::Ready(Some(Err(ref error))) => {
                this.stream = None;
                if let Some(finish) = &mut this.finish {
                    finish.result = Some(match error {
                        BodyFailure::Source => Outcome::Error,
                        BodyFailure::Deadline => Outcome::Deadline,
                    });
                }
            }
            _ => {}
        }
        frame
    }

    fn is_end_stream(&self) -> bool {
        self.first.is_empty() && self.stream.is_none()
    }

    fn size_hint(&self) -> SizeHint {
        if self.stream.is_some() {
            SizeHint::default()
        } else {
            SizeHint::with_exact(self.first.len() as u64)
        }
    }
}

impl Stream {
    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, BodyFailure>>> {
        if self
            .expires
            .as_mut()
            .is_some_and(|sleep| sleep.as_mut().poll(cx).is_ready())
        {
            return Poll::Ready(Some(Err(BodyFailure::Deadline)));
        }
        let next = catch_unwind(AssertUnwindSafe(|| pin!(self.parts.next()).poll(cx)));
        match next {
            Ok(Poll::Ready(Some(Ok(bytes)))) => {
                self.quiet.as_mut().reset(Instant::now() + self.heartbeat);
                Poll::Ready(Some(Ok(Frame::data(bytes))))
            }
            Ok(Poll::Ready(None)) => Poll::Ready(None),
            Ok(Poll::Ready(Some(Err(_)))) | Err(_) => Poll::Ready(Some(Err(BodyFailure::Source))),
            Ok(Poll::Pending) if self.quiet.as_mut().poll(cx).is_ready() => {
                self.quiet.as_mut().reset(Instant::now() + self.heartbeat);
                Poll::Ready(Some(Ok(Frame::data(self.parts.quiet.clone()))))
            }
            Ok(Poll::Pending) => Poll::Pending,
        }
    }
}

fn header_size_fits(head: &http::request::Parts, max: u64) -> bool {
    let base = head.method.as_str().len()
        + head
            .uri
            .path_and_query()
            .map_or(0, |uri| uri.as_str().len());
    let size = head.headers.iter().fold(base, |size, (name, value)| {
        size.saturating_add(name.as_str().len() + value.as_bytes().len() + 4)
    });
    size as u64 <= max
}

/// Check headers exposed by the protocol driver. The HTTP/1 parser separately
/// checks wire headers that the driver can normalize.
fn content_length(version: Version, headers: &HeaderMap) -> Result<Option<u64>, ()> {
    let mut lengths = headers.get_all(CONTENT_LENGTH).iter();
    let mut codings = headers.get_all(TRANSFER_ENCODING).iter();
    let value = lengths.next();
    if lengths.next().is_some() {
        return Err(());
    }
    if let Some(coding) = codings.next()
        && (version != Version::HTTP_11
            || value.is_some()
            || codings.next().is_some()
            || !coding.as_bytes().eq_ignore_ascii_case(b"chunked"))
    {
        return Err(());
    }
    value
        .map(|value| {
            let text = value.to_str().map_err(|_| ())?;
            if text.is_empty() || !text.bytes().all(|digit| digit.is_ascii_digit()) {
                return Err(());
            }
            text.parse().map_err(|_| ())
        })
        .transpose()
}

#[derive(Debug)]
enum ReadError {
    Gone,
    Refuse(Error),
}

async fn read_body(
    incoming: &mut (impl Body<Data = Bytes> + Unpin),
    rule: BodyRule,
    declared: Option<u64>,
    max: usize,
) -> Result<Bytes, ReadError> {
    let (max, too_large) = match rule {
        BodyRule::Allowed => (max, Error::BodyTooLarge),
        BodyRule::Forbidden => (0, Error::BadRequest),
    };
    if declared.is_some_and(|n| n > max as u64) {
        return Err(ReadError::Refuse(too_large));
    }
    let mut first = Bytes::new();
    let mut many = BytesMut::new();
    while let Some(frame) = incoming.frame().await {
        let frame = frame.map_err(|_| ReadError::Gone)?;
        let chunk = frame
            .into_data()
            .map_err(|_| ReadError::Refuse(Error::BadRequest))?;
        let size = first
            .len()
            .saturating_add(many.len())
            .saturating_add(chunk.len());
        if size > max {
            return Err(ReadError::Refuse(too_large));
        }
        if !many.is_empty() {
            many.extend_from_slice(&chunk);
        } else if first.is_empty() {
            first = chunk;
        } else {
            many.extend_from_slice(&first);
            many.extend_from_slice(&chunk);
            first.clear();
        }
    }
    let body = if many.is_empty() {
        first
    } else {
        many.freeze()
    };
    if declared.is_some_and(|n| n != body.len() as u64) {
        return Err(ReadError::Refuse(Error::BadRequest));
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;
    use std::sync::atomic::AtomicBool;

    use futures_util::stream;
    use http_body_util::StreamBody;
    use v2_core::{App, Route};

    use super::*;

    fn chunks(values: &[&'static [u8]]) -> impl Body<Data = Bytes> + Unpin {
        StreamBody::new(stream::iter(values.iter().map(|&value| {
            Ok::<_, Infallible>(Frame::data(Bytes::from_static(value)))
        })))
    }

    #[tokio::test]
    async fn body_collection_orders_chunks_and_applies_limit() {
        assert_eq!(
            read_body(
                &mut chunks(&[b"one", b"two", b"three", b"four"]),
                BodyRule::Allowed,
                Some(15),
                15
            )
            .await
            .unwrap(),
            b"onetwothreefour"[..],
        );
        assert!(matches!(
            read_body(&mut chunks(&[b"long", b"body"]), BodyRule::Allowed, None, 4).await,
            Err(ReadError::Refuse(Error::BodyTooLarge))
        ));
        assert!(matches!(
            read_body(&mut chunks(&[b"body"]), BodyRule::Forbidden, Some(4), 10).await,
            Err(ReadError::Refuse(Error::BadRequest))
        ));
    }

    #[test]
    fn request_content_length_is_exact() {
        let mut headers = HeaderMap::new();
        assert_eq!(content_length(Version::HTTP_2, &headers), Ok(None));
        headers.insert(CONTENT_LENGTH, HeaderValue::from_static("27"));
        assert_eq!(content_length(Version::HTTP_2, &headers), Ok(Some(27)));
        headers.append(CONTENT_LENGTH, HeaderValue::from_static("27"));
        assert_eq!(content_length(Version::HTTP_2, &headers), Err(()));
        headers.clear();
        headers.insert(TRANSFER_ENCODING, HeaderValue::from_static("chunked"));
        assert_eq!(content_length(Version::HTTP_11, &headers), Ok(None));
        assert_eq!(content_length(Version::HTTP_2, &headers), Err(()));
    }

    #[tokio::test]
    async fn admission_lasts_until_stream_finishes_or_is_dropped() {
        struct Source(Arc<AtomicBool>);
        impl Source {
            fn is_closed(&self) -> bool {
                self.0.load(Relaxed)
            }
        }
        impl Drop for Source {
            fn drop(&mut self) {
                self.0.store(true, Relaxed);
            }
        }

        let app = Arc::new(
            App::new(vec![Route::new(Method::GET, "/", |_, _| {
                Reply::Now(AppResponse::json(b"1".to_vec()))
            })])
            .unwrap(),
        );
        let requests = TcpRequests::new(app, Limits::default(), 8443);
        let closed = Arc::new(AtomicBool::new(false));
        let source = Source(closed.clone());
        let parts = Parts::new(Bytes::from_static(b"\n"), move |_| {
            assert!(!source.is_closed());
            Poll::Pending
        });
        let mut flight = Finish::new(requests.counters.clone(), None);
        assert!(flight.enter(1));
        let reply = requests.response(
            AppResponse::empty(StatusCode::OK).parts(parts),
            flight,
            false,
            false,
        );
        assert_eq!(reply.headers()[ALT_SVC], "h3=\":8443\"; ma=86400");
        assert_eq!(requests.stats().in_flight, 1);
        assert!(!closed.load(Relaxed));
        drop(reply);
        assert!(closed.load(Relaxed));
        assert_eq!(requests.stats().in_flight, 0);
        assert_eq!(requests.stats().cancelled, 1);

        let mut flight = Finish::new(requests.counters.clone(), None);
        assert!(flight.enter(1));
        let response = requests.response(AppResponse::json(b"42".to_vec()), flight, false, false);
        assert_eq!(
            response.into_body().collect().await.unwrap().to_bytes(),
            "42"
        );
        assert_eq!(requests.stats().served, 1);
    }
}
