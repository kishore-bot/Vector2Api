//! The last step of an answer that goes to an HTTP client: CORS and compression.
//! Upgraded sessions and the calls of protocols do not pass here.

use tokio::time::{Instant, timeout_at};
use v2_core::Response;
use v2_runtime::{Asked, Service};

/// Past `until` a waiting compression is dropped, and the answer goes out as it
/// is: a finished answer never becomes an error here.
pub(crate) async fn finish(
    service: &dyn Service,
    asked: Option<Asked>,
    response: &mut Response,
    until: Instant,
) {
    if let Some(asked) = asked
        && let Some(pending) = service.finish(asked, response)
    {
        let _ = timeout_at(until, pending.apply(response)).await;
    }
}
