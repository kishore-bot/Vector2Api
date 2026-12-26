//! Sends one request to a provider, with retries. A retry happens only when the
//! provider did nothing: a 429 or 503 answer, or a connection that never got the
//! request. Each wait is random, and the whole call stays inside its time limit.

use std::time::Duration;

use v2_client::{Client, Request, Response};
use v2_sdk::Error;

use crate::error::{refused, unavailable};
use crate::profile::Route;
use crate::provider::{Built, status_error};
use crate::quota::Seat;
use crate::upstream::Probe;

/// What a failed send means for the books.
pub(crate) enum Failure {
    /// The provider refused before any work, or our own rule refused the request. Nothing is charged.
    Refused(Error),
    /// The provider did no work, but it is in trouble (a 429, or no connection at all).
    /// Nothing is charged, and the breaker counts it.
    Idle(Error),
    /// The provider may have started the work. The reservation is charged and the breaker counts it.
    Failed(Error),
}

impl Failure {
    /// Closes the books of a call that got no answer. Gives the error for the caller.
    pub(crate) fn end(self, probe: Probe, seat: Seat) -> Error {
        match self {
            Self::Refused(error) => {
                probe.release();
                seat.release();
                error
            }
            Self::Idle(error) => {
                probe.failure();
                seat.release();
                error
            }
            Self::Failed(error) => {
                probe.failure();
                // Dropped without a number: the whole reservation is charged.
                drop(seat);
                error
            }
        }
    }
}

/// Builds the HTTP request of one provider call.
fn request(route: &Route, built: &Built) -> Result<Request, Failure> {
    let mut request = Request::post(format!("{}{}", route.base, built.path));
    for (name, value) in &built.auth {
        request = request.header(name, value).map_err(|_| Failure::Refused(refused("E_VALIDATION", "a key is not valid for a header")))?;
    }
    request = request.header("content-type", "application/json").map_err(|_| Failure::Refused(unavailable()))?;
    Ok(request.body(built.body.clone()))
}

/// Sends the request and returns the answer with status 200, body not yet read.
pub(crate) async fn open(client: &Client, route: &Route, built: &Built, retries: u32) -> Result<Response, Failure> {
    let mut attempt = 0;
    loop {
        let request = request(route, built)?;
        match client.send(request).await {
            Ok(response) if response.status() == 200 => return Ok(response),
            Ok(response) => {
                let status = response.status();
                let retry_after = response.header("retry-after").and_then(|text| text.trim().parse::<u64>().ok());
                drop(response);
                let (error, retryable) = status_error(status);
                if retryable && attempt < retries {
                    pause(attempt, retry_after).await;
                    attempt += 1;
                    continue;
                }
                return Err(match status {
                    // As 1.0.0: only a 429 says for sure that nothing was done.
                    429 => Failure::Idle(error),
                    400 | 401 | 403 | 404 | 422 => Failure::Refused(error),
                    _ => Failure::Failed(error),
                });
            }
            Err(error) => {
                let never_sent = !error.may_have_sent();
                if never_sent && attempt < retries && error.kind() == v2_client::Kind::Connect {
                    pause(attempt, None).await;
                    attempt += 1;
                    continue;
                }
                let refusal = matches!(error.kind(), v2_client::Kind::Refused | v2_client::Kind::Busy);
                let mapped = unavailable();
                return Err(match (never_sent, refusal) {
                    (true, true) => Failure::Refused(mapped),
                    (true, false) => Failure::Idle(mapped),
                    (false, _) => Failure::Failed(mapped),
                });
            }
        }
    }
}

/// The wait before a retry: a random pause that doubles each time, or the provider's Retry-After (at most 5 s).
async fn pause(attempt: u32, retry_after: Option<u64>) {
    let jitter = fastrand::u64(0..100);
    let millis = match retry_after {
        Some(seconds) => seconds.min(5) * 1000 + jitter,
        None => (100u64 << attempt.min(4)) + jitter,
    };
    tokio::time::sleep(Duration::from_millis(millis)).await;
}
