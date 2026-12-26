//! The states of a job, as the `state` column holds them.

/// Delayed, or waiting for a new try.
pub(crate) const WAITING: i32 = 0;
/// May be taken now.
pub(crate) const READY: i32 = 1;
pub(crate) const RUNNING: i32 = 2;
pub(crate) const DONE: i32 = 3;
pub(crate) const DEAD: i32 = 4;
/// Only inside the clean-up, between its two steps.
pub(crate) const DROPPED: i32 = 5;

pub(crate) fn word(state: i64) -> &'static str {
    match i32::try_from(state) {
        Ok(WAITING) => "waiting",
        Ok(READY) => "ready",
        Ok(RUNNING) => "running",
        Ok(DONE) => "done",
        Ok(DEAD) => "dead",
        _ => "?",
    }
}
