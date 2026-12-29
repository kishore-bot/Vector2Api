//! The service `csv.read/1`. Args: `[BYTES data, LIST fields, LIST limits, TEXT delimiter]`.
//! Answers `[good, errors, bad_lines]`, or a refusal with code `E_CSV` when the
//! whole file cannot be taken.

use v2_sdk::{Args, Error, Reply};

use crate::sheet::{self, LineError};
use crate::spec;

pub(crate) fn read(_state: &(), args: Args<'_>) -> Result<Reply, Error> {
    let data = args.bytes(0)?;
    let fields = spec::fields(args.list(1)?)?;
    let limits = spec::limits(args.list(2)?)?;
    let delimiter = spec::delimiter(args.text(3)?)?;
    match sheet::read(data, &fields, limits, delimiter) {
        Ok(sheet) => Ok(Reply::from(sheet.into_val())),
        Err(errors) => Err(rejected(&errors)),
    }
}

/// The refusal of a whole file. Its text names the first problem, as in 1.0.0.
pub(crate) fn rejected(errors: &[LineError]) -> Error {
    let Some(first) = errors.first() else {
        return Error::refused("E_CSV", "the CSV file is not valid");
    };
    let place = if first.field.is_empty() {
        format!("line {}", first.line)
    } else {
        format!("line {}, {}", first.line, first.field)
    };
    Error::refused("E_CSV", format!("the CSV file is not valid. {place}: {}", first.message))
}
