//! The instance: the settings, one HTTPS client, the quota book, the breakers and
//! the stream table. Every async call of the module shares it. The instance is
//! made in `open`, which connects to nothing.

use std::sync::Arc;
use std::time::Duration;

use v2_client::{Client, Options};
use v2_sdk::{Error, Host};

use crate::quota::Ledger;
use crate::settings::GatewaySettings;
use crate::streams::Streams;
use crate::upstream::Upstreams;

/// Shared state of the module. Clone it freely: the clones share everything.
#[derive(Clone)]
pub struct Gateway {
    inner: Arc<Inner>,
}

pub(crate) struct Inner {
    pub(crate) settings: GatewaySettings,
    pub(crate) client: Client,
    pub(crate) ledger: Arc<Ledger>,
    pub(crate) upstreams: Arc<Upstreams>,
    pub(crate) streams: Arc<Streams>,
}

impl Gateway {
    /// Makes the instance. The client's own limits are the largest a profile may use;
    /// each profile's `timeout` is enforced by the call itself.
    ///
    /// # Errors
    /// The CA file or the system's certificates cannot be read.
    pub fn new(settings: GatewaySettings, host: Host) -> Result<Self, Error> {
        let options = Options {
            connect: Duration::from_secs(5),
            first_byte: Duration::from_secs(60),
            total: Duration::from_secs(60),
            max_per_host: 16,
            max_idle_per_host: 4,
            idle: Duration::from_secs(60),
            max_hosts: 64,
            ca_file: None,
            refuse_private: false,
        };
        let client = Client::new(options).map_err(|error| Error::failed("tls", error.message()))?;
        Ok(Self {
            inner: Arc::new(Inner {
                settings,
                client,
                ledger: Arc::new(Ledger::new(host)),
                upstreams: Arc::new(Upstreams::default()),
                streams: Arc::new(Streams::default()),
            }),
        })
    }

    pub(crate) fn inner(&self) -> &Inner {
        &self.inner
    }
}
