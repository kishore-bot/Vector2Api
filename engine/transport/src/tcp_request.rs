//! Dispatch HTTP requests from the TCP listeners through the normal application.

use std::fmt;
use std::future::Future;
use std::net::IpAddr;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::{Pin, pin};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicU64, AtomicUsize};
use std::sync::{Arc, Mutex, OnceLock};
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
use v2_core::pulse::{Outcome, Pulse, Request as PulseRequest, Span, SpanKind, Trace};
use v2_core::{Error, Parts, Response as AppResponse};
use v2_runtime::{BodyRule, Head, Reply, Service};
use v2_security::AdaptivePermit;
use v2_security::edge::add_missing;

use crate::graph_http::{self, GraphqlFailure, GraphqlPlan, GraphqlResult};
use crate::grpc::{self, GrpcMethod, GrpcPlan, GrpcStatus};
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
    grpc: Option<Arc<GrpcPlan>>,
    graphql: Option<Arc<GraphqlPlan>>,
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
            grpc: None,
            graphql: None,
        }
    }

    pub(crate) fn with_grpc(mut self, grpc: Option<GrpcPlan>) -> Self {
        self.grpc = grpc.map(Arc::new);
        self
    }

    pub(crate) fn with_graphql(mut self, graphql: Option<GraphqlPlan>) -> Self {
        self.graphql = graphql.map(Arc::new);
        self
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
        if let Some(plan) = &self.graphql
            && req.uri().path() == "/graphql"
        {
            return self.respond_graphql(req, plan, peer).await;
        }
        if req.version() == Version::HTTP_2
            && let Some(plan) = &self.grpc
            && grpc::is_grpc(req.headers())
        {
            return self.respond_grpc(req, plan, peer).await;
        }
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
            self.dispatch(&head, &mut incoming, declared, deadline, &mut finish, peer)
                .await
        } else {
            Error::BadRequest.into()
        };
        let close = head.version != Version::HTTP_2 && !incoming.is_end_stream();
        let response = if response.status.is_client_error() || response.status.is_server_error() {
            self.service.format_error(response)
        } else {
            response
        };
        self.response(response, finish, head.method == Method::HEAD, close)
    }

    async fn respond_graphql(
        &self,
        request: Request<Incoming>,
        plan: &GraphqlPlan,
        peer: IpAddr,
    ) -> Response<TcpBody> {
        let deadline = Instant::now() + self.limits.request_deadline;
        let max = self.limits.max_body_bytes;
        let (head, mut input) = request.into_parts();
        let mut outer = Finish::new(
            self.counters.clone(),
            self.service.pulse().map(Pulse::start),
        );
        let result = async {
            if !outer.enter(self.limits.max_inflight) {
                outer.shed = true;
                return Err(GraphqlFailure::Overload);
            }
            if head.method != Method::POST
                || head.uri.query().is_some()
                || !graph_http::is_json(&head.headers)
            {
                return Err(GraphqlFailure::Validation);
            }
            if !header_size_fits(&head, self.limits.max_header_bytes) {
                return Err(GraphqlFailure::TooLarge);
            }
            let data = timeout_at(deadline, graph_http::read_document(&mut input, max))
                .await
                .map_err(|_| GraphqlFailure::Deadline)??;
            let prepared = plan.prepare(data, deadline, max).await?;
            let mut targets = Vec::with_capacity(prepared.calls.len());
            for call in &prepared.calls {
                let (method, uri) = plan.target(
                    call.index,
                    &call.values,
                    self.limits.max_header_bytes as usize,
                )?;
                let mut target = http::Request::new(());
                *target.method_mut() = method;
                *target.uri_mut() = uri;
                *target.version_mut() = head.version;
                if let Some(value) = head.headers.get(http::header::HOST) {
                    target
                        .headers_mut()
                        .insert(http::header::HOST, value.clone());
                }
                // The forwarding headers too: a trusted proxy names the client there.
                for field in [
                    "authorization",
                    "idempotency-key",
                    "x-forwarded-for",
                    "forwarded",
                ] {
                    for value in head.headers.get_all(field) {
                        target.headers_mut().append(field, value.clone());
                    }
                }
                target
                    .headers_mut()
                    .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
                let (target, ()) = target.into_parts();
                if !header_size_fits(&target, self.limits.max_header_bytes) {
                    return Err(GraphqlFailure::TooLarge);
                }
                targets.push(target);
            }
            outer.entered = false;
            self.counters.in_flight.fetch_sub(1, Relaxed);
            let mut replies = Vec::with_capacity(targets.len());
            let mut result_bytes = 0usize;
            for (target, input) in targets.into_iter().zip(prepared.calls) {
                if Instant::now() >= deadline {
                    return Err(GraphqlFailure::Deadline);
                }
                let mut finish = Finish::new(
                    self.counters.clone(),
                    self.service.pulse().map(Pulse::start),
                );
                let response = if !finish.enter(self.limits.max_inflight) {
                    finish.shed = true;
                    Error::Busy.into()
                } else {
                    match self.admit(&target, &mut finish, peer) {
                        Ok(call) => self.execute(call, input.body, deadline, &mut finish).await,
                        Err(refusal) => refusal,
                    }
                };
                finish.status = Some(response.status);
                finish.handled();
                let result = if response.status.is_success() && response.parts.is_none() {
                    result_bytes = result_bytes.saturating_add(response.body.len());
                    if result_bytes > max {
                        return Err(GraphqlFailure::TooLarge);
                    }
                    GraphqlResult {
                        code: None,
                        response: response.body,
                    }
                } else {
                    GraphqlResult {
                        code: Some(field_error_code(response.status).into()),
                        response: Bytes::new(),
                    }
                };
                replies.push(result);
            }
            plan.finish(prepared.finish, replies, deadline, max).await
        }
        .await;
        outer.result = Some(match result {
            Err(GraphqlFailure::Overload) => Outcome::Overload,
            Err(GraphqlFailure::Deadline) => Outcome::Deadline,
            Err(_) => Outcome::Error,
            Ok(_) => Outcome::Completed,
        });
        let response = match result {
            Ok(json) => AppResponse::empty(StatusCode::OK).body(json),
            Err(error) => {
                let code = error.code();
                AppResponse::empty(error.status()).body(format!(
                    r#"{{"errors":[{{"message":"{code}","extensions":{{"code":"{code}"}}}}]}}"#
                ))
            }
        }
        .header(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        self.response(
            response,
            outer,
            false,
            head.version != Version::HTTP_2 && !input.is_end_stream(),
        )
    }

    async fn respond_grpc(
        &self,
        request: Request<Incoming>,
        plan: &GrpcPlan,
        peer: IpAddr,
    ) -> Response<TcpBody> {
        let entered_at = Instant::now();
        let mut finish = Finish::new(
            self.counters.clone(),
            self.service.pulse().map(Pulse::start),
        );
        let mut deadline = entered_at + self.limits.request_deadline;
        let max = self.limits.max_body_bytes;
        let output = async {
            if !finish.enter(self.limits.max_inflight) {
                finish.shed = true;
                return Err(GrpcStatus::ResourceExhausted);
            }
            grpc::validate_request(&request)?;
            if let Some(sent) = grpc::request_timeout(request.headers())? {
                deadline = entered_at + sent.min(self.limits.request_deadline);
            }
            let (mut head, mut input) = request.into_parts();
            if !header_size_fits(&head, self.limits.max_header_bytes) {
                return Err(GrpcStatus::ResourceExhausted);
            }
            let method = plan
                .method(head.uri.path())
                .ok_or(GrpcStatus::Unimplemented)?;
            if Instant::now() >= deadline {
                return Err(GrpcStatus::DeadlineExceeded);
            }
            // The route, the caller and the limits are admitted before the
            // message is read, so a refused call costs no read and no decode.
            let call = self
                .admit_grpc(&head, method, &mut finish, peer)
                .map_err(|error| GrpcStatus::from_http(error.status))?;
            let message = timeout_at(deadline, grpc::read_message(&mut input, max))
                .await
                .map_err(|_| GrpcStatus::DeadlineExceeded)??;
            let input = method.decode(message, max)?;
            head.method = input.method;
            head.uri = input.uri;
            head.headers.remove(CONTENT_LENGTH);
            head.headers.remove(TRANSFER_ENCODING);
            head.headers
                .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
            head.headers.insert(
                http::header::ACCEPT,
                HeaderValue::from_static("application/x-ndjson"),
            );
            if !header_size_fits(&head, self.limits.max_header_bytes) {
                return Err(GrpcStatus::ResourceExhausted);
            }
            let call = self
                .admit_body(call, &head, &mut finish, peer)
                .map_err(|error| GrpcStatus::from_http(error.status))?;
            if call.body == BodyRule::Forbidden && !input.body.is_empty() {
                return Err(GrpcStatus::InvalidArgument);
            }
            let response = self.execute(call, input.body, deadline, &mut finish).await;
            if !response.status.is_success() {
                return Err(GrpcStatus::from_http(response.status));
            }
            if let Some(parts) = response.parts {
                if !method.streaming() {
                    return Err(GrpcStatus::Internal);
                }
                Ok((
                    Bytes::new(),
                    Some(GrpcStream::new(method.clone(), parts, deadline)),
                ))
            } else {
                Ok((method.encode(&response.body, max)?, None))
            }
        }
        .await;
        let (first, stream, status) = match output {
            Ok((first, stream)) => (first, stream, GrpcStatus::Ok),
            Err(status) => (Bytes::new(), None, status),
        };
        finish.status = Some(StatusCode::OK);
        if let Some(record) = &mut finish.record {
            record.response_status(StatusCode::OK.as_u16());
            finish.writing = Some(record.trace().span(SpanKind::Response, None));
        }
        let mut reply = Response::new(TcpBody {
            first,
            stream: None,
            rpc: Some(Box::new(GrpcBody {
                stream,
                pending: Bytes::new(),
                status,
                expires: Box::pin(sleep_until(deadline)),
                max,
            })),
            finish: Some(finish),
        });
        reply
            .headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static("application/grpc"));
        reply.headers_mut().insert(ALT_SVC, self.alt_svc.clone());
        add_missing(reply.headers_mut(), self.service.default_headers());
        reply
    }

    async fn dispatch(
        &self,
        head: &http::request::Parts,
        incoming: &mut Incoming,
        declared: Option<u64>,
        deadline: Instant,
        finish: &mut Finish,
        peer: IpAddr,
    ) -> AppResponse {
        let call = match self.admit(head, finish, peer) {
            Ok(call) => call,
            Err(refusal) => return refusal,
        };
        let result = {
            let _span = call
                .trace
                .as_ref()
                .map(|trace| trace.span(SpanKind::Body, None));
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
        self.execute(call, body, deadline, finish).await
    }

    fn admit(
        &self,
        head: &http::request::Parts,
        finish: &mut Finish,
        peer: IpAddr,
    ) -> Result<v2_runtime::Call, AppResponse> {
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

    /// Admits a gRPC call before its message is read. The route is found by
    /// its template, since its path values come from the message.
    fn admit_grpc(
        &self,
        head: &http::request::Parts,
        method: &GrpcMethod,
        finish: &mut Finish,
        peer: IpAddr,
    ) -> Result<v2_runtime::Call, AppResponse> {
        let (http_method, template) = method.route();
        let view = Head {
            method: http_method,
            path: template,
            query: "",
            headers: &head.headers,
            peer: Some(peer),
        };
        let admitted = self.step(finish, |trace, admission| {
            self.service.admit_early(&view, trace, admission)
        });
        self.seat(admitted, finish)
    }

    /// Reads the values of a gRPC call admitted by `admit_grpc`, once its
    /// message is decoded into the request.
    fn admit_body(
        &self,
        call: v2_runtime::Call,
        head: &http::request::Parts,
        finish: &mut Finish,
        peer: IpAddr,
    ) -> Result<v2_runtime::Call, AppResponse> {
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
        admitted: Result<v2_runtime::Call, AppResponse>,
        finish: &mut Finish,
    ) -> Result<v2_runtime::Call, AppResponse> {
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

    async fn execute(
        &self,
        mut call: v2_runtime::Call,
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
            rpc: None,
        });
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
    adaptive_permit: Option<AdaptivePermit>,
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
            adaptive_permit: None,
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
    rpc: Option<Box<GrpcBody>>,
}

impl TcpBody {
    /// A small standalone response, for example a listener's upgrade refusal.
    pub(crate) fn full(first: Bytes) -> Self {
        Self {
            first,
            stream: None,
            finish: None,
            rpc: None,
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
        if let Some(body) = this.rpc.as_mut() {
            let next = body.poll(cx, &mut this.first);
            if matches!(&next, Poll::Ready(Some(Ok(frame))) if frame.is_trailers()) {
                let outcome = match body.status {
                    GrpcStatus::Ok => Outcome::Completed,
                    GrpcStatus::DeadlineExceeded => Outcome::Deadline,
                    GrpcStatus::ResourceExhausted => Outcome::Overload,
                    GrpcStatus::Cancelled => Outcome::Cancelled,
                    _ => Outcome::Error,
                };
                this.rpc = None;
                if let Some(finish) = &mut this.finish {
                    finish.result = Some(outcome);
                    finish.handled();
                }
            }
            return next;
        }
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
        self.first.is_empty() && self.stream.is_none() && self.rpc.is_none()
    }

    fn size_hint(&self) -> SizeHint {
        if self.stream.is_some() || self.rpc.is_some() {
            SizeHint::default()
        } else {
            SizeHint::with_exact(self.first.len() as u64)
        }
    }
}

struct GrpcBody {
    stream: Option<GrpcStream>,
    pending: Bytes,
    status: GrpcStatus,
    expires: Pin<Box<Sleep>>,
    max: usize,
}

impl GrpcBody {
    fn poll(
        &mut self,
        cx: &mut Context<'_>,
        first: &mut Bytes,
    ) -> Poll<Option<Result<Frame<Bytes>, BodyFailure>>> {
        if self.status == GrpcStatus::Ok && self.expires.as_mut().poll(cx).is_ready() {
            self.status = GrpcStatus::DeadlineExceeded;
        }
        if self.status == GrpcStatus::Ok && !first.is_empty() {
            return Poll::Ready(Some(Ok(Frame::data(std::mem::take(first)))));
        }
        if self.status == GrpcStatus::Ok
            && let Some(stream) = self.stream.as_mut()
        {
            if self.pending.is_empty() {
                match catch_unwind(AssertUnwindSafe(|| stream.poll(cx))) {
                    Ok(Poll::Pending) => return Poll::Pending,
                    Ok(Poll::Ready(Some(Ok(bytes)))) => self.pending = bytes,
                    Ok(Poll::Ready(None)) => {}
                    Ok(Poll::Ready(Some(Err(_)))) | Err(_) => self.status = GrpcStatus::Internal,
                }
            }
            if !self.pending.is_empty() {
                if let Some(end) = self.pending.iter().position(|&byte| byte == b'\n') {
                    let line = self.pending.split_to(end + 1);
                    match stream.method.encode(&line[..end], self.max) {
                        Ok(bytes) => return Poll::Ready(Some(Ok(Frame::data(bytes)))),
                        Err(status) => self.status = status,
                    }
                } else {
                    self.status = GrpcStatus::Internal;
                }
            }
        }
        self.stream = None;
        self.pending.clear();
        first.clear();
        Poll::Ready(Some(Ok(Frame::trailers(self.status.metadata()))))
    }
}

struct GrpcStream {
    method: GrpcMethod,
    source: Arc<Mutex<Option<Parts>>>,
    expiry: tokio::task::JoinHandle<()>,
}

impl GrpcStream {
    fn new(method: GrpcMethod, source: Parts, deadline: Instant) -> Self {
        let source = Arc::new(Mutex::new(Some(source)));
        let timer_source = source.clone();
        // Flow-control backpressure can stop Hyper from polling the body.
        // Keep the operation deadline independent of the peer's credit.
        let expiry = tokio::spawn(async move {
            sleep_until(deadline).await;
            timer_source
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .take();
        });
        Self {
            method,
            source,
            expiry,
        }
    }

    fn poll(&self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, v2_core::Broken>>> {
        let mut source = self
            .source
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match source.as_mut() {
            Some(source) => pin!(source.next()).poll(cx),
            None => Poll::Ready(None),
        }
    }
}

impl Drop for GrpcStream {
    fn drop(&mut self) {
        self.expiry.abort();
        self.source
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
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
            Ok(Poll::Pending)
                if !self.parts.quiet.is_empty() && self.quiet.as_mut().poll(cx).is_ready() =>
            {
                self.quiet.as_mut().reset(Instant::now() + self.heartbeat);
                Poll::Ready(Some(Ok(Frame::data(self.parts.quiet.clone()))))
            }
            Ok(Poll::Pending) => Poll::Pending,
        }
    }
}

fn field_error_code(status: StatusCode) -> &'static str {
    match status {
        StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => "E_VALIDATION",
        StatusCode::UNAUTHORIZED => "E_UNAUTHORIZED",
        StatusCode::FORBIDDEN => "E_FORBIDDEN",
        StatusCode::NOT_FOUND => "E_NOT_FOUND",
        StatusCode::CONFLICT => "E_CONFLICT",
        StatusCode::PAYLOAD_TOO_LARGE => "E_TOO_LARGE",
        StatusCode::TOO_MANY_REQUESTS => "E_RATE_LIMIT",
        StatusCode::GATEWAY_TIMEOUT => "E_DEADLINE",
        StatusCode::SERVICE_UNAVAILABLE => "E_OVERLOAD",
        _ => "E_INTERNAL",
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
    use v2_runtime::{App, Route};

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
