//! What the database says about itself: the history, the indexes that are still
//! to be built, and the schema that the history expects.

use std::collections::BTreeSet;

use crate::error::Error;
use crate::history::Revision;
use crate::postgres as pg;
use crate::snapshot::Snapshot;
use crate::sql::Sql;
use crate::step::OwnIndex;

/// The history of the database against the revision files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum History {
    /// The first `0` files are applied, with the same checksums.
    Known(usize),
    /// Every file is applied, and `0` revisions more that the folder does not have.
    Ahead(usize),
    /// The revision of this version differs from what was applied.
    Changed(u32),
}

/// An index of an applied revision that is not built yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Open {
    pub version: u32,
    pub index: OwnIndex,
}

pub(crate) async fn exec<S: Sql>(sql: &mut S, text: &str, args: &[String]) -> Result<Vec<Vec<String>>, Error> {
    sql.rows(text, args).await.map_err(Error::Database)
}

pub(crate) fn yes(rows: &[Vec<String>]) -> bool {
    rows.first().and_then(|row| row.first()).is_some_and(|cell| cell == "t" || cell == "true")
}

/// Reads the history and compares it with the files. Only reads.
pub(crate) async fn history<S: Sql>(sql: &mut S, revisions: &[Revision]) -> Result<History, Error> {
    // Before the first migration the history table does not exist yet: nothing is applied.
    if !yes(&exec(sql, pg::TABLE_PRESENT, &[]).await?) {
        return Ok(History::Known(0));
    }
    let rows = exec(sql, pg::READ_HISTORY, &[]).await?;
    for (row, revision) in rows.iter().zip(revisions) {
        let same = row.len() == 2
            && row[0] == revision.body.version.to_string()
            && row[1] == revision.checksum;
        if !same {
            return Ok(History::Changed(revision.body.version));
        }
    }
    Ok(match rows.len().checked_sub(revisions.len()) {
        Some(extra) if extra > 0 => History::Ahead(extra),
        _ => History::Known(rows.len()),
    })
}

/// The number of applied revisions, for the words that need the files and the
/// database to agree.
pub(crate) async fn recorded<S: Sql>(sql: &mut S, revisions: &[Revision]) -> Result<usize, Error> {
    match history(sql, revisions).await? {
        History::Known(count) => Ok(count),
        History::Ahead(extra) => Err(Error::History(format!(
            "the database has {} applied revisions but the folder has {}: restore the missing files",
            revisions.len() + extra,
            revisions.len()
        ))),
        History::Changed(version) => Err(Error::History(changed(version))),
    }
}

pub(crate) fn changed(version: u32) -> String {
    format!(
        "migration history mismatch at version {version}: restore the changed file or the database history"
    )
}

/// The indexes still to be built. Only reads.
pub(crate) async fn open_indexes<S: Sql>(sql: &mut S) -> Result<Vec<Open>, Error> {
    if !yes(&exec(sql, pg::OPEN_PRESENT, &[]).await?) {
        return Ok(Vec::new());
    }
    exec(sql, pg::READ_OPEN, &[])
        .await?
        .into_iter()
        .map(|row| {
            let bad = || Error::History("the table vector2_open_indexes has a row that is not ours".into());
            let [version, table, name] = <[String; 3]>::try_from(row).map_err(|_| bad())?;
            let version = version.parse().map_err(|_| bad())?;
            Ok(Open { version, index: OwnIndex { table, name } })
        })
        .collect()
}

/// The snapshot without these indexes. They are compared only when they are built.
pub(crate) fn without<'a>(mut snapshot: Snapshot, indexes: impl IntoIterator<Item = &'a OwnIndex>) -> Snapshot {
    for index in indexes {
        if let Some(table) = snapshot.get_mut(&index.table) {
            table.indexes.remove(&index.name);
        }
    }
    snapshot
}

pub(crate) fn schema_after(revisions: &[Revision], count: usize) -> Snapshot {
    if count == 0 {
        Snapshot::new()
    } else {
        revisions[count - 1].body.schema.clone()
    }
}

/// Every table that the history or the models name: the live read covers them all.
pub(crate) fn names_of(revisions: &[Revision], target: &Snapshot) -> BTreeSet<String> {
    revisions
        .iter()
        .flat_map(|revision| revision.body.schema.keys().cloned())
        .chain(target.keys().cloned())
        .collect()
}
