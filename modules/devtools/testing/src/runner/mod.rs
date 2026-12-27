//! `vector2 test --fuzz` on an app: every route gets made-up input from its
//! declared types, in a process of its own that the parent watches. A handler
//! that blocks or ends the process is so seen as any other finding.

mod args;
mod drive;
pub mod launch;
mod report;
mod worker;

pub use args::{Options, parse};
pub use drive::{Limits, run};
pub use report::{Finding, Repeat, Report};
pub use worker::Start;
