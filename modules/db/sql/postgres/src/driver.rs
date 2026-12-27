//! `Driver` for one entry: prepare, once, begin, run, commit, rollback.

use std::time::Duration;

use v2_db::datum::Datum;
use v2_db::driver::{Begin, Driver, Fault};
use v2_db::model::Catalog;
use v2_db::op::Op;

use crate::error::lost;
use crate::pool::{Lease, Pool};
use crate::rows::PgRows;
use crate::session::PgSession;
use crate::settings::Settings;
use crate::statement::{self, Prepared, fault_for, prepare, settle};
use crate::records;
use crate::tx::PgTx;

/// A dead network must not hold a pooled connection of `db.alive/1` for ever.
const ALIVE_LIMIT: Duration = Duration::from_secs(10);

/// The PostgreSQL driver of one `[db]` entry, with its own pool.
pub struct PgDriver {
    pool: Pool,
    statement: Duration,
}

impl PgDriver {
    /// # Errors
    /// The certificates of the entry cannot be read.
    pub fn new(settings: &Settings) -> Result<Self, String> {
        Ok(Self {
            pool: Pool::new(settings)?,
            statement: settings.statement,
        })
    }
}

/// Gives the connection back after a clean answer, and closes it after a fault
/// that leaves it in an unknown state.
async fn finish<T>(lease: Lease, answer: &Result<T, Fault>) {
    match answer {
        Err(fault) if lost(fault) => lease.discard().await,
        _ => lease.release().await,
    }
}

impl PgDriver {
    /// The driver of one entry, from its pairs. The glue calls this once per entry.
    ///
    /// # Errors
    /// The entry is wrong, or its certificates cannot be read.
    pub fn open(entry: &str, pairs: &[(String, String)]) -> Result<Self, String> {
        let settings = Settings::parse(entry, pairs)?;
        Self::new(&settings)
    }

    /// A plain connection for the migration tool. Give it back with `end`.
    ///
    /// # Errors
    /// No connection in time, or the server cannot be reached.
    pub async fn session(&self) -> Result<PgSession, Fault> {
        let mut lease = self.pool.lease().await?;
        // A session may change settings: the connection is reset when it is released.
        lease.mark_dirty();
        Ok(PgSession::new(lease))
    }
}

impl Driver for PgDriver {
    type Prepared = Prepared;
    type Rows = PgRows;
    type Tx = PgTx;

    fn statement(&self) -> Duration {
        self.statement
    }

    async fn alive(&self) -> Result<(), Fault> {
        let mut lease = self.pool.lease().await?;
        let Ok(answer) = tokio::time::timeout(ALIVE_LIMIT, lease.conn().batch("SELECT 1")).await else {
            lease.discard().await;
            return Err(Fault::TooSlow);
        };
        finish(lease, &answer).await;
        answer
    }

    fn locks_while_reading(&self) -> bool {
        // The transactions are READ COMMITTED.
        true
    }

    fn prepare(&self, catalog: &Catalog, op: &Op) -> Result<Prepared, String> {
        prepare(catalog, op)
    }

    /// One statement in its own autocommit. A write must use a transaction: a
    /// check after an autocommitted write would report Missing for rows that are
    /// already stored. `begin.limit` is not applied here: the entry's statement
    /// timeout holds for every connection.
    async fn once(&self, begin: Begin, op: &Prepared, values: &[Datum]) -> Result<PgRows, Fault> {
        if begin.writes {
            return Err(Fault::Broken(
                "a write runs in a transaction: use begin, not once".into(),
            ));
        }
        let mut lease = self.pool.lease().await?;
        let answer = match lease.conn().run(&op.sql, values).await {
            Ok(rows) => settle(op, values, rows),
            Err(fault) => Err(fault),
        }
        .map_err(|fault| fault_for(op, fault));
        finish(lease, &answer).await;
        answer
    }

    async fn begin(&self, begin: Begin) -> Result<PgTx, Fault> {
        let lease = self.pool.lease().await?;
        Ok(PgTx::new(lease, begin, self.statement))
    }

    fn prepare_together(&self, catalog: &Catalog, ops: &[Op]) -> Option<Prepared> {
        statement::prepare_together(catalog, ops).ok()
    }

    async fn run_together(&self, _begin: Begin, op: &Prepared, values: &[Datum]) -> Result<Vec<PgRows>, Fault> {
        let mut lease = self.pool.lease().await?;
        let answer = match lease.conn().run(&op.sql, values).await {
            Ok(rows) => records::split(&rows, &op.widths),
            Err(fault) => Err(fault),
        }
        .map_err(|fault| fault_for(op, fault));
        finish(lease, &answer).await;
        answer
    }

    fn split_together(&self, op: &Prepared, rows: PgRows) -> Result<Vec<PgRows>, Fault> {
        records::split(&rows, &op.widths)
    }

    async fn begin_reads(&self, _begin: Begin) -> Result<PgTx, Fault> {
        Ok(PgTx::reads(self.pool.lease().await?))
    }

    async fn run(&self, tx: &mut PgTx, op: &Prepared, values: &[Datum]) -> Result<PgRows, Fault> {
        let rows = tx.run(op, values).await.map_err(|fault| fault_for(op, fault))?;
        settle(op, values, rows)
            .map_err(|fault| fault_for(op, fault))
            .inspect_err(|_| tx.mark_faulted())
    }

    async fn run_all(
        &self,
        tx: &mut PgTx,
        ops: &[(&Prepared, &[Datum])],
    ) -> Result<Vec<PgRows>, (usize, Fault)> {
        let (answers, failed) = tx.run_all(ops).await;
        // In the order given: an earlier answer may refuse (an owner that is not
        // there) before the statement that the server refused.
        let mut out = Vec::with_capacity(answers.len());
        for (index, ((op, values), rows)) in ops.iter().zip(answers).enumerate() {
            match settle(op, values, rows).map_err(|fault| fault_for(op, fault)) {
                Ok(rows) => out.push(rows),
                Err(fault) => {
                    tx.mark_faulted();
                    return Err((index, fault));
                }
            }
        }
        match failed {
            None => Ok(out),
            Some((index, fault)) => {
                tx.mark_faulted();
                let fault = match ops.get(index) {
                    Some((op, _)) => fault_for(op, fault),
                    None => fault,
                };
                Err((index, fault))
            }
        }
    }

    async fn commit(&self, tx: PgTx) -> Result<(), Fault> {
        tx.commit().await
    }

    async fn rollback(&self, tx: PgTx) -> Result<(), Fault> {
        tx.rollback().await
    }
}
