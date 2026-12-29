//! One signed POST to an endpoint. A trait, so that the tests of delivery need no
//! network.

use std::time::Duration;

use v2_client::{Client, Kind, Options, Request};
use v2_sdk::Error;

use crate::errors::internal;

pub(crate) struct Post<'a> {
    pub(crate) url: &'a str,
    pub(crate) id: &'a str,
    pub(crate) timestamp: i64,
    pub(crate) signature: &'a str,
    pub(crate) body: &'a str,
}

/// Why there was no answer.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Lost {
    /// A limit of this process: nothing was sent, and it is not the endpoint's fault.
    Busy,
    Why(&'static str),
}

impl From<v2_client::Error> for Lost {
    fn from(error: v2_client::Error) -> Self {
        if error.kind() == Kind::Busy { Self::Busy } else { Self::Why(error.message()) }
    }
}

pub(crate) trait Net {
    /// The status of the answer.
    async fn post(&self, post: Post<'_>) -> Result<u16, Lost>;
}

pub(crate) struct Https(Client);

impl Https {
    pub(crate) fn new(timeout: u64, workers: usize) -> Result<Self, Error> {
        let time = Duration::from_secs(timeout);
        let options = Options {
            connect: time.min(Duration::from_secs(5)),
            first_byte: time,
            total: time,
            // Tenants may share a host, so the client's limit for a host is as
            // wide as the runner. The limit for each endpoint is in `deliver`.
            max_per_host: workers,
            max_hosts: 4096,
            // Endpoints are named by tenants: public addresses only.
            refuse_private: true,
            ..Options::default()
        };
        Client::new(options).map(Self).map_err(|error| internal(error.message()))
    }
}

impl Net for Https {
    async fn post(&self, post: Post<'_>) -> Result<u16, Lost> {
        if !post.url.starts_with("https://") {
            return Err(Lost::Why("the address is not https"));
        }
        let request = Request::post(post.url)
            .header("content-type", "application/json")
            .and_then(|r| r.header("webhook-id", post.id))
            .and_then(|r| r.header("webhook-timestamp", &post.timestamp.to_string()))
            .and_then(|r| r.header("webhook-signature", post.signature))?
            .body(post.body.as_bytes().to_vec());
        // The body of the answer is not read. A redirect comes back as its status.
        Ok(self.0.send(request).await?.status())
    }
}
