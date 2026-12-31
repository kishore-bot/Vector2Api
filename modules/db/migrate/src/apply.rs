//! Applies the pending revisions, each in a transaction of its own. Port of 1.0.0
//! `_execute`. The caller gives the revisions (read with `history::read_dir`) and
//! the desired snapshot (from `desired`).

use std::collections::BTreeSet;

use v2_db::fixed::DdlStep;
use v2_sql::{Dialect, Postgres};

use crate::database::Database;
use crate::ddl::table_ref;
use crate::error::Error;
use crate::history::{Revision, digest_parts};
use crate::index;
use crate::introspect;
use crate::kept::{self, Kept};
use crate::takeover;
use crate::lock;
use crate::module_steps;
use crate::options::Options;
use crate::postgres as pg;
use crate::plan_rename::remaining;
use crate::snapshot::{NAMED, Snapshot, difference, same, same_text};
use crate::sql::Sql;
use crate::state::{Open, exec, names_of, open_indexes, recorded, schema_after, without};
use crate::step::{Risk, Step, describe};

/// What ran, and the steps as they were reviewed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub applied: Vec<u32>,
    /// Revisions that the database already had without a history: recorded only.
    pub adopted: usize,
    /// Indexes of an earlier run that this one finished.
    pub built: Vec<String>,
    /// The module steps that ran, each with its name, digest and SQL.
    pub steps: Vec<String>,
    pub review: String,
}

/// Applies every revision that the database does not have yet. A plan with a step
/// that is not safe needs `approve`, the token from the error. Nothing is changed
/// without it.
///
/// # Errors
/// Another migration runs, the history or the schema drifted, the models have
/// changes that no revision records, or a step fails. The failing revision keeps
/// nothing; revisions applied before it stay.
pub async fn migrate<S: Sql>(
    sql: &mut S,
    d: &dyn Dialect,
    revisions: &[Revision],
    target: &Snapshot,
    approve: Option<&str>,
    options: &Options,
) -> Result<Report, Error> {
    lock::acquire(sql, options.wait).await?;
    let result = locked(sql, d, revisions, target, approve, options).await;
    lock::release(sql).await;
    result
}

