//! GraphQL over `POST /graphql`. Each field runs an existing route.

mod operation_uri;
mod plan;

use bytes::Bytes;
use http::header::{AUTHORIZATION, CONTENT_TYPE, HOST};
use http::request::Parts as RequestHead;
use http::{HeaderName, HeaderValue, Method, Request, StatusCode};
use tokio::time::Instant;
use v2_core::Response;
use v2_core::pulse::Outcome;
use v2_transport::protocol::{Answer, CallProtocol, Exchange, ReadFailure, Work};

pub use self::plan::{
    GraphqlCall, GraphqlConfigError, GraphqlFailure, GraphqlFieldSpec, GraphqlFinish, GraphqlPlan,
    GraphqlPlanner, GraphqlPrepared, GraphqlResult,
};
use self::plan::{MAX_DOCUMENT, is_json};

/// Copied to each call. The forwarding headers too: a trusted proxy names the
/// client there.
const PASSED_ON: [HeaderName; 4] = [
    AUTHORIZATION,
    HeaderName::from_static("idempotency-key"),
    HeaderName::from_static("x-forwarded-for"),
    HeaderName::from_static("forwarded"),
];

impl CallProtocol for GraphqlPlan {
    fn takes(&self, head: &RequestHead) -> bool {
        head.uri.path() == "/graphql"
    }

    fn refuse(&self, status: StatusCode) -> Answer {
        failed(match status {
            StatusCode::SERVICE_UNAVAILABLE => GraphqlFailure::Overload,
            StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE => GraphqlFailure::TooLarge,
            _ => GraphqlFailure::Internal,
        })
    }

    fn answer<'a>(&'a self, head: RequestHead, exchange: &'a mut Exchange<'_>) -> Work<'a, Answer> {
        Box::pin(async move {
            match self.document(&head, exchange).await {
                Err(failure) => failed(failure),
                Ok(json) => Answer {
                    response: Response::json(json.into()),
                    outcome: Some(Outcome::Completed),
                    end: None,
                },
            }
        })
    }
}

impl GraphqlPlan {
    async fn document(
        &self,
        head: &RequestHead,
        exchange: &mut Exchange<'_>,
    ) -> Result<Bytes, GraphqlFailure> {
        let max = exchange.limits().max_body_bytes;
        let deadline = Instant::from_std(exchange.deadline());
        if head.method != Method::POST || head.uri.query().is_some() || !is_json(&head.headers) {
            return Err(GraphqlFailure::Validation);
        }
        let read = exchange.read_body(max.min(MAX_DOCUMENT)).await;
        let document = read.map_err(|failure| match failure {
            ReadFailure::TooLarge => GraphqlFailure::TooLarge,
            ReadFailure::Deadline => GraphqlFailure::Deadline,
            ReadFailure::Gone | ReadFailure::Invalid => GraphqlFailure::Validation,
        })?;
        let prepared = self.prepare(document, deadline, max).await?;
        let targets = prepared
            .calls
            .iter()
            .map(|call| self.head_of(call, head, exchange))
            .collect::<Result<Vec<_>, _>>()?;
        exchange.leave();
        let mut results = Vec::with_capacity(targets.len());
        let mut size = 0usize;
        for (target, call) in targets.into_iter().zip(prepared.calls) {
            if Instant::now() >= deadline {
                return Err(GraphqlFailure::Deadline);
            }
            let response = exchange.call(&target, call.body).await;
            let whole = response.status.is_success() && response.parts.is_none();
            results.push(if whole {
                size = size.saturating_add(response.body.len());
                if size > max {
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
            });
        }
        self.finish(prepared.finish, results, deadline, max).await
    }

    /// The request of one call, as the client would have sent it by itself.
    fn head_of(
        &self,
        call: &GraphqlCall,
        outer: &RequestHead,
        exchange: &Exchange<'_>,
    ) -> Result<RequestHead, GraphqlFailure> {
        let max_head = usize::try_from(exchange.limits().max_header_bytes).unwrap_or(usize::MAX);
        let (method, uri) = self.target(call.index, &call.values, max_head)?;
        let (mut head, ()) = Request::new(()).into_parts();
        head.method = method;
        head.uri = uri;
        head.version = outer.version;
        if let Some(host) = outer.headers.get(HOST) {
            head.headers.insert(HOST, host.clone());
        }
        for name in &PASSED_ON {
            for value in outer.headers.get_all(name) {
                head.headers.append(name, value.clone());
            }
        }
        head.headers
            .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        if !exchange.head_fits(&head) {
            return Err(GraphqlFailure::TooLarge);
        }
        Ok(head)
    }
}

fn failed(failure: GraphqlFailure) -> Answer {
    let code = failure.code();
    let body = format!(r#"{{"errors":[{{"message":"{code}","extensions":{{"code":"{code}"}}}}]}}"#);
    let mut response = Response::json(body.into_bytes());
    response.status = failure.status();
    Answer {
        response,
        outcome: Some(match failure {
            GraphqlFailure::Overload => Outcome::Overload,
            GraphqlFailure::Deadline => Outcome::Deadline,
            _ => Outcome::Error,
        }),
        end: None,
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
