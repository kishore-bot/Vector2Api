//! One request from app code. Every hop uses the shared HTTP client.

#[path = "send_target.rs"]
mod target;

use std::time::Duration;

use bytes::Bytes;
use http::{Method, Uri};
use tokio::sync::Semaphore;
use tokio::time::{Instant, sleep, timeout_at};
use v2_client::{Client, Kind, Options, Request};
use v2_sdk::Error;

pub(crate) use target::check_base;

/// The whole address of a call, as a real one would ask it.
pub(crate) fn address(base: &str, path: &str) -> Result<String, Error> {
    target::initial(base, path).map(|uri| uri.to_string())
}

const MAX_RESPONSE: usize = 16 * 1024 * 1024;
const MAX_HEADERS_BYTES: usize = 64 * 1024;
const RETRY_CAP: Duration = Duration::from_secs(5);

pub(crate) struct Policy {
    pub(crate) timeout: Duration,
    pub(crate) max_response_bytes: usize,
    pub(crate) retries: u8,
    pub(crate) max_redirects: u8,
    pub(crate) max_inflight: usize,
    pub(crate) allow_private_hosts: Vec<String>,
}

pub(crate) struct Answer {
    pub(crate) status: u16,
    /// Empty when the other service did not say yes: what it wrote is not trusted
    /// to be free of secrets, so it stays here.
    pub(crate) body: Vec<u8>,
}

pub(crate) struct Outbound {
    policy: Policy,
    calls: Semaphore,
    public: Client,
    private: Option<Client>,
}

struct Call<'a> {
    uri: Uri,
    method: Method,
    headers: Vec<(String, String)>,
    body: Bytes,
    key: Option<&'a str>,
    private_allowed: bool,
}

impl Outbound {
    pub(crate) fn new(policy: Policy) -> Result<Self, Error> {
        if !(Duration::from_millis(1)..=Duration::from_secs(300)).contains(&policy.timeout)
            || !(1..=MAX_RESPONSE).contains(&policy.max_response_bytes)
            || !(1..=256).contains(&policy.max_inflight)
            || policy.retries > 10
            || policy.max_redirects > 20
            || policy.allow_private_hosts.len() > 64
        {
            return Err(unavailable("the HTTP client limits are out of range"));
        }

        let options = Options {
            connect: policy.timeout.min(Duration::from_secs(5)),
            first_byte: policy.timeout,
            total: policy.timeout,
            max_per_host: policy.max_inflight,
            refuse_private: true,
            ..Options::default()
        };
        let private = if policy.allow_private_hosts.is_empty() {
            None
        } else {
            Some(Client::new(Options { refuse_private: false, ..options.clone() }).map_err(client_error)?)
        };
        let public = Client::new(options).map_err(client_error)?;
        let calls = Semaphore::new(policy.max_inflight);
        Ok(Self { policy, calls, public, private })
    }

    pub(crate) async fn send(
        &self,
        base: &str,
        method: Method,
        path: &str,
        headers: Vec<(String, String)>,
        body: Bytes,
        idempotency_key: Option<&str>,
    ) -> Result<Answer, Error> {
        let _place = self.calls.try_acquire().map_err(|_| unavailable("too many HTTP calls are running"))?;
        let deadline = Instant::now() + self.policy.timeout;
        if !matches!(method.as_str(), "GET" | "HEAD" | "OPTIONS" | "POST" | "PUT" | "PATCH" | "DELETE" | "QUERY") {
            return Err(unavailable("the HTTP method is not supported"));
        }
        if body.len() > v2_client::MAX_REQUEST_BODY {
            return Err(unavailable("the HTTP request body is larger than its limit"));
        }
        let header_bytes = headers.iter().fold(0_usize, |size, (name, value)| {
            size.saturating_add(name.len()).saturating_add(value.len())
        });
        if headers.len() > 64 || header_bytes > MAX_HEADERS_BYTES {
            return Err(unavailable("the HTTP request headers are larger than their limit"));
        }
        if headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("idempotency-key")) {
            return Err(unavailable("supply the idempotency key separately"));
        }
        if idempotency_key.is_some_and(|key| key.trim().is_empty() || key.len() > 256) {
            return Err(unavailable("the idempotency key must have 1 to 256 bytes"));
        }
        let uri = target::initial(base, path)?;
        let call = Call { uri, method, headers, body, key: idempotency_key, private_allowed: true };
        timeout_at(deadline, self.follow(call, deadline)).await.map_err(|_| timeout())?
    }

    async fn follow(&self, mut call: Call<'_>, deadline: Instant) -> Result<Answer, Error> {
        let mut retries = 0_u8;
        let mut redirects = 0_u8;
        loop {
            if Instant::now() >= deadline {
                return Err(timeout());
            }
            let result = self.client(&call).send(call.request()?).await;

            if call.repeatable() && retries < self.policy.retries {
                let delay = match &result {
                    Ok(reply) if matches!(reply.status(), 429 | 502 | 503 | 504) => {
                        retry_delay(reply.header("retry-after"), retries)
                    }
                    Err(error) if matches!(error.kind(), Kind::Connect | Kind::Closed | Kind::Timeout) => {
                        retry_delay(None, retries)
                    }
                    _ => None,
                };
                if let Some(delay) = delay.filter(|delay| Instant::now() + *delay < deadline) {
                    drop(result);
                    retries += 1;
                    sleep(delay).await;
                    continue;
                }
            }

            let mut reply = result.map_err(client_error)?;
            let status = reply.status();
            if matches!(status, 301 | 302 | 303 | 307 | 308)
                && let Some(location) = reply.header("location")
            {
                if redirects == self.policy.max_redirects {
                    return Err(unavailable("the HTTP call reached its redirect limit"));
                }
                call.redirect(status, location)?;
                redirects += 1;
                continue;
            }
            if !(200..300).contains(&status) {
                return Ok(Answer { status, body: Vec::new() });
            }
            let body = reply.body().read_all(self.policy.max_response_bytes).await.map_err(client_error)?;
            if Instant::now() >= deadline {
                return Err(timeout());
            }
            return Ok(Answer { status, body });
        }
    }

    fn client(&self, call: &Call<'_>) -> &Client {
        if call.private_allowed
            && let Some(private) = &self.private
            && self.policy.allow_private_hosts.iter().any(|host| target::host_matches(&call.uri, host))
        {
            return private;
        }
        &self.public
    }
}

