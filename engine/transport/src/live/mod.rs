//! One live session, the same for every transport: who may open it, and the loop
//! that carries its messages until it ends.

mod close;
mod drive;
mod open;
mod wire;

pub(crate) use close::{AWAY, End, INVALID, OVERLOADED, PATIENCE, PROTOCOL, TOO_BIG};
#[cfg(test)]
pub(crate) use close::code_of;
#[cfg(test)]
pub(crate) use drive::{Driven, drive};
pub(crate) use drive::UNJUDGED;
pub(crate) use open::{Opening, admit, run};
pub(crate) use wire::{Got, Lost, Wire};
