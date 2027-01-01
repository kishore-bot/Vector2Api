//! `migrate` and `rollback` for a database that runs its own revisions: the order
//! and the rules are here, the statements are in the database.

use std::collections::BTreeSet;

use crate::apply::{Report, as_pairs, changes, gate, named_as, review, token};
use crate::aside;
use crate::database::{Database, Work};
use crate::error::Error;
use crate::history::Revision;
use crate::kept;
use crate::options::Options;
use crate::snapshot::{Snapshot, difference, same};
use crate::sql::Sql;
use crate::state::{names_of, recorded, schema_after};
use crate::step::{Risk, Step};
use crate::takeover;

/// What a database adds to [`Database`] so that [`apply`] and [`rollback`] work.
pub(crate) trait Stepped: Database {
    /// Makes the place of the history, if it is not there.
    fn create_history<S: Sql>(&self, sql: &mut S) -> impl Future<Output = Result<(), Error>>;

    /// Records a revision that the database already has.
    fn record<S: Sql>(&self, sql: &mut S, revision: &Revision) -> impl Future<Output = Result<(), Error>>;

    /// Runs the steps of one revision, checks the result and records it.
    fn run<S: Sql>(
        &self,
        sql: &mut S,
        revision: &Revision,
        steps: &[Step],
        names: &BTreeSet<String>,
    ) -> impl Future<Output = Result<(), Error>>;

    /// Runs the steps that undo `revision` and removes it from the history.
    fn undo<S: Sql>(
        &self,
        sql: &mut S,
        revision: &Revision,
        previous: &Snapshot,
        steps: &[Step],
        names: &BTreeSet<String>,
    ) -> impl Future<Output = Result<(), Error>>;

    /// A database without one transaction over a rollback sets the tables that it
    /// drops aside first ([`crate::aside`]), and says here how.
    const ASIDE: bool = false;

    /// True when the table is there.
    fn exists<S: Sql>(&self, _sql: &mut S, _table: &str) -> impl Future<Output = Result<bool, Error>> {
        std::future::ready(Ok(false))
    }

    /// The side names that are there.
    fn sides<S: Sql>(&self, _sql: &mut S) -> impl Future<Output = Result<Vec<String>, Error>> {
        std::future::ready(Ok(Vec::new()))
    }

    /// Renames a table to a name that no table has.
    fn rename<S: Sql>(&self, _sql: &mut S, _from: &str, _to: &str) -> impl Future<Output = Result<(), Error>> {
        std::future::ready(Ok(()))
    }

    /// The steps that drop these tables.
    fn drop_steps(&self, _tables: &[String]) -> Vec<Step> {
        Vec::new()
    }

    /// Drops a side name that holds nothing.
    fn drop_empty<S: Sql>(&self, _sql: &mut S, _steps: &[Step]) -> impl Future<Output = Result<(), Error>> {
        std::future::ready(Ok(()))
    }

    /// Whether the step takes a link of `table` itself away.
    fn own_link(&self, _step: &Step, _table: &str) -> bool {
        false
    }

    /// True when the table, or the column of it, holds a value.
    fn occupied<S: Sql>(
        &self,
        sql: &mut S,
        table: &str,
        column: Option<&str>,
    ) -> impl Future<Output = Result<bool, Error>>;
}

