//! The parts of `vector2 guard` and `vector2 task`: grants and tasks that only
//! a person at a terminal makes, hooks for agents, and their setup.

// Printing does not panic when the reader is gone.
#[path = "../../../../engine/cli/src/quiet.rs"]
#[macro_use]
mod quiet;

pub mod hook;
pub mod person;
pub mod setup;
pub mod store;

#[cfg(test)]
mod tests;

use std::io;
use std::path::PathBuf;

use v2_devtools_core::{git, state};

/// The top of the repository around the current folder, and the home folder.
pub fn places() -> io::Result<(PathBuf, PathBuf)> {
    let here = std::env::current_dir()?;
    Ok((git::root(&here)?, state::home()?))
}
