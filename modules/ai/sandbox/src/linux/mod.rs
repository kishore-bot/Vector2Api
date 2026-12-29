//! One run on Linux: the parts are made here (`plan`), the isolated process is
//! made and set up in `child`, and watched here until it and all in it are gone.

mod child;
mod plan;
pub(crate) mod seccomp;
mod watch;

use std::io;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use v2_sdk::Error;

use crate::outcome::{Limits, Outcome};

fn refused(why: impl std::fmt::Display) -> Error {
    Error::refused(
        "E_UNAVAILABLE",
        format!(
            "this system cannot isolate the sandbox, so no code was run: {why}. It needs Linux 5.12 or newer \
             with user namespaces for this process (containers and some distributions turn them off)"
        ),
    )
}

fn failed(what: &str) -> Error {
    Error::failed("sandbox", format!("{what}: {}", io::Error::last_os_error()))
}

/// Runs `code` isolated, or refuses. `folder` is the app, which is hidden.
pub(crate) fn run(
    python: Option<&Path>,
    folder: &Path,
    code: &str,
    limits: &Limits,
    cancel: &AtomicBool,
) -> Result<Outcome, Error> {
    let plan = plan::Plan::new(python, folder, code, limits)?;
    watch::run(&plan, limits, cancel)
}
