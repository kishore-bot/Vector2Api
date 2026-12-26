//! Work on the module's thread: the API keys are renewed every 5 seconds, and old
//! attempt counters are removed now and then. It ends when the module closes.

use std::sync::Arc;

use v2_sdk::Level;

use crate::flows::api_keys::renew;
use crate::keys::{RENEW, STALE};
use crate::state::State;

/// Renewals between two clean-ups: one hour.
const CLEAN_EVERY: u32 = 720;

pub(crate) async fn run(state: Arc<State>) {
    let mut rounds = 0u32;
    loop {
        tokio::time::sleep(RENEW).await;
        // A renewal that hangs must not hold the next one back.
        if tokio::time::timeout(STALE, renew(&state)).await.is_err() {
            (state.log)(Level::Error, "login: reading the API keys takes too long");
        }
        rounds = rounds.wrapping_add(1);
        if rounds.is_multiple_of(CLEAN_EVERY) && state.store.clean(state.now()).await.is_err() {
            (state.log)(Level::Warn, "login: old attempt counters were not removed");
        }
    }
}
