//! Errors of the driver as faults. The text goes to the log only.

use mongodb::error::{Error, ErrorKind, TRANSIENT_TRANSACTION_ERROR, WriteFailure};
use v2_db::driver::Fault;

const DUPLICATE: i32 = 11_000;
const WRITE_CONFLICT: i32 = 112;
const LOCK_TIMEOUT: i32 = 24;
const TOO_SLOW: i32 = 50;
/// `$toLong` of a number that does not fit 64 bits.
const CONVERSION: i32 = 241;
const INVALID_DOCUMENT: i32 = 121;
const TOO_LARGE: i32 = 10_334;
/// Among much else: `$inc` of a number past 64 bits, which the message names.
const BAD_VALUE: i32 = 2;

/// The first server code of an error, and its message.
fn server(error: &Error) -> Option<(i32, &str)> {
    match &*error.kind {
        ErrorKind::Command(command) => Some((command.code, &command.message)),
        ErrorKind::Write(WriteFailure::WriteError(write)) => Some((write.code, &write.message)),
        ErrorKind::Write(WriteFailure::WriteConcernError(concern)) => Some((concern.code, &concern.message)),
        ErrorKind::InsertMany(many) => many
            .write_errors
            .as_ref()
            .and_then(|errors| errors.first())
            .map(|write| (write.code, write.message.as_str())),
        _ => None,
    }
}

/// The index of `... index: NAME dup key: {...}`. The values of the user come
/// after it, so only the first match counts.
pub(crate) fn index_of(message: &str) -> &str {
    message
        .split_once(" index: ")
        .and_then(|(_, rest)| rest.split_once(" dup key"))
        .map_or("", |(name, _)| name.trim())
}

/// The fault of a server code, for errors that come inside a reply.
pub(crate) fn of_code(code: i32, message: &str) -> Fault {
    match code {
        DUPLICATE => Fault::Taken { rule: index_of(message).to_owned() },
        WRITE_CONFLICT | LOCK_TIMEOUT => Fault::Contended(message.to_owned()),
        TOO_SLOW => Fault::TooSlow,
        CONVERSION => Fault::Form(format!("a number is too big for an int: {message}")),
        BAD_VALUE if message.contains("Failed to apply $inc") => Fault::Form(format!("a number is too big for an int: {message}")),
        INVALID_DOCUMENT | TOO_LARGE => Fault::Form(message.to_owned()),
        _ => Fault::Broken(format!("MongoDB error {code}: {message}")),
    }
}

/// The fault of a statement. A commit has its own rules, in `tx`.
pub(crate) fn fault(error: &Error) -> Fault {
    let found = server(error);
    if let Some((DUPLICATE, message)) = found {
        return Fault::Taken { rule: index_of(message).to_owned() };
    }
    if error.contains_label(TRANSIENT_TRANSACTION_ERROR) {
        return Fault::Contended(error.to_string());
    }
    if let Some((code, message)) = found {
        return of_code(code, message);
    }
    match &*error.kind {
        ErrorKind::Io(_)
        | ErrorKind::ServerSelection { .. }
        | ErrorKind::ConnectionPoolCleared { .. }
        | ErrorKind::DnsResolve { .. }
        | ErrorKind::Authentication { .. } => Fault::Unavailable(error.to_string()),
        _ => Fault::Broken(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_increment_past_64_bits_is_the_callers_number_not_a_broken_database() {
        let text = "Plan executor error during update :: caused by :: Failed to apply $inc operations to current \
                    value ((NumberLong)9223372036854775000) for document {_id: 1}";
        assert!(matches!(of_code(BAD_VALUE, text), Fault::Form(_)));
        assert!(matches!(of_code(BAD_VALUE, "another bad value"), Fault::Broken(_)));
    }

    #[test]
    fn the_index_of_a_duplicate_is_read_before_the_values() {
        let text = "E11000 duplicate key error collection: app.t index: t_a_key dup key: { a: \" index: x dup key\" }";
        assert_eq!(index_of(text), "t_a_key");
        assert_eq!(index_of("no index here"), "");
    }
}
