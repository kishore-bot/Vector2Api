//! What a person made by hand in a database that `create` or another tool made:
//! indexes and unique or other rules that no model and no revision file has. A
//! takeover leaves them in place for good: they are written into the database
//! itself (other databases of the same app have other ones), and every later look
//! leaves them out, so they are never planned for removal and never drift.

use std::collections::{BTreeMap, BTreeSet};

use crate::database::Database;
use crate::error::Error;
use crate::history::Revision;
use crate::postgres as pg;
use crate::snapshot::{Snapshot, same_text};
use crate::sql::Sql;
use crate::state::{exec, schema_after};

/// `(table, name)` of an index or a rule, as the snapshot names it.
pub type Kept = BTreeSet<(String, String)>;

fn has(snapshot: &Snapshot, table: &str, name: &str) -> bool {
    snapshot.get(table).is_some_and(|spec| spec.indexes.contains_key(name) || spec.rules.contains_key(name))
}

/// Whether the models or a revision file have this entry.
fn ours(revisions: &[Revision], target: &Snapshot, table: &str, name: &str) -> bool {
    has(target, table, name) || revisions.iter().any(|revision| has(&revision.body.schema, table, name))
}

/// The kept entries after the table renames of a revision, and those that move, as
/// `(old table, new table, name)`. A key with a point renames a column.
pub(crate) fn renamed(kept: &Kept, renames: &BTreeMap<String, String>) -> (Kept, Vec<(String, String, String)>) {
    let mut after = Kept::new();
    let mut moved = Vec::new();
    for (table, name) in kept {
        match renames.get(table) {
            Some(new) => {
                moved.push((table.clone(), new.clone(), name.clone()));
                after.insert((new.clone(), name.clone()));
            }
            None => {
                after.insert((table.clone(), name.clone()));
            }
        }
    }
    (after, moved)
}

/// Writes the moved entries into the database: all old ones go first, so two
/// tables can swap their names. Inside the transaction of the revision.
pub(crate) async fn follow<S: Sql>(sql: &mut S, moved: &[(String, String, String)]) -> Result<(), Error> {
    for (old, _, name) in moved {
        exec(sql, pg::DELETE_KEPT, &[old.clone(), name.clone()]).await?;
    }
    for (_, new, name) in moved {
        exec(sql, pg::INSERT_KEPT, &[new.clone(), name.clone()]).await?;
    }
    Ok(())
}

/// `snapshot` without the entries of `kept`. With `vanish` a table that only they
/// made is gone too: Neo4j has no empty labels, MongoDB has empty collections.
pub(crate) fn strip(mut snapshot: Snapshot, kept: &Kept, vanish: bool) -> Snapshot {
    for (table, name) in kept {
        let Some(spec) = snapshot.get_mut(table) else { continue };
        let removed = spec.indexes.remove(name).is_some() | spec.rules.remove(name).is_some();
        if vanish && removed && spec.columns.is_empty() && spec.indexes.is_empty() && spec.rules.is_empty() {
            snapshot.remove(table);
        }
    }
    snapshot
}

fn text_of<'a>(snapshot: &'a Snapshot, table: &str, name: &str) -> Option<&'a String> {
    snapshot.get(table).and_then(|spec| spec.rules.get(name).or_else(|| spec.indexes.get(name)))
}

/// What is kept in this database and still hidden. `count` revisions are applied.
/// A kept entry that the models (or a file that waits) have since then, and that is
/// still there, needs a person: it was not made by a revision.
pub(crate) async fn stored<D: Database, S: Sql>(
    d: &D,
    sql: &mut S,
    revisions: &[Revision],
    target: &Snapshot,
    count: usize,
    live: &Snapshot,
) -> Result<Kept, Error> {
    let applied = schema_after(revisions, count);
    let mut kept = Kept::new();
    for (table, name) in d.kept(sql).await? {
        if has(&applied, &table, &name) {
            continue;
        }
        if !ours(revisions, target, &table, &name) {
            kept.insert((table, name));
        } else if has(live, &table, &name) {
            return Err(Error::Plan(format!(
                "{table}: {name} was made by hand, and the models have it now. Nothing was changed; drop it by \
                 hand, then run it again"
            )));
        }
    }
    Ok(kept)
}

