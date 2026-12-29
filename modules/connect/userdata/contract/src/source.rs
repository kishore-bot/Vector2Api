//! One table of a module that names a user, and the two walks over such tables.

use serde_json::{Map, Value};
use v2_db_use::{Col, Fun, Param, Row, Store, Time};
use v2_sdk::Error;

use crate::wire::{Ask, Part, Removed};

/// A column that an export shows. Secrets, hashes and tokens are never listed.
#[derive(Clone, Copy)]
pub enum Shown {
    Text(Col),
    /// A text that may be empty.
    Maybe(Col),
    Int(Col),
    Bool(Col),
    /// Seconds since 1970, from a time column.
    Time(Col),
}

/// Rows of a table that do not go like the others.
pub struct Other {
    /// Says which rows these are.
    pub goes: fn(&Row) -> Result<bool, Error>,
    /// What is done with them, such as a job that stays without the user. None:
    /// they cannot go yet, such as a saga that runs.
    pub instead: Option<Fun>,
    /// Of the rest, what something that runs still needs. Each takes `[ids]` and
    /// gives, in this column, those that cannot go yet.
    pub needed: &'static [(Fun, Col)],
}

/// One table with rows of a person.
///
/// `page` takes `[tenant, user, cursor]` and is a `page` step that gives the key,
/// the tenant column, the user column and every shown column. When `scoped`, or
/// without a tenant column, the tenant is left out of the arguments and columns. `drop` takes `[ids]` and counts the rows.
pub struct Source {
    /// The table as the report names it.
    pub table: &'static str,
    /// Why an erase leaves the rows; "" when it removes them.
    pub kept: &'static str,
    pub page: Fun,
    /// None only for rows that are kept.
    pub drop: Option<Fun>,
    pub other: Option<Other>,
    /// The database module adds the tenant itself.
    pub scoped: bool,
    pub key: Col,
    /// None: the table has none, and the module has checked the tenant itself.
    pub tenant: Option<Col>,
    pub user: Col,
    /// What the user column holds for this user id.
    pub named: fn(&str) -> String,
    pub shown: &'static [Shown],
}

fn show(row: &Row, shown: &[Shown]) -> Result<String, Error> {
    let mut map = Map::with_capacity(shown.len());
    for one in shown {
        let (col, value) = match *one {
            Shown::Text(col) => (col, Value::from(row.get::<String>(col)?)),
            Shown::Maybe(col) => (col, Value::from(row.get::<Option<String>>(col)?)),
            Shown::Int(col) => (col, Value::from(row.get::<i64>(col)?)),
            Shown::Bool(col) => (col, Value::from(row.get::<bool>(col)?)),
            Shown::Time(col) => (col, Value::from(row.get::<Time>(col)?.0 / 1_000_000)),
        };
        map.insert(col.name().to_owned(), value);
    }
    Ok(Value::Object(map).to_string())
}

/// One page of a source: the rows that are exactly of this person, and the cursor.
async fn page(
    store: &Store,
    source: &Source,
    ask: &Ask,
    cursor: Option<String>,
) -> Result<(Vec<Row>, Option<String>), Error> {
    let person = (source.named)(&ask.user);
    let mut args: Vec<Param> = Vec::with_capacity(3);
    let mut scope = None;
    let column = source.tenant.filter(|_| !source.scoped);
    if source.scoped {
        scope = Some(ask.tenant.as_str());
    } else if column.is_some() {
        args.push(ask.tenant.as_str().into());
    }
    args.push(person.as_str().into());
    args.push(cursor.into());
    let (mut rows, next) = store.run(source.page, None, scope, &args).await?.page()?;
    // Some databases compare without case: another tenant or user is never taken.
    let exact = |row: &Row| -> Result<bool, Error> {
        let tenant = match column {
            Some(column) => row.get::<String>(column)? == ask.tenant,
            None => true,
        };
        Ok(tenant && row.get::<String>(source.user)? == person)
    };
    let mut bad = None;
    rows.retain(|row| exact(row).unwrap_or_else(|error| {
        bad = Some(error);
        false
    }));
    match bad {
        Some(error) => Err(error),
        None => Ok((rows, next)),
    }
}

fn place(after: Option<&str>, sources: usize) -> Result<(usize, Option<String>), Error> {
    let Some(after) = after else { return Ok((0, None)) };
    let wrong = || Error::refused("E_VALIDATION", "this cursor is not from the block before");
    let (at, cursor) = after.split_once(':').ok_or_else(wrong)?;
    let at: usize = at.parse().map_err(|_| wrong())?;
    if at >= sources {
        return Err(wrong());
    }
    Ok((at, (!cursor.is_empty()).then(|| cursor.to_owned())))
}

