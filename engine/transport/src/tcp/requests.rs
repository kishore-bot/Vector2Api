//! Dispatch HTTP requests from the TCP listeners through the normal application.

use std::net::IpAddr;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use bytes::Bytes;
use futures_util::FutureExt;
use http_body_util::BodyExt;
use http::header::{ALT_SVC, CONNECTION, CONTENT_TYPE};
use http::request::Parts as RequestHead;
use http::{HeaderMap, HeaderName, HeaderValue, Method, Request, Response, StatusCode, Version};
use hyper::body::{Body, Incoming};
use tokio::time::{Instant, timeout_at};
use v2_core::pulse::{Outcome, Pulse, Span, SpanKind, Trace};
use v2_core::{Error, Response as AppResponse};
use v2_runtime::{Asked, BodyFault, BodyPieces, Call, Head, Reply, Service};
use v2_security::edge::add_missing;

use super::body::{Stream, TcpBody, Trailed};
use super::finish::{Counters, Finish};
use super::read::{ReadError, content_length, header_size_fits, read_body};
use crate::finishing;
use crate::flowing;
use crate::protocol::CallProtocol;
use crate::session::{Claim, Sessions};
use crate::{Limits, Stats};

/// A stream of events ends after this time. The client opens a new one.
const EVENTS_LIFETIME: Duration = Duration::from_secs(3600);

#[derive(Clone)]
pub(crate) struct TcpRequests {
    pub(super) service: Arc<dyn Service>,
    pub(super) limits: Limits,
    alt_svc: HeaderValue,
    pub(super) counters: Arc<Counters>,
    events: Arc<OnceLock<Arc<Sessions>>>,
    authenticated: Arc<Sessions>,
    protocols: Arc<[Arc<dyn CallProtocol>]>,
}

impl TcpRequests {
    pub(crate) fn new(
        service: Arc<dyn Service>,
        limits: Limits,
        udp_port: u16,
        protocols: Vec<Arc<dyn CallProtocol>>,
    ) -> Self {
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
            protocols: protocols.into(),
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

    pub(crate) fn format_error(&self, response: AppResponse) -> AppResponse {
        self.service.format_error(response)
    }

    pub(crate) async fn respond(&self, req: Request<Incoming>, peer: IpAddr) -> Response<TcpBody> {
        let (head, mut incoming) = req.into_parts();
        let asked = self.service.asked(&head.method, &head.headers);
        if let Some(protocol) = self.protocols.iter().find(|protocol| protocol.takes(&head))
            && !asked.as_ref().is_some_and(Asked::is_preflight)
        {
            return self.speak(&**protocol, head, incoming, peer, asked).await;
        }
        let mut deadline = Instant::now() + self.limits.request_deadline;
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
            self.dispatch(&head, &mut incoming, declared, &mut deadline, &mut finish, peer)
                .await
        } else {
            Error::BadRequest.into()
        };
        let close = head.version != Version::HTTP_2 && !incoming.is_end_stream();
        let mut response = if response.status.is_client_error() || response.status.is_server_error()
        {
            let mut response = response;
            if response.refusal == 0 {
                response.refusal = finish.refusal;
            }
            self.service.format_error(response)
        } else {
            response
        };
        finishing::finish(&*self.service, asked, &mut response, deadline).await;
        self.response(response, finish, head.method == Method::HEAD, close)
    }

