//! What `vector2 dev --debug` changes in the app. It is said once, before the app is
//! loaded, and read only at the start: a request never asks for it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use v2_config::LimitSettings;

static ON: AtomicBool = AtomicBool::new(false);
/// The routes that Rust would answer alone, and Python answers while debugging.
static THROUGH: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub(crate) fn switch_on() {
    ON.store(true, Ordering::Relaxed);
}

pub(super) fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// A developer who looks at a value is no slow code: a request may take a day, and
/// nobody is told that it holds up the others.
pub(super) fn limits(limits: LimitSettings) -> LimitSettings {
    if !on() {
        return limits;
    }
    LimitSettings { request_deadline: Duration::from_secs(86_400), slow_step: Duration::ZERO, ..limits }
}

/// The body of this route only hands on, so Rust would skip it and no breakpoint in
/// it would stop. True: Python runs it.
pub(super) fn through(route: &str) -> bool {
    if on() {
        THROUGH.lock().unwrap_or_else(PoisonError::into_inner).push(route.to_owned());
    }
    on()
}

/// The names given to `through`, for the line at the start.
pub(crate) fn routes() -> Vec<String> {
    std::mem::take(&mut *THROUGH.lock().unwrap_or_else(PoisonError::into_inner))
}
