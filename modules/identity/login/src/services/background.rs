//! Work on the module's thread. Each task is one loop of its own, so a slow one
//! never holds another back: the ended accounts, the API keys and the signing keys
//! are read every 5 seconds, and what is over is removed. All end when the module closes.

use std::sync::Arc;

use v2_sdk::Level;

use crate::flows::api_keys::renew;
use crate::flows::ended::read_ended;
use crate::flows::rotate;
use crate::keys::{RENEW, STALE};
use crate::state::State;

/// Runs between two clean-ups of the attempt counters: one hour.
const ATTEMPTS_EVERY: u32 = 720;

pub(crate) async fn ended(state: Arc<State>) {
    loop {
        tokio::time::sleep(RENEW).await;
        // A read that hangs must not hold the next one back.
        if tokio::time::timeout(STALE, read_ended(&state)).await.is_err() {
            (state.log)(Level::Error, "login: reading the ended sessions takes too long; until it works, access tokens end by their own time");
        }
    }
}

pub(crate) async fn keys(state: Arc<State>) {
    loop {
        tokio::time::sleep(RENEW).await;
        if tokio::time::timeout(STALE, renew(&state)).await.is_err() {
            (state.log)(Level::Error, "login: reading the API keys takes too long");
        }
    }
}

/// The changes of the signing key, so that a new one is known before it signs.
pub(crate) async fn signing(state: Arc<State>) {
    loop {
        tokio::time::sleep(RENEW).await;
        match tokio::time::timeout(STALE, rotate::read(&state)).await {
            Ok(Ok(())) => {}
            Ok(Err(why)) => (state.log)(Level::Error, &format!("login: the signing keys were not read: {why}")),
            Err(_) => (state.log)(Level::Error, "login: reading the signing keys takes too long"),
        }
    }
}

/// One block of each table in every run, so no run is long.
pub(crate) async fn clean(state: Arc<State>) {
    let mut rounds = 0u32;
    loop {
        tokio::time::sleep(RENEW).await;
        if state.store.clean(state.now()).await.is_err() {
            (state.log)(Level::Warn, "login: expired sessions and codes were not removed");
        }
        rounds = rounds.wrapping_add(1);
        if rounds.is_multiple_of(ATTEMPTS_EVERY) && state.store.clean_attempts(state.now()).await.is_err() {
            (state.log)(Level::Warn, "login: old attempt counters were not removed");
        }
    }
}
