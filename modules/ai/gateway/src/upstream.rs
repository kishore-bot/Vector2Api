//! One state for each provider address: a breaker, and the calls that run at once.
//! The breaker opens after five failures in a row and tries again after 30 seconds
//! with one call. A probe dropped without a verdict (cancelled) frees the trial
//! and counts as neither a success nor a failure, so the breaker never sticks.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use v2_sdk::Error;

use crate::error::{busy, unavailable};
use crate::kind::Kind;

const FAILURES: u32 = 5;
const RETRY_AFTER: Duration = Duration::from_secs(30);
/// Calls at once to one provider address in this worker. Streams count while they are open.
const FLIGHTS: u32 = 16;
const MAX_UPSTREAMS: usize = 256;

#[derive(Default)]
struct State {
    failures: u32,
    opened: Option<Instant>,
    trial: bool,
    flights: u32,
}

impl State {
    fn allow(&mut self, now: Instant) -> bool {
        match self.opened {
            None => true,
            Some(_) if self.trial => false,
            Some(at) if now.duration_since(at) < RETRY_AFTER => false,
            Some(_) => {
                self.trial = true;
                true
            }
        }
    }
}

/// The states of this worker, one for each provider address.
#[derive(Default)]
pub(crate) struct Upstreams {
    states: Mutex<HashMap<String, State>>,
}

impl Upstreams {
    /// Enters one call to a provider address. Refused when the breaker is open or
    /// the address has too many calls running. The probe must end with one verdict.
    pub(crate) fn enter(self: &Arc<Self>, kind: Kind, base: &str) -> Result<Probe, Error> {
        let key = format!("{}|{base}", kind.name());
        let now = Instant::now();
        let mut states = self.lock();
        if !states.contains_key(&key) {
            if states.len() >= MAX_UPSTREAMS {
                states.retain(|_, state| state.flights > 0 || state.opened.is_some() || state.failures > 0);
                if states.len() >= MAX_UPSTREAMS {
                    return Err(busy());
                }
            }
            states.insert(key.clone(), State::default());
        }
        let state = states.get_mut(&key).ok_or_else(unavailable)?;
        if !state.allow(now) {
            return Err(unavailable());
        }
        if state.flights >= FLIGHTS {
            if state.trial {
                state.trial = false;
            }
            return Err(busy());
        }
        state.flights += 1;
        drop(states);
        Ok(Probe { upstreams: Arc::clone(self), key, done: false })
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, State>> {
        self.states.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn end(&self, key: &str, verdict: Verdict) {
        let now = Instant::now();
        let mut states = self.lock();
        let Some(state) = states.get_mut(key) else { return };
        state.flights = state.flights.saturating_sub(1);
        match verdict {
            Verdict::Success => {
                state.failures = 0;
                state.opened = None;
                state.trial = false;
            }
            Verdict::Failure => {
                if state.trial {
                    state.trial = false;
                    state.opened = Some(now);
                } else {
                    state.failures += 1;
                    if state.failures >= FAILURES {
                        state.opened = Some(now);
                    }
                }
            }
            Verdict::Nothing => state.trial = false,
        }
    }
}

#[derive(Clone, Copy)]
enum Verdict {
    Success,
    Failure,
    Nothing,
}

/// One call's place at a provider address. End it with one verdict; dropping it ends it with none.
pub(crate) struct Probe {
    upstreams: Arc<Upstreams>,
    key: String,
    done: bool,
}

impl Probe {
    /// The provider answered: the breaker closes.
    pub(crate) fn success(mut self) {
        self.finish(Verdict::Success);
    }

    /// The provider failed in a way that counts against it (overload, timeout, a broken answer).
    pub(crate) fn failure(mut self) {
        self.finish(Verdict::Failure);
    }

    /// No verdict: the provider refused the request, or the caller went away.
    pub(crate) fn release(mut self) {
        self.finish(Verdict::Nothing);
    }

    fn finish(&mut self, verdict: Verdict) {
        self.done = true;
        self.upstreams.end(&self.key, verdict);
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        if !self.done {
            self.upstreams.end(&self.key, Verdict::Nothing);
        }
    }
}
