//! Errors of the server, by SQLSTATE. The text of the server goes to the log
//! only; the client gets the class of the fault and a safe message.

use tokio_postgres::error::SqlState;
use v2_db::driver::Fault;

/// How a `Broken` of a statement in a transaction that a fault ended begins.
pub(crate) const AFTER_FAILED: &str = "statement after a failed one";

/// The fault of a failed call to the server.
pub(crate) fn fault(error: &tokio_postgres::Error) -> Fault {
    let Some(db) = error.as_db_error() else {
        // No answer from the server at all: the connection is gone or was never made.
        return Fault::Unavailable(error.to_string());
    };
    let state = db.code();
    let constraint = db.constraint().unwrap_or("").to_owned();
    let message = db.message();
    if *state == SqlState::UNIQUE_VIOLATION {
        return Fault::Taken { rule: constraint };
    }
    if *state == SqlState::FOREIGN_KEY_VIOLATION {
        // Missing for every write. A delete that a row still points to is turned
        // into InUse by the driver, which knows the operation; the server text is
        // never read here, since it depends on the language of the server.
        return Fault::Missing { field: constraint };
    }
    // PostgreSQL 18 names a delete that `ON DELETE RESTRICT` stops like this.
    if *state == SqlState::RESTRICT_VIOLATION {
        return Fault::InUse { rule: constraint };
    }
    if *state == SqlState::T_R_SERIALIZATION_FAILURE
        || *state == SqlState::T_R_DEADLOCK_DETECTED
        || *state == SqlState::LOCK_NOT_AVAILABLE
    {
        return Fault::Contended(message.to_owned());
    }
    if *state == SqlState::QUERY_CANCELED {
        return Fault::TooSlow;
    }
    if *state == SqlState::IN_FAILED_SQL_TRANSACTION {
        return Fault::Broken(format!("{AFTER_FAILED}: {message}"));
    }
    let code = state.code();
    // A null in a column that takes none names it; a check gives its own name.
    if *state == SqlState::NOT_NULL_VIOLATION && let Some(column) = db.column() {
        return Fault::Column { rule: "required", name: column.into(), text: message.into() };
    }
    if *state == SqlState::CHECK_VIOLATION && !constraint.is_empty() {
        return Fault::Column { rule: "check", name: constraint, text: message.into() };
    }
    // Data exceptions and the other integrity rules: the value is the problem.
    if code.starts_with("22") || code.starts_with("23") {
        return Fault::Form(message.to_owned());
    }
    if code.starts_with("08") || code.starts_with("53") || code.starts_with("57P") {
        return Fault::Unavailable(message.to_owned());
    }
    Fault::Broken(format!("{code}: {message}"))
}

/// True when the connection cannot be used again.
pub(crate) fn lost(fault: &Fault) -> bool {
    matches!(fault, Fault::Unavailable(_) | Fault::Broken(_) | Fault::TooSlow)
}