/// `migrate` for a caller that holds the lock already.
pub(crate) async fn locked<S: Sql>(
    sql: &mut S,
    d: &dyn Dialect,
    revisions: &[Revision],
    target: &Snapshot,
    approve: Option<&str>,
    options: &Options,
) -> Result<Report, Error> {
    let count = recorded(&Postgres, sql, revisions).await?;
    let open = open_indexes(sql).await?;
    let names = names_of(revisions, target);
    let live = introspect::read(sql, &names).await?;
    let (live, mut kept) = kept::hide(&Postgres, sql, revisions, target, count, live).await?;
    // A database without a history is taken over, as the other databases are.
    let place = takeover::place(true, revisions, count, &live);
    let waiting = |snapshot: Snapshot| without(snapshot, open.iter().map(|one| &one.index));
    let (current_seen, live_seen) = (waiting(place.base.clone()), waiting(live.clone()));
    if !same(&live_seen, &current_seen) {
        return Err(Error::Drift(format!(
            "schema drift, the database differs from its history:\n{}",
            difference(&current_seen, &live_seen)
        )));
    }
    if !same(&schema_after(revisions, revisions.len()), target) {
        return Err(Error::Plan(
            "the models have changes that no revision records: generate a new revision first".into(),
        ));
    }
    let changes = pending(&Postgres, revisions, place.count, &place.base)?;
    // Before the approval: no digest makes this run.
    let lossy = changes.iter().flat_map(|(_, steps)| steps);
    takeover::refuse(count, &live, &schema_after(revisions, revisions.len()), lossy)?;
    let adopted = place.count - count;
    let pairs = as_pairs(&changes);
    let steps = module_steps::pending(sql, &options.module_steps).await?;
    let review = review_all(&pairs, &steps, options);
    let needed = changes.iter().flat_map(|(_, steps)| steps).any(|step| step.risk != Risk::Safe)
        || (!steps.is_empty() && !options.steps_without_yes);
    gate(approve, &plan_token(&pairs, &steps), needed, &review)?;
    if adopted == 0 && changes.is_empty() && open.is_empty() && steps.is_empty() {
        return Ok(Report { applied: Vec::new(), adopted: 0, built: Vec::new(), steps: Vec::new(), review });
    }
    // The history is made in a transaction of its own, before the first revision.
    lock::transaction(sql, options, async |sql| {
        exec(sql, pg::CREATE_HISTORY, &[]).await?;
        exec(sql, pg::CREATE_OPEN, &[]).await?;
        if count == 0 && !kept.is_empty() {
            Postgres.keep(sql, &kept).await?;
            if let Some(role) = &options.grant_to {
                exec(sql, &pg::grant_read_kept(&d.quote(role)), &[]).await?;
            }
        }
        for revision in &revisions[count..place.count] {
            let args = [revision.body.version.to_string(), revision.checksum.clone()];
            exec(sql, pg::INSERT_HISTORY, &args).await?;
        }
        // So the app's user can do the look before a start.
        if let Some(role) = &options.grant_to {
            exec(sql, &pg::grant_read(&d.quote(role)), &[]).await?;
        }
        if !steps.is_empty() {
            exec(sql, pg::CREATE_STEPS, &[]).await?;
            if let Some(role) = &options.grant_to {
                exec(sql, &pg::grant_read_steps(&d.quote(role)), &[]).await?;
            }
        }
        Ok(())
    })
    .await?;
    // What an earlier run left open comes first: the next plan builds on it.
    index::finish(sql, d, revisions, &open).await?;
    let mut applied = Vec::new();
    let mut before = place.base.clone();
    for (revision, steps) in &changes {
        let new: Vec<Open> = steps
            .iter()
            .filter_map(|step| step.alone.clone())
            .map(|index| Open { version: revision.body.version, index })
            .collect();
        let tables = new_tables(&before, &revision.body.schema, &revision.body.renames);
        // What a takeover kept goes with a renamed table.
        let (now_kept, moved) = kept::renamed(&kept, &revision.body.renames);
        lock::transaction(sql, options, async |sql| {
            for step in steps.iter().filter(|step| step.alone.is_none()) {
                exec(sql, &step.sql, &[]).await?;
            }
            if let Some(role) = &options.grant_to {
                for table in &tables {
                    exec(sql, &pg::grant(&table_ref(d, table), &d.quote(role)), &[]).await?;
                }
            }
            module_steps::follow(sql, &revision.body.schema, &revision.body.renames).await?;
            let expected = without(revision.body.schema.clone(), new.iter().map(|one| &one.index));
            kept::follow(sql, &moved).await?;
            verify(sql, &names, &expected, &new, &now_kept).await?;
            let args = [revision.body.version.to_string(), revision.checksum.clone()];
            exec(sql, pg::INSERT_HISTORY, &args).await?;
            for one in &new {
                let args = [one.version.to_string(), one.index.table.clone(), one.index.name.clone()];
                exec(sql, pg::INSERT_OPEN, &args).await?;
            }
            Ok(())
        })
        .await?;
        index::finish(sql, d, revisions, &new).await?;
        kept = now_kept;
        applied.push(revision.body.version);
        before.clone_from(&revision.body.schema);
    }
    // After the revisions: a step may add to their tables.
    let mut ran = Vec::with_capacity(steps.len());
    for step in &steps {
        module_steps::apply(sql, d, &names, step, options).await?;
        ran.push(module_steps::describe(&[*step]));
    }
    let built = open.into_iter().map(|one| one.index.name).collect();
    Ok(Report { applied, adopted, built, steps: ran, review })
}

/// The pending revisions with their steps, planned from the schema of the applied ones.
pub(crate) fn pending<'a, D: Database>(
    d: &D,
    revisions: &'a [Revision],
    count: usize,
    base: &Snapshot,
) -> Result<Vec<(&'a Revision, Vec<Step>)>, Error> {
    let mut previous = base.clone();
    let mut out = Vec::new();
    for revision in &revisions[count..] {
        let steps = d.plan(&previous, &revision.body.schema, &revision.body.renames)?;
        previous.clone_from(&revision.body.schema);
        out.push((revision, steps));
    }
    Ok(out)
}

/// What `migrate` would run now: the one answer for the plan, its digest and the run.
/// `count` revisions count as applied and the next starts from `base`; `live` is what
/// the database has. A revision that stopped half way is planned from `live`.
pub(crate) fn changes<'a, D: Database>(
    d: &D,
    revisions: &'a [Revision],
    count: usize,
    base: &Snapshot,
    live: &Snapshot,
    unfinished: bool,
) -> Result<Vec<(&'a Revision, Vec<Step>)>, Error> {
    if !unfinished || count >= revisions.len() {
        return pending(d, revisions, count, &named_as(base, live));
    }
    let first = &revisions[count];
    let renames = remaining(live, &first.body.renames);
    // A statement of the whole revision keeps the risk it had there: the link or the
    // unique rule of a table that this run made is still safe.
    let whole = d.plan(&schema_after(revisions, count), &first.body.schema, &first.body.renames)?;
    let rest = d
        .plan(live, &first.body.schema, &renames)?
        .into_iter()
        .map(|step| whole.iter().find(|one| one.sql == step.sql).cloned().unwrap_or(step))
        .collect();
    let mut out = vec![(first, rest)];
    out.extend(pending(d, revisions, count + 1, &first.body.schema)?);
    Ok(out)
}

