//! What the flow of one paid call needs: a ledger, a facilitator and a way to run
//! the method. Traits, so that the tests need no database, network or engine.

use v2_sdk::Error;

/// A payment as it is stored before the method runs.
#[derive(Clone, Debug)]
pub(crate) struct Claim {
    pub(crate) id: String,
    /// The digest of method, caller and input: a payment belongs to one call.
    pub(crate) binding: String,
    pub(crate) operation: String,
    pub(crate) tenant: String,
    pub(crate) user: String,
    pub(crate) payer: String,
    pub(crate) amount: String,
    pub(crate) network: String,
    pub(crate) asset: String,
    pub(crate) mandate: Option<String>,
}

/// Where a payment stands. `Claimed` and `Ran` never settle by themselves again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    /// Stored; the method may be running.
    Claimed,
    /// The answer is stored; nothing was asked to settle.
    Ran,
    Settling,
    Settled,
    /// The method failed: nothing is settled.
    Failed,
    /// The facilitator said no: no money moved.
    Refused,
    /// The money may have moved.
    Unknown,
}

impl State {
    pub(crate) fn word(self) -> &'static str {
        match self {
            Self::Claimed => "claimed",
            Self::Ran => "ran",
            Self::Settling => "settling",
            Self::Settled => "settled",
            Self::Failed => "failed",
            Self::Refused => "refused",
            Self::Unknown => "unknown",
        }
    }

    pub(crate) fn of(word: &str) -> Self {
        [Self::Claimed, Self::Ran, Self::Settling, Self::Settled, Self::Failed, Self::Refused]
            .into_iter()
            .find(|state| state.word() == word)
            // A word that nobody knows must never make a second payment.
            .unwrap_or(Self::Unknown)
    }
}

/// A claim that was there already.
#[derive(Clone, Debug)]
pub(crate) struct Stored {
    pub(crate) binding: String,
    pub(crate) state: State,
    pub(crate) status: i64,
    pub(crate) answer: Option<String>,
    pub(crate) receipt: Option<String>,
}

pub(crate) enum Claimed {
    New,
    Seen(Stored),
    /// The AP2 mandate was used by another payment.
    MandateUsed,
}

pub(crate) trait Ledger {
    /// Stored for good before this returns. The id and the mandate are unique.
    async fn claim(&self, claim: &Claim) -> Result<Claimed, Error>;
    async fn find(&self, id: &str) -> Result<Option<Stored>, Error>;
    /// Only for a method that never ran: the payment may be sent again.
    async fn release(&self, id: &str) -> Result<(), Error>;
    async fn answered(&self, id: &str, status: i64, answer: Option<&str>) -> Result<(), Error>;
    async fn state(&self, id: &str, state: State, receipt: Option<&str>) -> Result<(), Error>;
}

/// The answer of `/verify`.
pub(crate) enum Verified {
    Yes,
    No(String),
}

/// The answer of `/settle`.
pub(crate) enum Settled {
    Yes { transaction: String },
    /// Surely no money moved.
    No(String),
    /// A time limit, a broken answer or `settlement_pending`.
    Unknown,
}

pub(crate) trait Facilitator {
    /// `Err`: no answer. Nothing was stored or moved.
    async fn verify(&self, body: &str) -> Result<Verified, ()>;
    async fn settle(&self, body: &str) -> Settled;
}

/// What the method did.
pub(crate) enum Ran {
    /// The status and the JSON body of the method.
    Done(i64, Vec<u8>),
    /// Surely not started: a refusal of the engine.
    NotRun(Error),
    /// It may have run.
    Broken,
}

pub(crate) trait Runner {
    async fn run(&self, input: &[u8]) -> Ran;
}
