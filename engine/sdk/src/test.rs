//! What a module knows about a test: whether one runs, and its clock. The engine
//! gives the address of its own two numbers with the host table. Each library has
//! its own pointer to them, so `now()` needs no handle. Outside a test the
//! pointer is null, and reading the time costs one load more.

use std::ptr;
use std::sync::atomic::{AtomicPtr, Ordering::Acquire, Ordering::Relaxed, Ordering::Release};
use std::time::{Duration, Instant, SystemTime};

use v2_abi as abi;

static SHARED: AtomicPtr<abi::Test> = AtomicPtr::new(ptr::null_mut());

/// Keeps the pointer of the host table, when the engine is new enough to have one.
///
/// # Safety
/// `host` is a table of the engine, and `test` in it is null or lives as long as
/// the program.
pub(crate) unsafe fn learn(host: *const abi::Host) {
    let needed = std::mem::offset_of!(abi::Host, test) + size_of::<*const abi::Test>();
    // SAFETY: every table starts with its head.
    if (unsafe { (*host).head.size } as usize) < needed {
        return;
    }
    // SAFETY: the size says that the field is there.
    let test = unsafe { (&raw const (*host).test).read() };
    if !test.is_null() {
        SHARED.store(test.cast_mut(), Release);
    }
}

fn shared() -> Option<&'static abi::Test> {
    // SAFETY: only `learn` stores it, and it lives as long as the program.
    unsafe { SHARED.load(Acquire).as_ref() }
}

/// Whether a test client runs the app. Then nothing may leave the computer.
#[inline]
#[must_use]
pub fn on() -> bool {
    shared().is_some_and(|test| test.on.load(Relaxed) != 0)
}

/// How far the clock of the test is moved, in microseconds. 0 outside a test.
#[inline]
#[must_use]
pub fn offset() -> i64 {
    shared().map_or(0, |test| test.offset.load(Relaxed))
}

fn moved<T>(time: T, offset: i64, add: fn(&T, Duration) -> Option<T>, sub: fn(&T, Duration) -> Option<T>) -> T {
    let by = Duration::from_micros(offset.unsigned_abs());
    let moved = if offset < 0 { sub(&time, by) } else { add(&time, by) };
    moved.unwrap_or(time)
}

/// The time of day, as the test moved it. Use it for every time that is stored or
/// compared with a stored one. A time limit or a wait stays on the real clock.
#[inline]
#[must_use]
pub fn now() -> SystemTime {
    match offset() {
        0 => SystemTime::now(),
        offset => moved(SystemTime::now(), offset, |t, d| t.checked_add(d), |t, d| t.checked_sub(d)),
    }
}

/// The clock for what has an end and is kept in memory, such as a cache: it moves
/// with the test. Never for a time limit or a wait.
#[inline]
#[must_use]
pub fn instant() -> Instant {
    match offset() {
        0 => Instant::now(),
        offset => moved(Instant::now(), offset, |t, d| t.checked_add(d), |t, d| t.checked_sub(d)),
    }
}