/// `base` with the names of `live` for the indexes and rules that only differ in the
/// name a server gave them (see [`NAMED`]), so that the old one is dropped by its
/// real name. Texts without a name stay as they are.
pub(crate) fn named_as(base: &Snapshot, live: &Snapshot) -> Snapshot {
    let mut out = base.clone();
    for (table, spec) in &mut out {
        let Some(there) = live.get(table) else { continue };
        for (part, has) in [(&mut spec.rules, &there.rules), (&mut spec.indexes, &there.indexes)] {
            for (key, text) in part.iter_mut() {
                if let Some(now) = has.get(key).filter(|now| now.contains(NAMED) && same_text(now, text)) {
                    text.clone_from(now);
                }
            }
        }
    }
    out
}

/// The tables that this revision creates. A renamed table keeps its rights.
fn new_tables(
    before: &Snapshot,
    after: &Snapshot,
    renames: &std::collections::BTreeMap<String, String>,
) -> Vec<String> {
    let renamed: BTreeSet<&String> = renames.iter().filter(|(old, _)| !old.contains('.')).map(|(_, new)| new).collect();
    after.keys().filter(|name| !before.contains_key(*name) && !renamed.contains(name)).cloned().collect()
}

/// Compares the live schema with the expected one, leaving out indexes that are
/// built afterwards.
pub(crate) async fn verify<S: Sql>(
    sql: &mut S,
    names: &BTreeSet<String>,
    expected: &Snapshot,
    open: &[Open],
    kept: &Kept,
) -> Result<(), Error> {
    let live = kept::strip(introspect::read(sql, names).await?, kept, false);
    let live = without(live, open.iter().map(|one| &one.index));
    if same(&live, expected) {
        return Ok(());
    }
    Err(Error::Plan(format!(
        "the migration did not produce the expected schema, inspect the plan:\n{}",
        difference(expected, &live)
    )))
}

pub(crate) fn as_pairs<'a>(changes: &'a [(&'a Revision, Vec<Step>)]) -> Vec<(&'a Revision, &'a [Step])> {
    changes.iter().map(|(revision, steps)| (*revision, steps.as_slice())).collect()
}

/// A digest of the action, every checksum and every step, so an approval covers exactly this plan.
pub(crate) fn token(action: &str, pairs: &[(&Revision, &[Step])]) -> String {
    let mut parts = vec![action.to_owned()];
    for (revision, steps) in pairs {
        parts.push(revision.checksum.clone());
        for step in *steps {
            parts.push(step.sql.clone());
            parts.push(step.risk.to_string());
        }
    }
    let texts: Vec<&str> = parts.iter().map(String::as_str).collect();
    digest_parts(&texts)
}

/// The token of a plan with its module steps: an approval covers their text too.
pub(crate) fn plan_token(pairs: &[(&Revision, &[Step])], steps: &[&DdlStep]) -> String {
    let plain = token("migrate", pairs);
    if steps.is_empty() {
        return plain;
    }
    let mut parts = vec![plain.as_str()];
    for step in steps {
        parts.extend([step.owner.as_str(), step.name.as_str(), step.digest.as_str()]);
    }
    digest_parts(&parts)
}

/// `review`, then the module steps.
pub(crate) fn review_all(pairs: &[(&Revision, &[Step])], steps: &[&DdlStep], options: &Options) -> String {
    let mut text = review(pairs, options);
    if !steps.is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&module_steps::describe(steps));
    }
    text
}

/// The plan as a person reads it, with the rights that are given to the app's user.
pub(crate) fn review(pairs: &[(&Revision, &[Step])], options: &Options) -> String {
    let mut text = pairs
        .iter()
        .map(|(revision, steps)| {
            format!("{:04}_{}:\n{}", revision.body.version, revision.body.name, describe(steps))
        })
        .collect::<Vec<_>>()
        .join("\n");
    if let Some(role) = &options.grant_to
        && !text.is_empty()
    {
        text.push_str(&format!("\nEach new table: GRANT SELECT, INSERT, UPDATE, DELETE to {role}"));
    }
    text
}

pub(crate) fn gate(approve: Option<&str>, token: &str, required: bool, review: &str) -> Result<(), Error> {
    match approve {
        Some(given) if given != token => Err(Error::Stale),
        Some(_) => Ok(()),
        None if required => Err(Error::Approval { token: token.to_owned(), review: review.to_owned() }),
        None => Ok(()),
    }
}
