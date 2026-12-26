//! gRPC over HTTP/2. Each RPC runs an existing route of the application.

mod codec;
mod wire;

use std::sync::{Arc, Mutex, PoisonError};
use std::task::Poll;

use bytes::Bytes;
use http::header::{ACCEPT, CONTENT_LENGTH, CONTENT_TYPE, TRANSFER_ENCODING};
use http::request::Parts as RequestHead;
use http::{HeaderValue, StatusCode, Version};
use v2_core::pulse::Outcome;
use v2_core::{Broken, Parts, Response};
use v2_transport::protocol::{Answer, CallProtocol, Ending, Exchange, ReadFailure, Work};

use self::codec::GrpcMethod;
pub use self::codec::{GrpcConfigError, GrpcMethodSpec, GrpcPlan};
use self::wire::{GrpcStatus, is_grpc, request_timeout, validate_request};

/// Bytes before a message: a flag and the length.
const PREFIX: usize = 5;

impl CallProtocol for GrpcPlan {
    fn takes(&self, head: &RequestHead) -> bool {
        head.version == Version::HTTP_2 && is_grpc(&head.headers)
    }

    fn refuse(&self, status: StatusCode) -> Answer {
        end_with(match status {
            StatusCode::INTERNAL_SERVER_ERROR => GrpcStatus::Internal,
            _ => GrpcStatus::ResourceExhausted,
        })
    }

    fn answer<'a>(&'a self, head: RequestHead, exchange: &'a mut Exchange<'_>) -> Work<'a, Answer> {
        Box::pin(async move { self.call(head, exchange).await.unwrap_or_else(end_with) })
    }
}

impl GrpcPlan {
    async fn call(
        &self,
        mut head: RequestHead,
        exchange: &mut Exchange<'_>,
    ) -> Result<Answer, GrpcStatus> {
        let max = exchange.limits().max_body_bytes;
        validate_request(&head)?;
        if let Some(time) = request_timeout(&head.headers)? {
            exchange.shorten_deadline(time);
        }
        let method = self
            .method(head.uri.path())
            .ok_or(GrpcStatus::Unimplemented)?;
        if std::time::Instant::now() >= exchange.deadline() {
            return Err(GrpcStatus::DeadlineExceeded);
        }
        let (http_method, path) = method.route();
        let call = exchange
            .admit_early(http_method, path, &head.headers)
            .map_err(refused)?;
        let message = exchange
            .read_body(max.saturating_add(PREFIX))
            .await
            .map_err(|failure| match failure {
                ReadFailure::Gone => GrpcStatus::Cancelled,
                ReadFailure::TooLarge => GrpcStatus::ResourceExhausted,
                ReadFailure::Invalid => GrpcStatus::InvalidArgument,
                ReadFailure::Deadline => GrpcStatus::DeadlineExceeded,
            })?;
        let input = method.decode(message, max)?;
        head.method = input.method;
        head.uri = input.uri;
        head.headers.remove(CONTENT_LENGTH);
        head.headers.remove(TRANSFER_ENCODING);
        head.headers
            .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        head.headers
            .insert(ACCEPT, HeaderValue::from_static("application/x-ndjson"));
        if !exchange.head_fits(&head) {
            return Err(GrpcStatus::ResourceExhausted);
        }
        let call = exchange.admit_late(call, &head).map_err(refused)?;
        if call.body == v2_runtime::BodyRule::Forbidden && !input.body.is_empty() {
            return Err(GrpcStatus::InvalidArgument);
        }
        let response = exchange.run(call, input.body).await;
        if !response.status.is_success() {
            return Err(refused(response));
        }
        match response.parts {
            Some(_) if !method.streaming() => Err(GrpcStatus::Internal),
            Some(parts) => Ok(stream(method.clone(), parts, max)),
            None => Ok(answer(
                Response::empty(StatusCode::OK).body(method.encode(&response.body, max)?),
                GrpcStatus::Ok,
            )),
        }
    }
}

fn refused(response: Response) -> GrpcStatus {
    GrpcStatus::from_http(response.status)
}

fn end_with(status: GrpcStatus) -> Answer {
    answer(Response::empty(StatusCode::OK), status)
}

/// An answer that ends with `status`, unless the deadline comes first.
fn answer(response: Response, status: GrpcStatus) -> Answer {
    ending(response, move |ending| match (status, ending) {
        (GrpcStatus::Ok, Ending::Deadline) => GrpcStatus::DeadlineExceeded,
        (GrpcStatus::Ok, Ending::Failed) => GrpcStatus::Internal,
        _ => status,
    })
}

fn ending(
    response: Response,
    status: impl FnOnce(Ending) -> GrpcStatus + Send + 'static,
) -> Answer {
    Answer {
        response: response.header(CONTENT_TYPE, HeaderValue::from_static("application/grpc")),
        outcome: None,
        end: Some(Box::new(move |ending| {
            let status = status(ending);
            (status.metadata(), status.outcome())
        })),
    }
}

/// Every line of the route's NDJSON becomes one message.
fn stream(method: GrpcMethod, mut lines: Parts, max: usize) -> Answer {
    // Why a line could not be sent. Read once, by the trailers.
    let reason = Arc::new(Mutex::new(GrpcStatus::Internal));
    let failed = reason.clone();
    let mut pending = Bytes::new();
    let messages = Parts::new(Bytes::new(), move |cx| {
        while pending.is_empty() {
            match lines.poll_next(cx) {
                Poll::Ready(Some(Ok(part))) => pending = part,
                other => return other,
            }
        }
        let Some(end) = pending.iter().position(|byte| *byte == b'\n') else {
            return Poll::Ready(Some(Err(Broken)));
        };
        let line = pending.split_to(end + 1);
        Poll::Ready(Some(method.encode(&line[..end], max).map_err(|status| {
            *failed.lock().unwrap_or_else(PoisonError::into_inner) = status;
            Broken
        })))
    });
    ending(
        Response::empty(StatusCode::OK).parts(messages),
        move |ending| match ending {
            Ending::Whole => GrpcStatus::Ok,
            Ending::Deadline => GrpcStatus::DeadlineExceeded,
            Ending::Failed => *reason.lock().unwrap_or_else(PoisonError::into_inner),
        },
    )
}

impl GrpcStatus {
    fn outcome(self) -> Outcome {
        match self {
            Self::Ok => Outcome::Completed,
            Self::DeadlineExceeded => Outcome::Deadline,
            Self::ResourceExhausted => Outcome::Overload,
            Self::Cancelled => Outcome::Cancelled,
            _ => Outcome::Error,
        }
    }
}
