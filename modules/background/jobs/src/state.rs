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

/// A batch: jobs may run, or it was cancelled and the running ones end.
pub(crate) const OPEN: i32 = 0;
pub(crate) const CANCELLING: i32 = 1;
pub(crate) const ENDED: i32 = 2;

/// A job of a batch. Dropped: it did not run because of a cancel.
pub(crate) const MEMBER_OPEN: i32 = 0;
pub(crate) const MEMBER_DONE: i32 = 1;
pub(crate) const MEMBER_DEAD: i32 = 2;
pub(crate) const MEMBER_DROPPED: i32 = 3;

/// A saga: its steps run, its undos run, all done, all undone, or it waits for
/// a person.
pub(crate) const SAGA_RUNNING: i32 = 0;
pub(crate) const SAGA_UNDOING: i32 = 1;
pub(crate) const SAGA_DONE: i32 = 2;
pub(crate) const SAGA_UNDONE: i32 = 3;
pub(crate) const SAGA_STUCK: i32 = 4;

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