impl Call<'_> {
    fn request(&self) -> Result<Request, Error> {
        let mut request = Request::new(self.method.clone(), self.uri.to_string()).body(self.body.clone());
        for (name, value) in &self.headers {
            request = request.header(name, value).map_err(client_error)?;
        }
        if let Some(key) = self.key {
            request = request.header("idempotency-key", key).map_err(client_error)?;
        }
        Ok(request)
    }

    fn repeatable(&self) -> bool {
        self.key.is_some() || read_method(&self.method)
    }

    fn redirect(&mut self, status: u16, location: &str) -> Result<(), Error> {
        let next = target::redirect(&self.uri, location)?;
        if self.uri.scheme_str() == Some("https") && next.scheme_str() != Some("https") {
            return Err(unavailable("a redirect may not change HTTPS to HTTP"));
        }
        let to_get = status == 303 || matches!(status, 301 | 302) && self.method.as_str() != "QUERY";
        if to_get && !matches!(self.method.as_str(), "GET" | "HEAD") {
            self.method = Method::GET;
            self.body = Bytes::new();
            self.key = None;
            self.headers.retain(|(name, _)| {
                !["content-type", "content-encoding", "content-language", "content-location"]
                    .iter().any(|content| content.eq_ignore_ascii_case(name))
            });
        }
        if !target::same_origin(&self.uri, &next) {
            if !self.body.is_empty() || !read_method(&self.method) {
                return Err(unavailable("a redirect to another origin may not carry a body or change data"));
            }
            self.headers.clear();
            self.key = None;
            // Private opt-in covers the configured origin, not a redirect target.
            self.private_allowed = false;
        } else if !self.repeatable() {
            return Err(unavailable("redirecting this HTTP method requires an idempotency key"));
        }
        self.uri = next;
        Ok(())
    }
}

pub(crate) fn read_method(method: &Method) -> bool {
    matches!(method.as_str(), "GET" | "HEAD" | "OPTIONS" | "QUERY")
}

fn retry_delay(retry_after: Option<&str>, retries: u8) -> Option<Duration> {
    let backoff = Duration::from_millis(100 * (1_u64 << retries)).min(RETRY_CAP);
    let seconds = match retry_after {
        Some(value) => value.trim().parse::<u64>().ok()?,
        None => 0,
    };
    let asked = Duration::from_secs(seconds);
    (asked <= RETRY_CAP).then(|| asked.max(backoff))
}

fn unavailable(message: impl Into<String>) -> Error {
    Error::refused("E_UNAVAILABLE", message)
}

pub(crate) fn timeout() -> Error {
    unavailable("the HTTP call took longer than its time limit")
}

fn client_error(error: v2_client::Error) -> Error {
    match error.kind() {
        // The client has the same limit as the call, so either may see it first.
        Kind::Timeout => timeout(),
        _ => unavailable(error.message()),
    }
}

#[path = "send_tests.rs"]
#[cfg(test)]
mod tests;
