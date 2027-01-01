//! What one database does differently. Everything else (files, checksums, history
//! rules, plan words, risks, approval and texts) is the same for every database
//! and only talks to this trait. A method is one operation, never a statement, so
//! a database without SQL or without transactions fits too.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::time::Duration;

use v2_db::fixed::DdlStep;
use v2_db::model::Catalog;

use crate::apply::Report;
use crate::error::Error;
use crate::history::Revision;
use crate::kept::Kept;
use crate::options::Options;
use crate::snapshot::Snapshot;
use crate::sql::Sql;
use crate::state::Open;
use crate::step::Step;

/// What `migrate` is asked to do. The caller holds the lock.
#[derive(Clone, Copy)]
pub struct Work<'a> {
    pub revisions: &'a [Revision],
    pub target: &'a Snapshot,
    pub approve: Option<&'a str>,
    pub options: &'a Options,
}

pub trait Database: Send + Sync {
    /// Runs once on the connection of the command, before anything is read.
    fn prepare<S: Sql>(&self, sql: &mut S) -> impl Future<Output = Result<(), Error>> {
        let _ = sql;
        async { Ok(()) }
    }

    /// The schema that the models want, in the texts of this database.
    ///
    /// # Errors
    /// A model cannot be stored in this database.
    fn desired(&self, catalog: &Catalog) -> Result<Snapshot, Error>;

    /// The ordered steps from one schema to another, each with its risk.
    ///
    /// # Errors
    /// A change cannot be planned safely.
    fn plan(&self, before: &Snapshot, after: &Snapshot, renames: &BTreeMap<String, String>)
    -> Result<Vec<Step>, Error>;

    /// `[version, checksum]` of every applied revision, in order. Only reads.
    fn history<S: Sql>(&self, sql: &mut S) -> impl Future<Output = Result<Vec<Vec<String>>, Error>>;

    /// What the database has of these tables. Only reads.
    fn live<S: Sql>(
        &self,
        sql: &mut S,
        names: &BTreeSet<String>,
    ) -> impl Future<Output = Result<Snapshot, Error>>;

    /// Indexes of an applied revision that are still to be built.
    fn open_indexes<S: Sql>(&self, sql: &mut S) -> impl Future<Output = Result<Vec<Open>, Error>> {
        let _ = sql;
        async { Ok(Vec::new()) }
    }

    /// True when a revision stopped half way: the schema is between two revisions,
    /// which is not drift, and the next `migrate` goes on.
    fn unfinished<S: Sql>(&self, sql: &mut S) -> impl Future<Output = Result<bool, Error>> {
        let _ = sql;
        async { Ok(false) }
    }

    /// The schema steps of modules that are not applied yet.
    fn module_steps<'a, S: Sql>(
        &self,
        sql: &mut S,
        steps: &'a [DdlStep],
    ) -> impl Future<Output = Result<Vec<&'a DdlStep>, Error>> {
        let _ = (sql, steps);
        async { Ok(Vec::new()) }
    }

    /// True when a takeover leaves hand-made indexes and rules in place.
    fn keeps(&self) -> bool {
        false
    }

    /// True when a table without an index or a rule is no table at all (Neo4j).
    fn empty_is_absent(&self) -> bool {
        false
    }

    /// The hand-made entries that a takeover kept, as `kept.rs` says. Only reads.
    fn kept<S: Sql>(&self, sql: &mut S) -> impl Future<Output = Result<Kept, Error>> {
        let _ = sql;
        async { Ok(Kept::new()) }
    }

    /// Writes them into the database. Twice the same is one.
    fn keep<S: Sql>(&self, sql: &mut S, kept: &Kept) -> impl Future<Output = Result<(), Error>> {
        let _ = (sql, kept);
        async { Ok(()) }
    }

    /// Gives a table that a stopped rollback set aside its name again
    /// ([`crate::aside`]). The caller holds the lock.
    fn repair<S: Sql>(&self, sql: &mut S, names: &BTreeSet<String>) -> impl Future<Output = Result<(), Error>> {
        let _ = (sql, names);
        async { Ok(()) }
    }

    /// Lets only one migration run. Waits up to `wait`.
    fn lock<S: Sql>(&self, sql: &mut S, wait: Duration) -> impl Future<Output = Result<(), Error>>;

    /// Ends what `lock` began. `ok` false means that the command failed.
    ///
    /// # Errors
    /// What the run did could not be kept.
    fn unlock<S: Sql>(&self, sql: &mut S, ok: bool) -> impl Future<Output = Result<(), Error>>;

    /// Applies what is pending.
    fn apply<S: Sql>(&self, sql: &mut S, work: Work<'_>) -> impl Future<Output = Result<Report, Error>>;

    /// Undoes the last revision, if no stored data is lost.
    fn rollback<S: Sql>(
        &self,
        sql: &mut S,
        work: Work<'_>,
    ) -> impl Future<Output = Result<Report, Error>>;
}
