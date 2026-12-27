//! Real runs on this kernel. A refusal fails a test: nothing here is skipped
//! because the isolation is missing.

mod escapes;
mod limits;

use std::path::Path;
use std::sync::atomic::AtomicBool;

use v2_sdk::Error;

use crate::linux;
use crate::outcome::{Limits, Outcome};

pub(super) fn limits() -> Limits {
    Limits { seconds: 10, memory_mb: 256, output: 64 * 1024 }
}

pub(super) fn run_as(code: &str, limits: &Limits, folder: &Path) -> Result<Outcome, Error> {
    linux::run(None, folder, code, limits, &AtomicBool::new(false))
}

pub(super) fn run(code: &str) -> Outcome {
    run_as(code, &limits(), Path::new("")).expect("isolated")
}

pub(super) fn out(done: &Outcome) -> String {
    String::from_utf8_lossy(&done.stdout).into_owned()
}

/// The code prints `ok` after its own checks; anything else shows what it saw.
pub(super) fn holds(code: &str) {
    let done = run(code);
    let errors = String::from_utf8_lossy(&done.stderr);
    assert_eq!((out(&done).trim(), done.code), ("ok", 0), "{errors}");
}

/// What a piece of code that tries `expression` prints first: it must be refused.
pub(super) const TRIED: &str = "
import os, sys
def refused(action):
    try:
        action()
    except (OSError, RuntimeError, MemoryError, ImportError):
        return True
    print('got through:', action.__name__)
    sys.exit(3)
";
