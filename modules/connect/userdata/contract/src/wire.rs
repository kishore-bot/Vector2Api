//! The arguments and answers of the two services, for both sides.

use v2_sdk::{Args, Error, Reply, Val};

/// The longest tenant or user name.
const MAX_NAME: usize = 256;

/// One call of either service.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ask {
    pub tenant: String,
    pub user: String,
    /// Where the block before stopped.
    pub after: Option<String>,
}

/// The rows of one table in an export block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub table: String,
    /// "" for rows that an erase removes, else why they stay.
    pub kept: String,
    /// Each row as a JSON object.
    pub rows: Vec<String>,
}

/// How many rows of one table a block of an erase removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Removed {
    pub table: String,
    pub count: i64,
}

fn odd() -> Error {
    Error::failed("bad_answer", "a person service gave an answer of another form. Update the modules together")
}

/// `[tenant, user, after or NULL]`. No tenant or no user is refused, never read
/// as "all".
///
/// # Errors
/// The arguments have another form.
pub fn read_args(args: &Args<'_>) -> Result<Ask, Error> {
    let name = |index: usize| -> Result<String, Error> {
        let text = args.text(index)?;
        if text.is_empty() || text.len() > MAX_NAME || text.contains('\0') {
            return Err(Error::refused("E_VALIDATION", "a tenant and a user have 1 to 256 bytes"));
        }
        Ok(text.to_owned())
    };
    let after = if args.is_null(2) { None } else { Some(args.text(2)?.to_owned()) };
    Ok(Ask { tenant: name(0)?, user: name(1)?, after })
}

fn or_null(next: Option<String>) -> Val {
    next.map_or(Val::Null, Val::Text)
}

/// The answer of `person_export/1`.
#[must_use]
pub fn export_reply(parts: Vec<Part>, next: Option<String>) -> Reply {
    let parts = parts.into_iter().map(|part| {
        Val::list([
            Val::Text(part.table),
            Val::Text(part.kept),
            Val::list(part.rows.into_iter().map(Val::Text)),
        ])
    });
    Reply::Value(Val::list([Val::list(parts), or_null(next)]))
}

/// The answer of `person_erase/1`.
#[must_use]
pub fn erase_reply(removed: Vec<Removed>, next: Option<String>) -> Reply {
    let removed =
        removed.into_iter().map(|one| Val::list([Val::Text(one.table), Val::Int(one.count)]));
    Reply::Value(Val::list([Val::list(removed), or_null(next)]))
}

fn text(value: Val) -> Result<String, Error> {
    match value {
        Val::Text(text) => Ok(text),
        _ => Err(odd()),
    }
}

fn list<const N: usize>(value: Val) -> Result<[Val; N], Error> {
    match value {
        Val::List(items) => items.try_into().map_err(|_| odd()),
        _ => Err(odd()),
    }
}

fn items(value: Val) -> Result<Vec<Val>, Error> {
    match value {
        Val::List(items) => Ok(items),
        _ => Err(odd()),
    }
}

fn cursor(value: Val) -> Result<Option<String>, Error> {
    match value {
        Val::Null => Ok(None),
        other => text(other).map(Some),
    }
}

/// Reads the answer of `person_export/1`.
///
/// # Errors
/// The answer has another form.
pub fn read_export(value: Val) -> Result<(Vec<Part>, Option<String>), Error> {
    let [parts, next] = list::<2>(value)?;
    let parts = items(parts)?.into_iter().map(|part| {
        let [table, kept, rows] = list::<3>(part)?;
        let rows = items(rows)?.into_iter().map(text).collect::<Result<_, _>>()?;
        Ok(Part { table: text(table)?, kept: text(kept)?, rows })
    });
    Ok((parts.collect::<Result<_, Error>>()?, cursor(next)?))
}

/// Reads the answer of `person_erase/1`.
///
/// # Errors
/// The answer has another form.
pub fn read_erase(value: Val) -> Result<(Vec<Removed>, Option<String>), Error> {
    let [removed, next] = list::<2>(value)?;
    let removed = items(removed)?.into_iter().map(|one| {
        let [table, count] = list::<2>(one)?;
        match count {
            Val::Int(count) => Ok(Removed { table: text(table)?, count }),
            _ => Err(odd()),
        }
    });
    Ok((removed.collect::<Result<_, Error>>()?, cursor(next)?))
}
