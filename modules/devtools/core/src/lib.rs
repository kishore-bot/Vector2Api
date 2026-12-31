//! What the guard and the context server share. It reads a project, the change
//! against Git and the Python of it, and says what a change does that a person
//! should know. Nothing here can approve anything, and nothing runs the code of
//! the project.

pub mod change;
pub mod credentials;
pub mod finding;
pub mod git;
mod moved;
pub mod policy;
pub mod python;
pub mod review;
pub mod rules;
pub mod state;
pub mod task;

#[cfg(test)]
mod tests;

pub use change::{Change, FileChange};
pub use finding::{Finding, Level, escape};
pub use review::{Options, Review, review};
