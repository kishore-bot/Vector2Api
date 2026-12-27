//! The client: one `send` that picks a connection, sends, and hands back a response
//! whose body is read under the time limit. No redirect is followed: a 3xx comes
//! back to the caller as it is.

use std::cmp::min;
use std::sync::Arc;

use rustls::ClientConfig;
use tokio::time::{Instant, timeout_at};

use crate::body::{Body, Lease};
use crate::dial;
use crate::error::{Error, Kind};
use crate::host::{Host, Pool};
use crate::options::Options;
use crate::request::Request;
use crate::response::Response;
use crate::sender::Sender;
use crate::target::Target;
use crate::tls;

/// The HTTPS client. Clone it freely: the clones share the pool.
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

struct Inner {
    options: Options,
    tls: Arc<ClientConfig>,
    pool: Pool,
}

impl Client {
    /// Makes a client. It reads the CA file or the system's certificates now.
    ///
    /// # Errors
    /// A limit is out of its range, or the certificates cannot be read.
    pub fn new(options: Options) -> Result<Self, Error> {
        Self::build(options, true)
    }

    /// A client that speaks only HTTP/1.1, so each request has a connection of its
    /// own. For large downloads: on one HTTP/2 connection, bodies that are not read
    /// use up the shared window and stall the others.
    ///
    /// # Errors
    /// As for `new`.
    pub fn http1_only(options: Options) -> Result<Self, Error> {
        Self::build(options, false)
    }

    fn build(options: Options, h2: bool) -> Result<Self, Error> {
        options.validate()?;
        let tls = tls::config(options.ca_file.as_deref(), h2)?;
        let pool = Pool::new(&options);
        Ok(Self { inner: Arc::new(Inner { options, tls, pool }) })
    }

    /// Sends one request and returns once the status line has come. The whole
    /// request, including the body, is bounded by `total`, unless the request says
    /// otherwise (`Request::limit`, `Request::body_idle`). Dropping the returned
    /// future or the body stops the request.
    ///
    /// # Errors
    /// The URL or the request is refused, a limit is full, the server cannot be
    /// reached, or a time limit runs out. `may_have_sent` tells whether a retry is safe.
    pub async fn send(&self, request: Request) -> Result<Response, Error> {
        let options = &self.inner.options;
        let started = Instant::now();
        let deadline = started + request.limit.unwrap_or(options.total);
        let wait_for_head = request.limit.unwrap_or(options.first_byte);
        let target = Target::parse(request.url())?;
        if v2_sdk::test::on() {
            crate::test_guard::check(&request, &target)?;
        }
        let host = self.inner.pool.host(&target)?;
        let permit = self.permit(&host, started, deadline).await?;
        let (mut sender, mut reused) = match host.take() {
            Some(sender) => (sender, true),
            None => (self.dial(&target, &host, deadline).await?, false),
        };
        let mut retried = false;
        let (response, sender) = loop {
            let first_byte = min(Instant::now() + wait_for_head, deadline);
            let attempt = timeout_at(first_byte, sender.try_send(request.message(&target, sender.is_h1())?)).await;
            match attempt {
                Err(_) => return Err(Error::new(Kind::Timeout, "the server did not answer in time").after_send()),
                Ok(Ok(response)) => break (response, sender),
                Ok(Err(mut failure)) => match failure.take_message() {
                    // Not written: a connection that was kept may have gone stale. Try once more on a new one.
                    Some(_) if reused && !retried => {
                        retried = true;
                        reused = false;
                        sender = self.dial(&target, &host, deadline).await?;
                    }
                    Some(_) => return Err(Error::new(Kind::Closed, "the connection closed before the request was sent")),
                    None => return Err(Error::new(Kind::Closed, "the connection closed before the answer").after_send()),
                },
            }
        };
        let status = response.status().as_u16();
        let (parts, incoming) = response.into_parts();
        let lease = Lease { host, sender: Some(sender), permit };
        Ok(Response::new(status, &parts.headers, Body::new(incoming, lease, deadline, request.body_idle)))
    }

    /// Waits for a request slot of the host, within the connect limit.
    async fn permit(
        &self,
        host: &Host,
        started: Instant,
        deadline: Instant,
    ) -> Result<tokio::sync::OwnedSemaphorePermit, Error> {
        let limit = min(started + self.inner.options.connect, deadline);
        match timeout_at(limit, host.permits().acquire_owned()).await {
            Ok(Ok(permit)) => Ok(permit),
            Ok(Err(_)) => Err(Error::new(Kind::Busy, "the client is closed")),
            Err(_) => Err(Error::new(Kind::Busy, "too many requests to this host at once")),
        }
    }

    /// Opens a new connection within the connect limit, and keeps an HTTP/2 one for reuse.
    async fn dial(&self, target: &Target, host: &Host, deadline: Instant) -> Result<Sender, Error> {
        let limit = min(Instant::now() + self.inner.options.connect, deadline);
        let sender = match timeout_at(limit, dial::open(target, &self.inner.options, &self.inner.tls)).await {
            Ok(result) => result?,
            Err(_) => return Err(Error::new(Kind::Timeout, "the connection took too long")),
        };
        host.adopt(&sender);
        Ok(sender)
    }
}
