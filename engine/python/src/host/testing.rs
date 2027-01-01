//! What the test client switches on, and the time that Python reads.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{SystemTime, UNIX_EPOCH};

use pyo3::prelude::*;

use super::isolate;

/// Set by the test client around its run of the app. A variable of the
/// environment alone does not stop a mail from going out.
static TEST_CLIENT: AtomicBool = AtomicBool::new(false);

/// Whether the test client runs the app now.
pub(super) fn asked() -> bool {
    TEST_CLIENT.load(Relaxed)
}

/// The test client starts or ends. Only the modules that open while it runs, and
/// only with the module `testing` (which never opens in release), keep what they
/// would send and follow the clock of the test.
#[pyfunction]
pub(crate) fn test_run(py: Python<'_>, on: bool) {
    TEST_CLIENT.store(on, Relaxed);
    match on {
        true => isolate::begin(),
        // Removing what the run made may wait for a server.
        false => py.detach(isolate::end),
    }
}

/// Moves the clock of the test to this many microseconds from the real one.
/// False: no test runs, and the clock stays.
#[pyfunction]
pub(crate) fn test_clock(offset: i64) -> bool {
    v2_loader::set_test_offset(offset);
    v2_loader::testing()
}

/// How far the clock of the test is moved, in microseconds.
#[pyfunction]
pub(crate) fn test_clock_offset() -> i64 {
    v2_loader::test_offset()
}

/// The time of day in microseconds since 1970, as a test moved it.
#[pyfunction]
pub(crate) fn time_micros() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = since.map_or(0, |past| i64::try_from(past.as_micros()).unwrap_or(i64::MAX));
    now.saturating_add(v2_loader::test_offset())
}
