//! A database without tables to change: MongoDB and Neo4j keep indexes and unique
//! rules only, so their migrations are those. A change of a field needs nothing
//! there. There is no transaction over several of them, so a revision is marked as
//! running, and the next run makes what is still missing.
//!
//! In a snapshot an entry is named by its content (the fields), and its text is
//! `KIND` and, after [`NAMED`], the name it is made with.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ring::rand::{SecureRandom, SystemRandom};
use v2_db::model::Catalog;

use crate::sorted_step;
use crate::apply::Report;
use crate::database::{Database, Work};
use crate::error::Error;
use crate::history::Revision;
use crate::kept::{self, Kept};
use crate::snapshot::{Snapshot, Table, difference, differs, same};
use crate::sql::Sql;
use crate::state::exec;
use crate::step::{Risk, Step};
use crate::stepped::{self, Stepped};

const FIRST_POLL: Duration = Duration::from_millis(100);
const LONGEST_POLL: Duration = Duration::from_secs(1);
/// A lock of a run that died ends after this time.
pub(crate) const LEASE_MILLIS: u32 = 300_000;
/// How often the lock is renewed while a statement runs.
const BEAT: Duration = Duration::from_secs(60);

/// A token that only this run knows, for its lock.
pub(crate) fn token() -> String {
    let mut bytes = [0_u8; 16];
    // Without chance the time still sets two runs apart.
    if SystemRandom::new().fill(&mut bytes).is_err() {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        bytes = now.as_nanos().to_le_bytes();
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The words of one database. A statement is text that its driver understands.
pub(crate) trait Store: Send + Sync {
    /// The indexes and rules that the models want.
    fn wanted(&self) -> &Snapshot;
    /// `[version, checksum]` of every applied revision.
    fn history(&self) -> String;
    /// Takes the migration lock; `false` when another has it.
    fn try_lock<S: Sql>(&self, sql: &mut S) -> impl Future<Output = Result<bool, Error>>;
    /// Gives the lock its time again, only when it is still of this run: a row
    /// then, else none.
    fn renew(&self) -> String;
    /// Removes the lock of this run, and no other.
    fn unlock(&self) -> String;
    fn record(&self, version: u32, checksum: &str) -> String;
    fn forget(&self, version: u32) -> String;
    /// Marks a revision as running, and takes the mark away.
    fn mark(&self, version: u32) -> String;
    fn unmark(&self, version: u32) -> String;
    /// One row with `true` when a revision after the history is marked.
    fn marked(&self) -> String;
    fn live<S: Sql>(&self, sql: &mut S, names: &BTreeSet<String>) -> impl Future<Output = Result<Snapshot, Error>>;
    /// The statement before the first index of a table that is not there.
    fn new_table(&self, table: &str) -> Option<Step>;
    /// The steps when no model has the table any more.
    fn gone(&self, table: &str, spec: &Table) -> Vec<Step>;
    fn make(&self, table: &str, fields: &str, text: &str) -> String;
    fn remove(&self, table: &str, fields: &str, text: &str) -> String;
    /// How a person finds the rows that have the same values.
    fn find_double(&self, table: &str, fields: &str) -> String;
    /// True when `error` says that two rows have the same values.
    fn is_double(&self, error: &str) -> bool;
    /// The rows `[table, name]` of what a takeover kept.
    fn read_kept(&self) -> String;
    /// Writes one, with the values for the statement's places.
    fn write_kept(&self, table: &str, name: &str) -> (String, Vec<String>);
    /// Waits until what was made is ready.
    fn ready(&self) -> Option<String> {
        None
    }
    fn occupied<S: Sql>(&self, sql: &mut S, table: &str) -> impl Future<Output = Result<bool, Error>>;
    /// For [`crate::aside`]: a database that drops tables says how it renames them.
    /// These lists the collections, whose rows `occupied` and `live` read.
    fn present(&self, _table: &str) -> Option<String> {
        None
    }
    fn sides(&self) -> Option<String> {
        None
    }
    fn rename(&self, _from: &str, _to: &str) -> Option<String> {
        None
    }
}

/// A [`Store`] as a database of the migrations.
pub(crate) struct Indexed<T>(pub T);

fn yes_row(rows: &[Vec<String>]) -> bool {
    rows.first().and_then(|row| row.first()).is_some_and(|cell| cell == "true")
}

impl<T: Store> Database for Indexed<T> {
    fn desired(&self, _catalog: &Catalog) -> Result<Snapshot, Error> {
        Ok(self.0.wanted().clone())
    }

    fn plan(
        &self,
        before: &Snapshot,
        after: &Snapshot,
        renames: &BTreeMap<String, String>,
    ) -> Result<Vec<Step>, Error> {
        if !renames.is_empty() {
            return Err(Error::Plan(
                "this database has no tables or columns to rename: rename in your data yourself, then run \
                 without --rename"
                    .into(),
            ));
        }
        Ok(plan(&self.0, before, after))
    }

    async fn history<S: Sql>(&self, sql: &mut S) -> Result<Vec<Vec<String>>, Error> {
        exec(sql, &self.0.history(), &[]).await
    }

    async fn live<S: Sql>(&self, sql: &mut S, names: &BTreeSet<String>) -> Result<Snapshot, Error> {
        self.0.live(sql, names).await
    }

    async fn unfinished<S: Sql>(&self, sql: &mut S) -> Result<bool, Error> {
        Ok(yes_row(&exec(sql, &self.0.marked(), &[]).await?))
    }

    fn keeps(&self) -> bool {
        true
    }

    fn empty_is_absent(&self) -> bool {
        // No statement makes a table there.
        self.0.new_table("").is_none()
    }

    async fn kept<S: Sql>(&self, sql: &mut S) -> Result<Kept, Error> {
        exec(sql, &self.0.read_kept(), &[])
            .await?
            .into_iter()
            .map(|row| {
                let bad = || Error::History("a row of vector2_kept is not ours".into());
                <[String; 2]>::try_from(row).map(|[table, name]| (table, name)).map_err(|_| bad())
            })
            .collect()
    }

    async fn keep<S: Sql>(&self, sql: &mut S, kept: &Kept) -> Result<(), Error> {
        for (table, name) in kept {
            self.held(sql).await?;
            let (statement, args) = self.0.write_kept(table, name);
            exec(sql, &statement, &args).await?;
        }
        Ok(())
    }

    async fn lock<S: Sql>(&self, sql: &mut S, wait: Duration) -> Result<(), Error> {
        let mut waited = Duration::ZERO;
        let mut poll = FIRST_POLL;
        while !self.0.try_lock(sql).await? {
            if waited >= wait {
                return Err(Error::Busy);
            }
            let pause = poll.min(wait - waited);
            sql.pause(pause).await;
            waited += pause;
            poll = (poll * 2).min(LONGEST_POLL);
        }
        Ok(())
    }

    async fn unlock<S: Sql>(&self, sql: &mut S, _ok: bool) -> Result<(), Error> {
        exec(sql, &self.0.unlock(), &[]).await.map(drop)
    }

    async fn repair<S: Sql>(&self, sql: &mut S, names: &BTreeSet<String>) -> Result<(), Error> {
        crate::aside::repair(self, sql, names).await
    }

    async fn apply<S: Sql>(&self, sql: &mut S, work: Work<'_>) -> Result<Report, Error> {
        stepped::apply(self, sql, work).await
    }

    async fn rollback<S: Sql>(&self, sql: &mut S, work: Work<'_>) -> Result<Report, Error> {
        stepped::rollback(self, sql, work).await
    }
}

impl<T: Store> Stepped for Indexed<T> {
    async fn create_history<S: Sql>(&self, _sql: &mut S) -> Result<(), Error> {
        Ok(())
    }

    async fn record<S: Sql>(&self, sql: &mut S, revision: &Revision) -> Result<(), Error> {
        self.held(sql).await?;
        let statement = self.0.record(revision.body.version, &revision.checksum);
        exec(sql, &statement, &[]).await.map(drop)
    }

    async fn run<S: Sql>(
        &self,
        sql: &mut S,
        revision: &Revision,
        steps: &[Step],
        names: &BTreeSet<String>,
    ) -> Result<(), Error> {
        let version = revision.body.version;
        self.held(sql).await?;
        exec(sql, &self.0.mark(version), &[]).await?;
        self.steps(sql, steps, names, &revision.body.schema).await?;
        self.record(sql, revision).await?;
        exec(sql, &self.0.unmark(version), &[]).await.map(drop)
    }

    async fn undo<S: Sql>(
        &self,
        sql: &mut S,
        revision: &Revision,
        previous: &Snapshot,
        steps: &[Step],
        names: &BTreeSet<String>,
    ) -> Result<(), Error> {
        let version = revision.body.version;
        // Out of the history first: a stop half way then reads as this revision
        // not finished, which `migrate` completes.
        self.held(sql).await?;
        exec(sql, &self.0.mark(version), &[]).await?;
        exec(sql, &self.0.forget(version), &[]).await?;
        self.steps(sql, steps, names, previous).await?;
        exec(sql, &self.0.unmark(version), &[]).await.map(drop)
    }

    // Neo4j drops no table, so it never gets there.
    const ASIDE: bool = true;

    async fn exists<S: Sql>(&self, sql: &mut S, table: &str) -> Result<bool, Error> {
        let Some(list) = self.0.present(table) else { return Ok(false) };
        Ok(!exec(sql, &list, &[]).await?.is_empty())
    }

    async fn sides<S: Sql>(&self, sql: &mut S) -> Result<Vec<String>, Error> {
        let Some(list) = self.0.sides() else { return Ok(Vec::new()) };
        Ok(exec(sql, &list, &[]).await?.into_iter().flatten().collect())
    }

    async fn rename<S: Sql>(&self, sql: &mut S, from: &str, to: &str) -> Result<(), Error> {
        let Some(statement) = self.0.rename(from, to) else { return Ok(()) };
        self.held(sql).await?;
        exec(sql, &statement, &[]).await.map(drop)
    }

    fn drop_steps(&self, tables: &[String]) -> Vec<Step> {
        tables.iter().flat_map(|table| self.0.gone(table, &Table::default())).collect()
    }

    async fn drop_empty<S: Sql>(&self, sql: &mut S, steps: &[Step]) -> Result<(), Error> {
        for step in steps {
            self.held(sql).await?;
            exec(sql, &step.sql, &[]).await?;
        }
        Ok(())
    }

    async fn occupied<S: Sql>(
        &self,
        sql: &mut S,
        table: &str,
        _column: Option<&str>,
    ) -> Result<bool, Error> {
        self.0.occupied(sql, table).await
    }
}

impl<T: Store> Indexed<T> {
    /// Renews the lock. Without it, nothing more is written.
    async fn held<S: Sql>(&self, sql: &mut S) -> Result<(), Error> {
        if exec(sql, &self.0.renew(), &[]).await?.is_empty() {
            return Err(Error::LockLost);
        }
        Ok(())
    }

    async fn steps<S: Sql>(
        &self,
        sql: &mut S,
        steps: &[Step],
        names: &BTreeSet<String>,
        expected: &Snapshot,
    ) -> Result<(), Error> {
        for step in steps {
            self.held(sql).await?;
            if let Err(error) = sql.rows_held(&step.sql, &self.0.renew(), BEAT).await {
                // The text of the database has the values, so it is not shown.
                return Err(if self.0.is_double(&error) {
                    Error::Plan(format!(
                        "{}. Change the data, then run vector2 migrate again: it goes on from here",
                        step.reason
                    ))
                } else {
                    Error::Database(error)
                });
            }
        }
        if let Some(wait) = self.0.ready() {
            self.held(sql).await?;
            sql.rows_held(&wait, &self.0.renew(), BEAT).await.map_err(Error::Database)?;
        }
        let found = self.0.live(sql, names).await?;
        // What a takeover kept is beside what the revision names.
        let mut kept = self.kept(sql).await?;
        kept.retain(|(table, name)| {
            !expected.get(table).is_some_and(|spec| spec.rules.contains_key(name) || spec.indexes.contains_key(name))
        });
        let found = kept::strip(found, &kept, self.empty_is_absent());
        if same(&found, expected) {
            return Ok(());
        }
        Err(Error::Plan(format!(
            "the migration did not produce the expected indexes, inspect them:\n{}",
            difference(expected, &found)
        )))
    }
}

/// Every entry of a table: unique rules, then the other indexes.
fn entries(table: &Table) -> impl Iterator<Item = (&String, &String)> {
    table.rules.iter().chain(&table.indexes)
}

fn unique(text: &str) -> bool {
    text.starts_with("UNIQUE")
}

fn plan<T: Store>(store: &T, before: &Snapshot, after: &Snapshot) -> Vec<Step> {
    let (mut removed, mut tables, mut made) = (Vec::new(), Vec::new(), Vec::new());
    let empty = Table::default();
    let all: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    for name in all {
        let Some(target) = after.get(name) else {
            tables.extend(before.get(name).map(|was| store.gone(name, was)).unwrap_or_default());
            continue;
        };
        let existed = before.contains_key(name);
        let was = before.get(name).unwrap_or(&empty);
        if !existed {
            tables.extend(store.new_table(name));
        }
        let find = |table: &Table, fields: &str| table.rules.get(fields).or_else(|| table.indexes.get(fields)).cloned();
        for (fields, text) in entries(was) {
            if differs(Some(text), find(target, fields).as_ref()) {
                let why = if unique(text) {
                    "remove a unique rule that no model has: it refuses rows that the model allows"
                } else {
                    "remove index"
                };
                removed.push(Step::new(store.remove(name, fields, text), Risk::Review, why));
            }
        }
        for (fields, text) in entries(target) {
            if !differs(find(was, fields).as_ref(), Some(text)) {
                continue;
            }
            let statement = store.make(name, fields, text);
            let step = if unique(text) && existed {
                let why = format!(
                    "make a unique rule, which fails when two rows have the same values. Find them with: {}",
                    store.find_double(name, fields)
                );
                Step::new(statement, Risk::Review, &why)
            } else {
                Step::new(statement, Risk::Safe, "build index beside the traffic")
            };
            made.push(if existed { sorted_step::indexed(step, name, fields) } else { step });
        }
    }
    [removed, tables, made].concat()
}
