//! The last step of an answer that goes to an HTTP client: CORS and compression, and the
//! watch over the caller of an answer that takes long.
//! Upgraded sessions and the calls of protocols do not pass here.

use std::sync::Arc;

use http::HeaderValue;
use http::header::{AUTHORIZATION, CACHE_CONTROL};
use tokio::time::{Instant, timeout_at};
use v2_core::Response;
use v2_runtime::{Asked, Head, Service};

use crate::watched;

/// Past `until` a waiting compression is dropped, and the answer goes out as it
/// is: a finished answer never becomes an error here. `caller`: the head of a request that
/// had a caller.
pub(crate) async fn finish(
    service: &Arc<dyn Service>,
    asked: Option<Asked>,
    response: &mut Response,
    until: Instant,
    caller: Option<Head<'_>>,
) {
    if let Some(asked) = asked
        && let Some(pending) = service.finish(asked, response)
    {
        let _ = timeout_at(until, pending.apply(response)).await;
    }
    if let Some(head) = caller {
        // Signed in by a cookie. A cache in between knows by the `Authorization` header that an
        // answer is for one person, but not by a cookie, and some go by the end of the path.
        if !head.headers.contains_key(AUTHORIZATION) && !response.headers.iter().any(|(name, _)| *name == CACHE_CONTROL) {
            response.headers.push((CACHE_CONTROL, HeaderValue::from_static("private")));
        }
        watched::watch(service, head, response);
    }
}
