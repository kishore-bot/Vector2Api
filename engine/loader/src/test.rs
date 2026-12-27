//! The two numbers of a test, which every module of the set reads. Only the
//! engine writes them, and only for a set that a test client opened.

use std::sync::atomic::{AtomicI64, AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant, SystemTime};

use v2_abi::Test;

pub(crate) static SHARED: Test = Test { on: AtomicU32::new(0), offset: AtomicI64::new(0) };

/// Starts or ends a test. Either way the clock is the real one again.
pub fn set_test(on: bool) {
    SHARED.offset.store(0, Relaxed);
    SHARED.on.store(u32::from(on), Relaxed);
}

/// Whether a test client runs the app.
#[must_use]
pub fn testing() -> bool {
    SHARED.on.load(Relaxed) != 0
}

/// How far the clock of the test is moved, in microseconds. 0 outside a test.
#[inline]
#[must_use]
pub fn test_offset() -> i64 {
    SHARED.offset.load(Relaxed)
}

/// Moves the clock of the test. Outside a test nothing moves.
pub fn set_test_offset(microseconds: i64) {
    if testing() {
        SHARED.offset.store(microseconds, Relaxed);
    }
}

/// The time of day, as the test moved it.
#[inline]
#[must_use]
pub fn test_now() -> SystemTime {
    let offset = test_offset();
    let by = Duration::from_micros(offset.unsigned_abs());
    let now = SystemTime::now();
    let moved = if offset < 0 { now.checked_sub(by) } else { now.checked_add(by) };
    moved.unwrap_or(now)
}

/// The clock for what has an end and is kept in memory. Never for a time limit.
#[inline]
#[must_use]
pub fn test_instant() -> Instant {
    let offset = test_offset();
    let by = Duration::from_micros(offset.unsigned_abs());
    let now = Instant::now();
    let moved = if offset < 0 { now.checked_sub(by) } else { now.checked_add(by) };
    moved.unwrap_or(now)
}
