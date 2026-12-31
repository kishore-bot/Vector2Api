//! What delivery and the inbox need from the database and the job queue. A trait,
//! so that their tests need neither.

use crate::seal::Renewed;
use v2_db_use::Time;
use v2_sdk::Error;

/// An endpoint of a tenant.
#[derive(Clone)]
pub(crate) struct Endpoint {
    pub(crate) id: String,
    pub(crate) url: String,
    /// Event types with spaces between; "" is every type.
    pub(crate) events: String,
    pub(crate) secret: String,
    pub(crate) old_secret: Option<String>,
    pub(crate) old_until: Option<Time>,
    pub(crate) active: bool,
    pub(crate) failures: i64,
    pub(crate) paused_until: Option<Time>,
    pub(crate) last_error: String,
}

/// One event for one endpoint.
#[derive(Clone)]
pub(crate) struct Delivery {
    pub(crate) id: String,
    pub(crate) endpoint: String,
    pub(crate) event: String,
    pub(crate) tries: i64,
    pub(crate) waiting: bool,
    pub(crate) made: Time,
}

/// A stored sender of incoming calls (`sender=Stored`).
#[derive(Clone)]
pub(crate) struct Sender {
    pub(crate) id: String,
    pub(crate) tenant: String,
    pub(crate) name: String,
    pub(crate) secret: String,
    pub(crate) old_secret: Option<String>,
    pub(crate) old_until: Option<Time>,
}

/// A good incoming call, ready to be stored.
pub(crate) struct Taken<'a> {
    /// "" for none.
    pub(crate) tenant: &'a str,
    pub(crate) scope: &'a str,
    /// Hashes: the call is new only when every one of them is.
    pub(crate) keys: &'a [String],
    pub(crate) body: &'a str,
    /// The path of the webhook, and what `Delivery` gets.
    pub(crate) path: &'a str,
    pub(crate) id: &'a str,
    pub(crate) kind: &'a str,
}

/// Why a try did not work, and what follows.
pub(crate) struct Failure {
    pub(crate) status: i64,
    pub(crate) why: String,
    /// Seconds to the next try; `None`: the delivery is dead.
    pub(crate) next: Option<i64>,
    /// The endpoint said 410: switch it off.
    pub(crate) off: bool,
}

pub(crate) trait Repo {
    async fn delivery(&self, tenant: &str, id: &str) -> Result<Option<Delivery>, Error>;
    async fn endpoint(&self, tenant: &str, id: &str) -> Result<Option<Endpoint>, Error>;
    /// The stored body of an event, byte for byte.
    async fn body(&self, tenant: &str, event: &str) -> Result<Option<String>, Error>;
    /// Another job for the same try, after `after` seconds.
    async fn later(&self, tenant: &str, delivery: &Delivery, after: i64) -> Result<(), Error>;
    /// Stored only while the delivery still waits for this try.
    async fn delivered(&self, tenant: &str, delivery: &Delivery, status: i64) -> Result<(), Error>;
    /// As `delivered`; the next job is stored with it, or neither.
    async fn failed(&self, tenant: &str, delivery: &Delivery, failure: Failure) -> Result<(), Error>;
    /// The delivery ends without a try.
    async fn dropped(&self, tenant: &str, delivery: &Delivery, why: &str) -> Result<(), Error>;

    async fn sender(&self, id: &str) -> Result<Option<Sender>, Error>;
    /// Stores the secrets of an endpoint, or of a sender, that were sealed again.
    async fn renew_endpoint(&self, tenant: &str, id: &str, renewed: Renewed) -> Result<(), Error>;
    async fn renew_sender(&self, tenant: &str, id: &str, renewed: Renewed) -> Result<(), Error>;
    /// Stores the call and its job together, or neither. False: it was there.
    async fn take_once(&self, taken: &Taken<'_>) -> Result<bool, Error>;
    /// The body of a stored call, byte for byte.
    async fn received(&self, tenant: &str, id: &str) -> Result<Option<String>, Error>;
}
