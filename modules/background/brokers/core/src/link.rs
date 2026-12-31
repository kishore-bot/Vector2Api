//! What a broker module gives to the core.

use std::future::Future;

use v2_sdk::Error;

use crate::settings::Config;

/// The names of the headers that the core sets on a message.
pub mod headers {
    pub const TENANT: &str = "v2-tenant";
    pub const KEY: &str = "v2-key";
    pub const SIGNATURE: &str = "v2-signature";
}

/// Why a broker call did not work. The text is fixed: it never holds what the
/// library said, which may contain an address or a secret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// The broker cannot be reached: the connection is made again and no try of
    /// an event is used.
    Down(&'static str),
    /// The broker said no to this message: it is tried again, and counts.
    Refused(&'static str),
    /// This message can never be sent.
    Invalid(&'static str),
}

impl Fault {
    #[must_use]
    pub fn text(self) -> &'static str {
        match self {
            Self::Down(text) | Self::Refused(text) | Self::Invalid(text) => text,
        }
    }
}

/// One stored event on its way out.
pub struct Outgoing<'a> {
    /// The subject, topic, routing key or stream, from `send` of the settings.
    pub destination: &'a str,
    /// The id of the CloudEvent, the same at every try.
    pub id: &'a str,
    /// The body: a CloudEvent in its JSON form.
    pub body: &'a [u8],
    pub content_type: &'a str,
    /// "" for an event of no tenant.
    pub tenant: &'a str,
    /// "" for none.
    pub key: &'a str,
    /// Over tenant, key and body; `None` without `secret`.
    pub signature: Option<&'a str>,
}

impl Outgoing<'_> {
    /// The headers that carry tenant, key and signature, when there are any.
    #[must_use]
    pub fn headers(&self) -> Vec<(&'static str, &str)> {
        let all = [
            (headers::TENANT, Some(self.tenant)),
            (headers::KEY, Some(self.key)),
            (headers::SIGNATURE, self.signature),
        ];
        all.into_iter().filter_map(|(name, value)| value.filter(|v| !v.is_empty()).map(|v| (name, v))).collect()
    }
}

/// One message that came in and is not settled yet.
pub struct Received<T> {
    /// The subject, topic, queue or stream it came from.
    pub source: String,
    pub body: Vec<u8>,
    pub tenant: Option<String>,
    pub key: Option<String>,
    pub signature: Option<String>,
    /// What the link needs to settle it.
    pub token: T,
}

/// An open connection. Sending and receiving run beside each other.
#[allow(async_fn_in_trait)]
pub trait Link: 'static {
    type Token;

    /// Returns only after the broker said that it has the message.
    async fn send(&self, message: &Outgoing<'_>) -> Result<(), Fault>;

    /// At most `most` messages. It waits a short time and may give none. Dropping
    /// the future must not lose a message.
    async fn receive(&self, most: usize) -> Result<Vec<Received<Self::Token>>, Fault>;

    /// The message is done with: stored, seen before, or `poison` (it can never
    /// be taken).
    async fn ack(&self, token: Self::Token, poison: bool) -> Result<(), Fault>;

    /// These were not stored and must come again. They are all the unsettled
    /// messages of the last `receive`, in their order.
    async fn later(&self, tokens: Vec<Self::Token>) -> Result<(), Fault>;

    /// For a broker that records by place, such as an offset: the lane of this
    /// message. Behind one that is given back, nothing of its lane is settled.
    /// `None`: each message is settled by itself.
    fn lane(&self, _token: &Self::Token) -> Option<(std::sync::Arc<str>, i32)> {
        None
    }

    /// Called after the messages of one `receive` were settled: a broker that
    /// records them together does it here.
    async fn flush(&self) -> Result<(), Fault> {
        Ok(())
    }

    /// Starts to listen to `receive` and to `more`, once after the connection is
    /// made. A broker that listens from `connect` on leaves it as it is.
    async fn listen(&self, _more: &[String]) -> Result<(), Fault> {
        Ok(())
    }

    async fn close(self);
}

/// One kind of broker.
pub trait Driver: 'static {
    /// The install name, such as `nats`.
    const NAME: &'static str;
    /// The services of the module, `NAME.load/1` and `NAME.ready/1`.
    const LOAD: &'static str;
    const READY: &'static str;
    const RELEASE: &'static str;
    /// The table of the received ids, `v2_NAME_inbox`.
    const INBOX: &'static str;
    /// The settings that only this broker has, all of them texts.
    const KEYS: &'static [&'static str];
    type Link: Link;

    /// Checks what only this broker knows. Opens nothing.
    fn check(config: &Config) -> Result<(), Error>;
    /// The setting that names this app among the readers, see [`Config::own_name`].
    const GROUP: Option<&'static str> = None;

    fn connect(config: &Config) -> impl Future<Output = Result<Self::Link, Fault>>;

    /// The tenant that `tenants` gives a source. A broker with its own wildcards
    /// matches them here.
    #[must_use]
    fn tenant_of<'a>(config: &'a Config, source: &str) -> Option<&'a str> {
        config.tenant_of(source)
    }
}

/// A name that no other process has, such as for a member of a group.
#[must_use]
pub fn unique_name(prefix: &str) -> String {
    let mut random = [0_u8; 8];
    // Without random bytes the process id still tells the processes of a machine apart.
    let _ = aws_lc_rs::rand::fill(&mut random);
    format!("{prefix}-{}-{:016x}", std::process::id(), u64::from_le_bytes(random))
}