    async fn dispatch(
        &self,
        head: &RequestHead,
        incoming: &mut Incoming,
        declared: Option<u64>,
        deadline: &mut Instant,
        finish: &mut Finish,
        peer: IpAddr,
    ) -> AppResponse {
        let call = match self.admit(head, finish, peer) {
            Ok(call) => call,
            Err(refusal) => return refusal,
        };
        if call.request.as_ref().is_some_and(|request| request.flow) {
            // Boxed, so that other requests keep a small future.
            let response = Box::pin(self.flowing(call, incoming, declared, finish)).await;
            // The body may have taken long: what is left to do gets its own time.
            *deadline = Instant::now() + self.limits.request_deadline;
            return response;
        }
        let deadline = *deadline;
        let result = {
            let _span = call
                .trace
                .as_ref()
                .map(|trace| trace.span(SpanKind::Body, None));
            timeout_at(
                deadline,
                read_body(incoming, call.body, declared, self.limits.max_body_bytes.min(call.max_body)),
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
        self.execute(call, body, deadline, finish).await
    }

    /// Runs a route that reads its body in pieces.
    async fn flowing(
        &self,
        mut call: Call,
        incoming: &mut Incoming,
        declared: Option<u64>,
        finish: &mut Finish,
    ) -> AppResponse {
        let (pieces, demands) = BodyPieces::channel();
        if let Some(request) = call.request.as_mut() {
            request.pieces = Some(pieces);
        }
        let limits = flowing::Limits { max: call.max_body, declared, patience: self.limits.request_deadline };
        finish.endpoint = call.trace.as_ref().map(|trace| trace.span(SpanKind::Endpoint, None));
        call.endpoint = finish.endpoint.as_ref().and_then(Span::id);
        let work = match catch_unwind(AssertUnwindSafe(|| self.service.run(call, Bytes::new()))) {
            Err(_) => return Error::Internal.into(),
            Ok(Reply::Now(response)) => return self.claim(response, finish),
            Ok(Reply::Later(work)) => work,
        };
        let work = async { AssertUnwindSafe(work).catch_unwind().await.unwrap_or_else(|_| Error::Internal.into()) };
        let flowed = flowing::pump(work, &mut TcpSource(incoming), demands, limits).await;
        match flowed.fault {
            Some(BodyFault::Slow) => finish.result = Some(Outcome::Deadline),
            Some(BodyFault::Gone) => finish.result = Some(Outcome::Cancelled),
            _ => {}
        }
        self.claim(flowed.response, finish)
    }

    fn admit(
        &self,
        head: &RequestHead,
        finish: &mut Finish,
        peer: IpAddr,
    ) -> Result<Call, AppResponse> {
        let view = Head {
            method: &head.method,
            path: head.uri.path(),
            query: head.uri.query().unwrap_or(""),
            headers: &head.headers,
            peer: Some(peer),
        };
        let admitted = self.step(finish, |trace, admission| match trace {
            None => self.service.admit(&view),
            Some(trace) => self.service.admit_traced(&view, trace, admission),
        });
        finish.refusal = admitted.as_ref().map_or(0, |call| self.service.refusal_of(call));
        self.seat(admitted, finish)
    }

    /// Runs one admission step. With Pulse on, the step is an admission span.
    fn step<T>(
        &self,
        finish: &Finish,
        check: impl FnOnce(Option<&Arc<Trace>>, Option<u16>) -> Result<T, AppResponse>,
    ) -> Result<T, AppResponse> {
        let trace = finish.record.as_ref().map(|record| record.trace().clone());
        catch_unwind(AssertUnwindSafe(|| match &trace {
            None => check(None, None),
            Some(trace) => {
                let span = trace.span(SpanKind::Admission, None);
                check(Some(trace), span.id())
            }
        }))
        .unwrap_or_else(|_| Err(Error::Internal.into()))
    }

    /// Admits a call by the declared path of its route, before its body is
    /// read. Its path values come from the body.
    pub(super) fn admit_early(
        &self,
        method: &Method,
        path: &str,
        headers: &HeaderMap,
        finish: &mut Finish,
        peer: IpAddr,
    ) -> Result<Call, AppResponse> {
        let view = Head {
            method,
            path,
            query: "",
            headers,
            peer: Some(peer),
        };
        let admitted = self.step(finish, |trace, admission| {
            self.service.admit_early(&view, trace, admission)
        });
        self.seat(admitted, finish)
    }

    /// Admits, runs and counts one call that a protocol took out of a request.
    pub(super) async fn whole_call(
        &self,
        head: &RequestHead,
        body: Bytes,
        deadline: Instant,
        peer: IpAddr,
    ) -> AppResponse {
        let mut finish = Finish::new(
            self.counters.clone(),
            self.service.pulse().map(Pulse::start),
        );
        let response = if finish.enter(self.limits.max_inflight) {
            match self.admit(head, &mut finish, peer) {
                Ok(call) => self.execute(call, body, deadline, &mut finish).await,
                Err(refusal) => refusal,
            }
        } else {
            finish.shed = true;
            Error::Busy.into()
        };
        finish.status = Some(response.status);
        finish.handled();
        response
    }

    /// Reads the values of a call admitted by `admit_early`, once the protocol
    /// has decoded its body into a request.
    pub(super) fn admit_late(
        &self,
        call: Call,
        head: &RequestHead,
        finish: &mut Finish,
        peer: IpAddr,
    ) -> Result<Call, AppResponse> {
        let view = Head {
            method: &head.method,
            path: head.uri.path(),
            query: head.uri.query().unwrap_or(""),
            headers: &head.headers,
            peer: Some(peer),
        };
        let admitted = self.step(finish, |trace, admission| {
            self.service.admit_late(call, &view, trace, admission)
        });
        admitted.inspect_err(|refusal| finish.refused(refusal.status))
    }

    /// The checks after a successful admission: places, shedding and seats.
    fn seat(
        &self,
        admitted: Result<Call, AppResponse>,
        finish: &mut Finish,
    ) -> Result<Call, AppResponse> {
        let mut call = match admitted {
            Err(refusal) => {
                finish.refused(refusal.status);
                return Err(refusal);
            }
            Ok(call) => call,
        };
        finish.permits = std::mem::take(&mut call.permits);
        finish.adaptive_permit = call.adaptive_permit.take();
        let max = self.limits.max_inflight;
        let memory = self.counters.memory_bytes.load(Relaxed);
        if !call.essential
            && (self.counters.in_flight.load(Relaxed) > max - max / 16
                || self.limits.max_memory.is_some_and(|limit| memory > limit))
        {
            finish.shed = true;
            return Err(Error::Busy.into());
        }
        if call.live_body {
            let sessions = self
                .events
                .get_or_init(|| Arc::new(Sessions::of(&self.limits)));
            finish.live_body = Some(sessions.claim(&call));
        }
        if call.events {
            let sessions = self
                .events
                .get_or_init(|| Arc::new(Sessions::of(&self.limits)));
            match sessions.enter(&call) {
                Ok(seat) => finish.session = Some(seat),
                Err(refusal) => {
                    finish.refused(refusal.status);
                    return Err(refusal);
                }
            }
        }
        if call.caller.is_some() || call.identity.is_some() {
            match self.authenticated.enter(&call) {
                Ok(seat) => finish.authenticated = Some(seat),
                Err(refusal) => {
                    finish.refused(refusal.status);
                    return Err(refusal);
                }
            }
        }
        Ok(call)
    }

    pub(super) async fn execute(
        &self,
        mut call: Call,
        body: Bytes,
        deadline: Instant,
        finish: &mut Finish,
    ) -> AppResponse {
        finish.endpoint = call
            .trace
            .as_ref()
            .map(|trace| trace.span(SpanKind::Endpoint, None));
        call.endpoint = finish.endpoint.as_ref().and_then(Span::id);
        if Instant::now() >= deadline {
            finish.result = Some(Outcome::Deadline);
            return Error::Deadline.into();
        }
        let response = match catch_unwind(AssertUnwindSafe(|| self.service.run(call, body))) {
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
        };
        self.claim(response, finish)
    }

    /// The seat of `max_live` for an answer whose body stays open.
    fn claim(&self, response: AppResponse, finish: &mut Finish) -> AppResponse {
        match finish.live_body.take().filter(|_| response.stays_open()).map(Claim::take) {
            None => response,
            Some(Ok(seat)) => {
                finish.session = Some(seat);
                response
            }
            // The body is dropped with the answer it was in, which closes its source.
            Some(Err(refusal)) => {
                finish.refused(refusal.status);
                refusal
            }
        }
    }

    pub(super) fn response(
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
            refusal: _,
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
        let limit = events.then_some(EVENTS_LIFETIME);
        let stream = parts.map(|parts| Stream::new(parts, self.limits.idle_timeout / 3, limit));
        self.head(
            status,
            headers,
            TcpBody::answer(body, stream, finish),
            close,
        )
    }

    /// An answer of a protocol that ends with trailers.
    pub(super) fn trailed(
        &self,
        app: AppResponse,
        trailed: Trailed,
        mut finish: Finish,
        close: bool,
    ) -> Response<TcpBody> {
        finish.status = Some(app.status);
        if let Some(record) = &mut finish.record {
            record.response_status(app.status.as_u16());
            finish.writing = Some(record.trace().span(SpanKind::Response, None));
        }
        let body = TcpBody::trailed(app.body, trailed, finish);
        self.head(app.status, app.headers, body, close)
    }

    fn head(
        &self,
        status: StatusCode,
        headers: Vec<(HeaderName, HeaderValue)>,
        body: TcpBody,
        close: bool,
    ) -> Response<TcpBody> {
        let mut response = Response::new(body);
        *response.status_mut() = status;
        for (name, value) in headers {
            response.headers_mut().append(name, value);
        }
        add_missing(response.headers_mut(), self.service.default_headers());
        response.headers_mut().insert(ALT_SVC, self.alt_svc.clone());
        if close {
            response
                .headers_mut()
                .insert(CONNECTION, HeaderValue::from_static("close"));
        }
        response
    }
}

/// The body of a TCP request, for a route that reads it in pieces.
struct TcpSource<'a>(&'a mut Incoming);

impl flowing::Source for TcpSource<'_> {
    async fn piece(&mut self) -> Result<Option<Bytes>, BodyFault> {
        match self.0.frame().await {
            None => Ok(None),
            Some(Err(_)) => Err(BodyFault::Gone),
            // Trailers are refused, as for a body that is read whole.
            Some(Ok(frame)) => frame.into_data().map(Some).map_err(|_| BodyFault::Bad),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;
    use std::task::Poll;

    use http_body_util::BodyExt;
    use v2_core::Parts;
    use v2_runtime::{App, Route};

    use super::*;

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
        let requests = TcpRequests::new(app, Limits::default(), 8443, Vec::new());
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