fn after(at: usize, cursor: Option<String>, sources: usize) -> Option<String> {
    match cursor {
        Some(cursor) => Some(format!("{at}:{cursor}")),
        None => (at + 1 < sources).then(|| format!("{}:", at + 1)),
    }
}

/// One block of an export: one page of one source.
///
/// # Errors
/// The cursor is wrong, or the database says no.
pub async fn export(
    store: &Store,
    sources: &[Source],
    ask: &Ask,
) -> Result<(Vec<Part>, Option<String>), Error> {
    if sources.is_empty() {
        return Ok((Vec::new(), None));
    }
    let (at, cursor) = place(ask.after.as_deref(), sources.len())?;
    let source = &sources[at];
    let (rows, next) = page(store, source, ask, cursor).await?;
    let rows = rows.iter().map(|row| show(row, source.shown)).collect::<Result<_, _>>()?;
    let part = Part { table: source.table.to_owned(), kept: source.kept.to_owned(), rows };
    Ok((vec![part], after(at, next, sources.len())))
}

/// Removes the rows of a page that may go now, and counts them.
async fn take(store: &Store, source: &Source, drop: Fun, ask: &Ask, rows: &[Row]) -> Result<i64, Error> {
    let scope = source.scoped.then_some(ask.tenant.as_str());
    let mut ids = Vec::with_capacity(rows.len());
    let mut others = Vec::new();
    for row in rows {
        let id = row.get::<String>(source.key)?;
        match &source.other {
            Some(other) if (other.goes)(row)? => others.push(id),
            _ => ids.push(id),
        }
    }
    for &(needed, column) in source.other.as_ref().map_or(&[][..], |other| other.needed) {
        if ids.is_empty() {
            break;
        }
        for row in store.run(needed, None, scope, &[ids.clone().into()]).await?.rows()? {
            let stays = row.get::<String>(column)?;
            ids.retain(|id| *id != stays);
        }
    }
    let mut count = 0;
    if !ids.is_empty() {
        count += store.run(drop, None, scope, &[ids.into()]).await?.count()?;
    }
    if let Some(instead) = source.other.as_ref().and_then(|other| other.instead)
        && !others.is_empty()
    {
        count += store.run(instead, None, scope, &[others.into()]).await?.count()?;
    }
    Ok(count)
}

/// One block of an erase. It always removes the first rows that can go, so a
/// block that runs again after a crash finds only what is still there. The cursor
/// of a source stays until none of its rows can go. Those that cannot go yet (a
/// job that runs) hold back neither the rows behind them nor the next source: the
/// module `userdata` counts at the end, finds them and comes again.
///
/// # Errors
/// The cursor is wrong, or the database says no.
pub async fn erase(
    store: &Store,
    sources: &[Source],
    ask: &Ask,
) -> Result<(Vec<Removed>, Option<String>), Error> {
    if sources.is_empty() {
        return Ok((Vec::new(), None));
    }
    let (at, _) = place(ask.after.as_deref(), sources.len())?;
    let source = &sources[at];
    let done = |count, stay: bool| {
        let next = if stay { Some(format!("{at}:")) } else { after(at, None, sources.len()) };
        (vec![Removed { table: source.table.to_owned(), count }], next)
    };
    let Some(drop) = source.drop.filter(|_| source.kept.is_empty()) else {
        return Ok(done(0, false));
    };
    let mut cursor = None;
    loop {
        let (rows, next) = page(store, source, ask, cursor).await?;
        let count = take(store, source, drop, ask, &rows).await?;
        if count > 0 {
            return Ok(done(count, true));
        }
        match next {
            Some(next) => cursor = Some(next),
            None => return Ok(done(0, false)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{after, place};

    #[test]
    fn a_cursor_names_a_source_and_its_page() {
        assert_eq!(place(None, 3).unwrap(), (0, None));
        assert_eq!(place(Some("2:abc"), 3).unwrap(), (2, Some("abc".into())));
        assert_eq!(after(0, None, 3), Some("1:".into()));
        assert_eq!(after(0, Some("k".into()), 3), Some("0:k".into()));
        assert_eq!(after(2, None, 3), None);
        for bad in ["3:", "x:", "1"] {
            assert!(place(Some(bad), 3).is_err(), "{bad}");
        }
    }
}
