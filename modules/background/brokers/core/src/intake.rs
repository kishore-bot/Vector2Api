//! The door for a broker whose app takes some messages itself, such as with a
//! marked method, instead of as stored events.

use std::future::Future;
use std::pin::Pin;

use v2_sdk::Error;

use crate::link::{Driver, Link, Received};
use crate::run::Core;

/// What became of one message.
pub enum Taken {
    /// Stored now or before: it is settled.
    Stored,
    /// It can never be taken: settled as poison. The text says why, without data.
    Never(&'static str),
    /// Nothing was stored: it must come again.
    Again(Error),
}

impl Taken {
    /// An error of storing: `E_VALIDATION` and `E_TOO_LARGE` say that the message
    /// itself is wrong. Anything else (a full queue, a database that is down) may
    /// work later.
    #[must_use]
    pub fn failed(error: Error) -> Self {
        match error.code() {
            "E_VALIDATION" | "E_TOO_LARGE" => Self::Never("it was refused when it was stored"),
            _ => Self::Again(error),
        }
    }
}

pub type Taking<'a> = Pin<Box<dyn Future<Output = Option<Taken>> + 'a>>;

pub trait Intake<D: Driver>: Send + Sync + 'static {
    /// What to listen to besides `receive`.
    fn sources(&self) -> &[String];

    /// `None`: the message is a stored event of `receive`, as in every broker.
    /// `Stored` only after what it stored is committed.
    fn take<'a>(&'a self, core: &'a Core<D>, message: &'a Received<<D::Link as Link>::Token>) -> Taking<'a>;
}
