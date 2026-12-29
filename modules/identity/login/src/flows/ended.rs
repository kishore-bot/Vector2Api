//! The ends of sessions, as this worker learns of them.

use v2_sdk::Level;

use crate::ended::KEEP;
use crate::state::State;

/// Until when the database keeps the row of an account whose sessions end now.
pub(crate) fn keep_until(state: &State) -> i64 {
    state.now() + KEEP
}

/// This worker knows at once, the others after their next read. The engine may
/// still hold an answer it was given before, for up to 5 seconds.
pub(crate) fn ended(state: &State, user: &str, epoch: i64) {
    state.ended.add(user, epoch, keep_until(state));
}

pub(crate) async fn read_ended(state: &State) {
    match state.ended.renew(&*state.store, state.now()).await {
        Ok(false) => {}
        Ok(true) => (state.log)(Level::Error, "login: too many sessions ended at once; some access tokens end by their own time"),
        Err(error) => (state.log)(
            Level::Error,
            &format!("login: the ended sessions cannot be read, so access tokens end by their own time: {error:?}"),
        ),
    }
}
