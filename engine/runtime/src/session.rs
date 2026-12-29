//! A live session: the rule of its route, and the link between the network that
//! carries its messages and the code of the app that handles them. No transport
//! and no language is known here.

mod link;
mod open;
mod rule;

#[cfg(test)]
mod tests;

pub(crate) use open::upgrade_needed;
pub use link::{Frame, Received, SessionEvent, SessionLimits, SessionLink, Sent};
pub use rule::{Incoming, SessionInput, SessionRule, NoProtocol, choose_protocol};
