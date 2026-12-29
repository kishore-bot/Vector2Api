//! One SMS or push of a job. The row of the delivery is claimed before the
//! provider is called, so that no later try sends it again.

use v2_sdk::Error;

use crate::core::Core;
use crate::db::Rows;
use crate::kept::Keeper;
use crate::provider::{Message, Outcome, Provider, Way};
use crate::queue::{Ended, RETRIES, Taken};

pub(crate) const WAITING: &str = "waiting";
pub(crate) const SENDING: &str = "sending";
pub(crate) const SENT: &str = "sent";
pub(crate) const REFUSED: &str = "refused";
pub(crate) const UNKNOWN: &str = "unknown";
pub(crate) const FAILED: &str = "failed";

pub(crate) struct Delivery {
    pub(crate) receiver: String,
    pub(crate) title: String,
    pub(crate) body: String,
}

/// The stored deliveries of one tenant. Every change commits on its own.
pub(crate) trait Book {
    async fn read(&self, id: &str) -> Result<Option<Delivery>, Error>;
    /// False: the delivery was not in the state `from`.
    async fn step(&self, id: &str, from: &str, to: &str) -> Result<bool, Error>;
    /// The end of a delivery: the text goes, and `receiver` is all that stays.
    async fn close(&self, id: &str, state: &str, reason: &str, receiver: &str) -> Result<(), Error>;
}

async fn delivered(book: &impl Book, provider: &dyn Provider, id: &str, attempt: i64) -> Result<Ended, Error> {
    // Removed with the data of its user: nothing is sent.
    let Some(delivery) = book.read(id).await? else { return Ok(("done", String::new())) };
    if !book.step(id, WAITING, SENDING).await? {
        // A try that stopped in the middle of its call: the provider may have it.
        if book.step(id, SENDING, UNKNOWN).await? {
            book.close(id, UNKNOWN, "interrupted", "").await?;
            return Ok(("dead", UNKNOWN.to_owned()));
        }
        return Ok(("done", String::new()));
    }
    let message = Message { to: &delivery.receiver, title: &delivery.title, body: &delivery.body };
    let (state, reason, receiver) = match provider.send(message).await {
        Outcome::Sent => (SENT, "", ""),
        Outcome::Later if attempt <= RETRIES => {
            book.step(id, SENDING, WAITING).await?;
            return Ok(("retry", "not_taken".to_owned()));
        }
        Outcome::Later => (FAILED, "not_taken", ""),
        Outcome::Refused(reason) => (REFUSED, reason, delivery.receiver.as_str()),
        Outcome::Unknown => (UNKNOWN, "no_answer", ""),
        Outcome::Failed => (FAILED, "rejected", ""),
    };
    // When this write fails twice the row stays "sending", which is never sent again.
    if book.close(id, state, reason, receiver).await.is_err() {
        book.close(id, state, reason, receiver).await?;
    }
    Ok(if state == SENT { ("done", String::new()) } else { ("dead", reason.to_owned()) })
}

/// A fault of the database ends as "retry": the state of the row says what may
/// still be done.
pub(crate) async fn deliver(book: &impl Book, provider: &dyn Provider, id: &str, attempt: i64) -> Ended {
    delivered(book, provider, id, attempt).await.unwrap_or_else(|error| ("retry", error.code().to_owned()))
}

pub(crate) async fn run(core: &Core, way: Way, taken: &Taken) -> Ended {
    let (Some(provider), Ok(id)) = (core.phones.of(way), std::str::from_utf8(&taken.input)) else {
        return ("dead", "bad_job".to_owned());
    };
    let rows = Rows { core, tenant: &taken.tenant };
    if v2_sdk::test::on() {
        let keeper = Keeper { kept: &core.kept, way: way.name() };
        return deliver(&rows, &keeper, id, taken.attempt).await;
    }
    deliver(&rows, provider.as_ref(), id, taken.attempt).await
}
