//! The JSON that `vector2` writes for editors, terminals and coding agents.
//! This crate is the only place where its shape is written down: serde types,
//! no logic.
//!
//! The command lines, run in the folder of the app:
//!
//! | Command | Answer |
//! | --- | --- |
//! | `vector2 check TARGET --flavor F --json` | [`Check`] |
//! | `vector2 explain --app TARGET --flavor F --json` | [`Explain`] |
//! | `vector2 call METHOD PATH --url URL --app TARGET --flavor F --json` | [`Call`] |
//! | `vector2 advise TARGET --flavor F --json` | [`Advise`] |
//! | `vector2 pulse --agents --json` | [`AgentsView`] |
//! | `vector2 pulse --follow --app TARGET --flavor F --json` | [`Pulse`], one a line |
//!
//! Rules of every answer:
//! - It is ONE line, the last one on standard output, also when the command
//!   fails. The app may print lines of its own while it is imported.
//! - It starts with `"format": 1`. A reader skips fields it does not know. A
//!   higher number means the reader is too old.
//! - `call` reads the body of the request from standard input, never from the
//!   command line. The bearer token is in the variable `VECTOR_TOKEN`.
//! - Files are relative to the folder of the app, with `/`. Lines and columns
//!   start at 1. A column counts characters.

mod advise;
mod agents;
mod call;
mod check;
mod explain;
mod pulse;
mod schema;

pub use advise::{Advise, Advised, AiStatus, Change};
pub use agents::{AgentRun, AgentStep, AgentsView, ToolAsk};
pub use call::{Call, Header, Step};
pub use check::{Check, Edit, Fix, Level, Problem};
pub use explain::{
    Contract, Event, Explain, Feature, Function, Method, MethodKind, OpenRead, Raised, Role, Route, Table,
    Unit, Way,
};
pub use pulse::{PartLine, Pulse, RequestLine, SecondLine, WorkerLine};
pub use schema::{Choice, Field, In, Param, Schema};

use serde::{Deserialize, Serialize};

/// The number this crate writes and the highest one it reads.
pub const FORMAT: u32 = 1;

/// Read first, so that a newer format gives a clear text and not a parse error.
///
/// ```json
/// {"format": 2}
/// ```
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Head {
    pub format: u32,
}

/// Where something is written. `line` is the line of the `def` or `class`
/// statement, not of its first decorator.
///
/// ```json
/// {"file": "features/orders/unit.py", "line": 12, "column": 5}
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    pub file: String,
    pub line: u32,
    #[serde(default)]
    pub column: u32,
    /// The end of the word that is meant, on the same line and not included. 0: only
    /// the start is known.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub end_column: u32,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde gives a reference
fn is_zero(number: &u32) -> bool {
    *number == 0
}