/// The live schema without what is kept, and what that is. A database without a
/// history (`recorded` 0) keeps everything that is not ours.
pub(crate) async fn hide<D: Database, S: Sql>(
    d: &D,
    sql: &mut S,
    revisions: &[Revision],
    target: &Snapshot,
    recorded: usize,
    live: Snapshot,
) -> Result<(Snapshot, Kept), Error> {
    if !d.keeps() {
        return Ok((live, Kept::new()));
    }
    let mut kept = stored(d, sql, revisions, target, recorded, &live).await?;
    if recorded == 0 {
        for (table, spec) in &live {
            for (name, text) in spec.indexes.iter().chain(&spec.rules) {
                if !ours(revisions, target, table, name) {
                    second_key(table, name, spec.rules.get(name), target)?;
                    collides(table, name, text, target)?;
                    kept.insert((table.clone(), name.clone()));
                } else {
                    changed_by_hand(table, name, text, revisions, target)?;
                }
            }
        }
    }
    Ok((strip(live, &kept, d.empty_is_absent()), kept))
}

/// An entry under a name of ours with another definition would be dropped and made
/// again, and what was made by hand stays.
fn changed_by_hand(
    table: &str,
    name: &str,
    text: &str,
    revisions: &[Revision],
    target: &Snapshot,
) -> Result<(), Error> {
    let files = revisions.iter().map(|revision| &revision.body.schema);
    let known = files.chain([target]).filter_map(|schema| text_of(schema, table, name));
    if known.into_iter().any(|other| same_text(other, text)) {
        return Ok(());
    }
    Err(Error::Plan(format!(
        "{table}: {name} is in the database with another definition than in the models, and nothing made by \
         hand is removed. Nothing was changed; drop it by hand or change the model, then run it again"
    )))
}

/// A kept entry that the server does not allow beside one of the models: a second
/// text index of a MongoDB collection, or an index and a unique rule of Neo4j on
/// the same properties.
fn collides(table: &str, name: &str, text: &str, target: &Snapshot) -> Result<(), Error> {
    let Some(spec) = target.get(table) else { return Ok(()) };
    let other = spec.rules.iter().chain(&spec.indexes).find(|(wanted, new)| {
        let words = text.starts_with("WORDS") && new.starts_with("WORDS");
        let twin = |a: &str, b: &str| {
            a.strip_prefix("index:").is_some_and(|fields| b.strip_prefix("unique:") == Some(fields))
        };
        words || twin(name, wanted) || twin(wanted, name)
    });
    match other {
        None => Ok(()),
        Some((wanted, _)) => Err(Error::Plan(format!(
            "{table}: the hand-made {name} cannot stay beside {wanted} of the models. Nothing was changed; \
             drop it by hand, then run it again"
        ))),
    }
}

/// A table has one primary key, so one under another name cannot stay beside the
/// one of the models.
fn second_key(table: &str, name: &str, text: Option<&String>, target: &Snapshot) -> Result<(), Error> {
    let Some(text) = text.filter(|text| text.starts_with("PRIMARY KEY")) else { return Ok(()) };
    let wanted = target.get(table).into_iter().flat_map(|spec| &spec.rules);
    let Some((new, other)) = wanted.into_iter().find(|(_, other)| other.starts_with("PRIMARY KEY")) else {
        return Ok(());
    };
    let fix = if same_text(text, other) {
        format!("rename it: ALTER TABLE {table} RENAME CONSTRAINT {name} TO {new}")
    } else {
        "change the key of the model, or of the table by hand".to_owned()
    };
    Err(Error::Plan(format!(
        "the table {table} has the primary key {name} with {text}, but the models want {new} with {other}. \
         Nothing was changed; {fix}, then run it again"
    )))
}

/// The line that names what stays, or nothing.
pub(crate) fn text(kept: &Kept, live: &Snapshot) -> String {
    if kept.is_empty() {
        return String::new();
    }
    let mut tables: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (table, name) in kept {
        if live.contains_key(table) {
            tables.entry(table).or_default().push(name);
        }
    }
    let each: Vec<String> =
        tables.iter().map(|(table, names)| format!("  {table}: {}", names.join("; "))).collect();
    format!(
        "\nMade by hand, so it stays and is never removed (a unique rule among them still refuses rows):\n{}",
        each.join("\n")
    )
}
