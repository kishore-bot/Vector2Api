//! What a call can end with: a refusal (a `check`, a limit or a rule of the engine),
//! or a fault of the database. Clients get the engine's codes and short texts. The
//! database text never goes to a client; it stays in the fault for the log.

use std::fmt;

use crate::driver::Fault;
use crate::plan::Refusal;

/// Other rows still point to the row. The engine code is `E_CONFLICT`.
pub const IN_USE: &str = "E_IN_USE";
/// A statement took too long. The engine code is `E_UNAVAILABLE`.
pub const SLOW: &str = "E_TOO_SLOW";

#[derive(Clone, Debug, PartialEq)]
pub enum Failure {
    /// A `check`, a limit or an engine rule said no. The text may be shown to the client.
    Refused(Refusal),
    /// The database or the call failed. The detail is for the log.
    Fault(Fault),
    /// One of the other two, and the fields of the model that it is about.
    Marked(Box<Failure>, Vec<Mark>),
}

/// A field that a refusal or a fault names, and the rule it breaks. The engine
/// turns it into an entry of `fields` under the name the client sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mark {
    pub field: Box<str>,
    pub rule: &'static str,
}

impl Failure {
    /// A refusal with an engine code, for example `E_FORBIDDEN`.
    #[must_use]
    pub fn refused(code: &str, message: &str) -> Self {
        Self::Refused(Refusal {
            code: code.into(),
            message: message.into(),
        })
    }

    /// The engine code of a fault, and the text for the client. Faults that the
    /// client cannot act on (`Closed`, `Broken`) have no text of their own.
    #[must_use]
    pub fn fault_answer(fault: &Fault) -> (&'static str, String) {
        match fault {
            // The bridge to the engine knows E_UNAVAILABLE; other refused codes would
            // be shown as a client error (400), which would blame the client.
            Fault::Unavailable(_) | Fault::Contended(_) => ("E_UNAVAILABLE", "the database is busy, try again".into()),
            Fault::TooSlow => ("E_UNAVAILABLE", "the database took too long, try again".into()),
            Fault::Taken { .. } | Fault::InUse { .. } => ("E_CONFLICT", "the request clashes with the current state".into()),
            Fault::Missing { field } => ("E_NOT_FOUND", format!("{field} not found")),
            Fault::Form(_) | Fault::Column { .. } => ("E_VALIDATION", "a value does not have the form the database expects".into()),
            Fault::Closed => ("E_INTERNAL", "the transaction is closed".into()),
            Fault::Broken(_) => ("E_INTERNAL", "the call could not be done".into()),
        }
    }

    /// A finer code for two faults that share the engine code with another one. It
    /// is given only to a caller that asks for it (a module, through
    /// `v2-db-use`): the engine knows the codes of `fault_answer` alone.
    #[must_use]
    pub fn fine_code(fault: &Fault) -> Option<&'static str> {
        match fault {
            Fault::InUse { .. } => Some(IN_USE),
            Fault::TooSlow => Some(SLOW),
            _ => None,
        }
    }

    /// Whether the client may see this failure's code and text. Only the refusals
    /// and the faults that a client can act on are shown.
    #[must_use]
    pub fn shown(&self) -> bool {
        match self {
            Self::Refused(_) => true,
            Self::Fault(fault) => !matches!(fault, Fault::Closed | Fault::Broken(_)),
            Self::Marked(inner, _) => inner.shown(),
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(refusal) => write!(f, "{}: {}", refusal.code, refusal.message),
            Self::Fault(fault) => write!(f, "{fault:?}"),
            Self::Marked(inner, _) => inner.fmt(f),
        }
    }
}

impl From<Fault> for Failure {
    fn from(fault: Fault) -> Self {
        Self::Fault(fault)
    }
}
