//! The states of a delivery, as the `state` column holds them.

/// Behind an unfinished one with the same key.
pub(crate) const HELD: i64 = 0;
pub(crate) const READY: i64 = 1;
/// Waiting for a new try.
pub(crate) const WAITING: i64 = 2;
pub(crate) const RUNNING: i64 = 3;
pub(crate) const DEAD: i64 = 4;
/// Only inside the clean-up, between its two steps.
pub(crate) const DROPPED: i64 = 5;

pub(crate) fn word(state: i64) -> &'static str {
    match state {
        HELD => "held",
        READY => "ready",
        WAITING => "waiting",
        RUNNING => "running",
        DEAD => "dead",
        _ => "?",
    }
}