/// Applies what is pending. The caller holds the lock.
pub(crate) async fn apply<D: Stepped, S: Sql>(d: &D, sql: &mut S, work: Work<'_>) -> Result<Report, Error> {
    let Work { revisions, target, approve, options } = work;
    let count = recorded(d, sql, revisions).await?;
    let names = names_of(revisions, target);
    aside::repair(d, sql, &names).await?;
    let live = d.live(sql, &names).await?;
    let (live, kept) = kept::hide(d, sql, revisions, target, count, live).await?;
    let unfinished = d.unfinished(sql).await?;
    let place = takeover::place(!unfinished, revisions, count, &live);
    if !unfinished && !same(&live, &place.base) {
        return Err(Error::Drift(format!(
            "schema drift, the database differs from its history:\n{}",
            difference(&place.base, &live)
        )));
    }
    if !same(&schema_after(revisions, revisions.len()), target) {
        return Err(Error::Plan(
            "the models have changes that no revision records: generate a new revision first".into(),
        ));
    }
    let changes = changes(d, revisions, place.count, &place.base, &live, unfinished)?;
    // Before the approval: no digest makes this run.
    let steps = changes.iter().flat_map(|(_, steps)| steps);
    takeover::refuse(count, &live, &schema_after(revisions, revisions.len()), steps)?;
    let pairs = as_pairs(&changes);
    let text = review(&pairs, options);
    let needed = changes.iter().flat_map(|(_, steps)| steps).any(|step| step.risk != Risk::Safe);
    gate(approve, &token("migrate", &pairs), needed, &text)?;
    let adopted = place.count - count;
    let mut applied = Vec::new();
    if adopted > 0 || !changes.is_empty() {
        d.create_history(sql).await?;
        // Before anything else: a run that stops half way still finds them.
        if count == 0 && !kept.is_empty() {
            d.keep(sql, &kept).await?;
        }
        for revision in &revisions[count..place.count] {
            d.record(sql, revision).await?;
        }
        for (revision, steps) in &changes {
            d.run(sql, revision, steps, &names).await?;
            applied.push(revision.body.version);
        }
    }
    Ok(Report { applied, adopted, built: Vec::new(), steps: Vec::new(), review: text })
}

/// Undoes the last revision. Always needs an approval. The caller holds the lock.
pub(crate) async fn rollback<D: Stepped, S: Sql>(d: &D, sql: &mut S, work: Work<'_>) -> Result<Report, Error> {
    let Work { revisions, approve, options, .. } = work;
    let count = recorded(d, sql, revisions).await?;
    // First: what stands half way is what is undone.
    if d.unfinished(sql).await? {
        return half(d, sql, Work { revisions, approve, options, ..work }, count).await;
    }
    if count == 0 {
        return Err(Error::Rollback("no applied migration to roll back".into()));
    }
    if count == 1 {
        return Err(Error::Rollback(
            "the first revision creates every table: write a forward migration instead".into(),
        ));
    }
    let last = &revisions[count - 1];
    let current = &last.body.schema;
    let previous = &revisions[count - 2].body.schema;
    restorable(d, previous, last)?;
    let names = names_of(revisions, current);
    let live = d.live(sql, &names).await?;
    let kept = kept::stored(d, sql, revisions, current, count, &live).await?;
    let live = kept::strip(live, &kept, d.empty_is_absent());
    if !same(&live, current) {
        return Err(Error::Drift(format!(
            "schema drift, the database differs from its history:\n{}",
            difference(current, &live)
        )));
    }
    let back = d.plan(&named_as(current, &live), previous, &last.reverse())?;
    undo(d, sql, Undo { revision: last, back, current, previous, names: &names }, approve, options).await
}

/// Undoes the revision after the `count` that are recorded, of which some statements
/// ran: a migration that failed, or a rollback that was stopped. What is undone is
/// the difference between the database as it is and the last recorded revision.
async fn half<D: Stepped, S: Sql>(d: &D, sql: &mut S, work: Work<'_>, count: usize) -> Result<Report, Error> {
    let Work { revisions, target, approve, options } = work;
    let first = |why: &str| {
        Err(Error::Rollback(format!("the last migration is not finished, and {why}: run vector2 migrate first")))
    };
    if count == 0 {
        return first("it is the first one, which makes every table");
    }
    let Some(revision) = revisions.get(count) else {
        return first("its file is not here");
    };
    // Which of its names were given already is not known for sure.
    if !revision.body.renames.is_empty() {
        return first("it renames something");
    }
    let previous = &revisions[count - 1].body.schema;
    restorable(d, previous, revision)?;
    let names = names_of(revisions, &revision.body.schema);
    let live = d.live(sql, &names).await?;
    let (live, _) = kept::hide(d, sql, revisions, target, count, live).await?;
    if let Some(what) = foreign(&live, previous, &revision.body.schema) {
        return Err(Error::Drift(format!("schema drift, no revision made {what}")));
    }
    let back = d.plan(&live, previous, &std::collections::BTreeMap::new())?;
    undo(d, sql, Undo { revision, back, current: &live, previous, names: &names }, approve, options).await
}

