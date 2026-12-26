//! The fields of a row and the limits of a read, as the Python side sends them.
//! Each field is `[name, kind, required, nullable]`; `nullable` may be left out.

use v2_sdk::{Args, Error};

use crate::kind::Kind;

/// One column of the row class.
#[derive(Clone, Debug)]
pub(crate) struct Field {
    pub(crate) name: String,
    pub(crate) kind: Kind,
    pub(crate) required: bool,
    pub(crate) nullable: bool,
}

/// The limits of a read, in the order of `CsvLimits`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    pub(crate) max_bytes: usize,
    pub(crate) max_rows: usize,
    pub(crate) max_columns: usize,
    pub(crate) max_cell: usize,
    pub(crate) max_errors: usize,
}

pub(crate) fn fields(list: Args<'_>) -> Result<Vec<Field>, Error> {
    let mut fields = Vec::with_capacity(list.len());
    for index in 0..list.len() {
        fields.push(field(list.list(index)?)?);
    }
    Ok(fields)
}

fn field(args: Args<'_>) -> Result<Field, Error> {
    let name = args.text(0)?;
    let kind_name = args.text(1)?;
    let Some(kind) = Kind::parse(kind_name) else {
        let message = format!("the field {name} has the kind {kind_name}, and a CSV cell cannot hold it");
        return Err(Error::failed("bad_fields", message));
    };
    let nullable = if args.len() > 3 { args.bool(3)? } else { false };
    Ok(Field { name: name.to_owned(), kind, required: args.bool(2)?, nullable })
}

pub(crate) fn limits(args: Args<'_>) -> Result<Limits, Error> {
    Ok(Limits {
        max_bytes: count(&args, 0)?,
        max_rows: count(&args, 1)?,
        max_columns: count(&args, 2)?,
        max_cell: count(&args, 3)?,
        max_errors: count(&args, 4)?,
    })
}

fn count(args: &Args<'_>, index: usize) -> Result<usize, Error> {
    let value = args.int(index)?;
    usize::try_from(value).map_err(|_| Error::refused("bad_limits", format!("limit {index} must not be negative")))
}

/// The delimiter is one character, and not a character that the format uses itself.
pub(crate) fn delimiter(text: &str) -> Result<char, Error> {
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(one), None) if !matches!(one, '\r' | '\n' | '"') => Ok(one),
        _ => Err(Error::refused("bad_delimiter", "the delimiter must be one character, and not a line break or a quote")),
    }
}
