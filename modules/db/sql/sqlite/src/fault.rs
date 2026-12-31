//! SQLite errors as the faults of `v2-db`. SQLite names only the columns of a
//! unique rule and gives no name for a broken link, so both are named from the
//! prepared plan. The text of SQLite goes into the fault and is logged by the core.

use rusqlite::{Error, ErrorCode, ffi};
use v2_db::driver::Fault;

use crate::prepare::Names;

/// A fault of a statement, with its names for the unique rules and the link.
#[must_use]
pub fn statement(error: &Error, names: &Names) -> Fault {
    classify(error, Some(names))
}

/// A fault that no statement owns (BEGIN, COMMIT, ROLLBACK).
#[must_use]
pub fn plain(error: &Error) -> Fault {
    classify(error, None)
}

fn classify(error: &Error, names: Option<&Names>) -> Fault {
    let Error::SqliteFailure(failure, message) = error else {
        return Fault::Broken(error.to_string());
    };
    let text = message.clone().unwrap_or_else(|| failure.to_string());
    match failure.code {
        ErrorCode::ConstraintViolation => constraint(failure.extended_code.get(), text, names),
        ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked => Fault::Contended(text),
        // The progress handler stopped the statement: the statement limit.
        ErrorCode::OperationInterrupted => Fault::TooSlow,
        // A value past what a column or a whole number can hold (`vector2_int`).
        ErrorCode::TooBig => Fault::Form(text),
        ErrorCode::CannotOpen | ErrorCode::DiskFull => Fault::Unavailable(text),
        _ => Fault::Broken(text),
    }
}

fn constraint(extended: i32, text: String, names: Option<&Names>) -> Fault {
    let delete = names.is_some_and(|names| names.delete);
    match extended {
        ffi::SQLITE_CONSTRAINT_UNIQUE | ffi::SQLITE_CONSTRAINT_PRIMARYKEY => Fault::Taken {
            rule: names.map_or_else(|| text.clone(), |names| names.taken_rule(&text)),
        },
        // A RESTRICT delete stops with the foreign key code, which the docs say comes
        // back at once. A trigger's RAISE may come as well: a delete is InUse for both.
        ffi::SQLITE_CONSTRAINT_FOREIGNKEY | ffi::SQLITE_CONSTRAINT_TRIGGER if delete => Fault::InUse { rule: text },
        // "NOT NULL constraint failed: table.column"
        ffi::SQLITE_CONSTRAINT_NOTNULL => column("required", text.rsplit('.').next(), &text),
        // "CHECK constraint failed: name", or the expression when it has no name.
        ffi::SQLITE_CONSTRAINT_CHECK => column("check", text.split_once("failed: ").map(|(_, name)| name), &text),
        ffi::SQLITE_CONSTRAINT_FOREIGNKEY => Fault::Missing {
            field: names.map_or_else(String::new, Names::link_name),
        },
        _ => Fault::Form(text),
    }
}

fn column(rule: &'static str, name: Option<&str>, text: &str) -> Fault {
    Fault::Column { rule, name: name.unwrap_or_default().into(), text: text.into() }
}