/// The first table or column that neither of the two schemas has.
fn foreign(live: &Snapshot, previous: &Snapshot, next: &Snapshot) -> Option<String> {
    live.iter().find_map(|(table, spec)| {
        let (old, new) = (previous.get(table), next.get(table));
        if old.is_none() && new.is_none() {
            return Some(table.clone());
        }
        let known = |column: &String| [old, new].iter().flatten().any(|one| one.columns.contains_key(column));
        spec.columns.keys().find(|column| !known(column)).map(|column| format!("{table}.{column}"))
    })
}

/// Refuses a revision that threw values away when it ran.
fn restorable<D: Stepped>(d: &D, previous: &Snapshot, revision: &Revision) -> Result<(), Error> {
    let steps = d.plan(previous, &revision.body.schema, &revision.body.renames)?;
    if !steps.iter().any(|step| step.risk == Risk::Destructive) {
        return Ok(());
    }
    Err(Error::Rollback(format!(
        "rollback cannot restore discarded values from {:04}_{}: use a backup or a forward migration",
        revision.body.version, revision.body.name
    )))
}

/// From the schema `current`, that the database has, `back` to `previous`.
struct Undo<'a> {
    revision: &'a Revision,
    back: Vec<Step>,
    current: &'a Snapshot,
    previous: &'a Snapshot,
    names: &'a BTreeSet<String>,
}

async fn undo<D: Stepped, S: Sql>(
    d: &D,
    sql: &mut S,
    undo: Undo<'_>,
    approve: Option<&str>,
    options: &Options,
) -> Result<Report, Error> {
    let Undo { revision, back, current, previous, names } = undo;
    let pairs = [(revision, back.as_slice())];
    let text = review(&pairs, options);
    gate(approve, &token("rollback", &pairs), true, &text)?;
    ensure_empty(d, sql, current, previous, &revision.reverse()).await?;
    // A table that goes is looked at again where nothing writes, before anything
    // else changes: a refusal leaves the database as it was.
    let gone = if D::ASIDE { aside::gone(&back) } else { Vec::new() };
    aside::set_aside(d, sql, &gone).await?;
    let back = aside::steps_without(d, back, &gone);
    d.undo(sql, revision, previous, &back, names).await?;
    let version = revision.body.version;
    Ok(Report { applied: vec![version], adopted: 0, built: Vec::new(), steps: Vec::new(), review: text })
}

/// Refuses a rollback that would delete a value: every table and column that
/// `previous` does not have must be empty.
async fn ensure_empty<D: Stepped, S: Sql>(
    d: &D,
    sql: &mut S,
    current: &Snapshot,
    previous: &Snapshot,
    renames: &std::collections::BTreeMap<String, String>,
) -> Result<(), Error> {
    let refused = |what: String| Err(aside::refused(&what));
    for (table, spec) in current {
        let was = renames.get(table).unwrap_or(table);
        let Some(old) = previous.get(was) else {
            if d.occupied(sql, table, None).await? {
                return refused(table.clone());
            }
            continue;
        };
        for column in spec.columns.keys() {
            let name = renames.get(&format!("{table}.{column}")).unwrap_or(column);
            if !old.columns.contains_key(name) && d.occupied(sql, table, Some(column)).await? {
                return refused(format!("{table}.{column}"));
            }
        }
    }
    Ok(())
}
