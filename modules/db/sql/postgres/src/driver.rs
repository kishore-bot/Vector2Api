//! `Driver` for one entry: prepare, once, begin, run, commit, rollback.

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use v2_db::datum::Datum;
use v2_db::driver::{Begin, Driver, Fault, ReplicaWatch};
use v2_db::model::Catalog;
use v2_db::op::Op;
use v2_sdk::Host;
use v2_db::long_tx::LongTransaction;

use crate::early::EarlyLock;
use crate::error::lost;
use crate::pool::{Lease, Pool};
use crate::replica::Replicas;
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
    pool: Arc<Pool>,
    replicas: Option<Arc<Replicas>>,
    row_security: bool,
    security_checked: Option<Arc<AtomicBool>>,
    statement: Duration,
    /// `transaction_timeout` and `long_transaction` of the entry.
    transaction: Duration,
    long: Duration,
    entry: Arc<str>,
    host: Option<Host>,
    early_lock: EarlyLock,
}

impl PgDriver {
    /// # Errors
    /// The certificates of the entry cannot be read.
    pub fn new(settings: &Settings) -> Result<Self, String> {
        Self::with_host(settings, None)
    }

    pub(crate) fn with_host(settings: &Settings, host: Option<Host>) -> Result<Self, String> {
        let pool = Arc::new(Pool::new(settings)?);
        let replicas = Replicas::new(Arc::clone(&pool), settings, host)?;
        Ok(Self {
            pool, replicas, row_security: settings.row_security, security_checked: None, statement: settings.statement,
            transaction: settings.transaction, long: settings.long_transaction,
            entry: settings.entry.as_str().into(), host,
            early_lock: EarlyLock::new(settings.lock_early),
        })
    }

    pub(crate) fn check_before_use(mut self, ready: Option<Arc<AtomicBool>>) -> Self {
        self.security_checked = ready;
        self
    }

    fn check_ready(&self) -> Result<(), Fault> {
        if self.security_checked.as_ref().is_some_and(|ready| !ready.load(Ordering::Acquire)) {
            return Err(Fault::Unavailable("the startup check of row security has not succeeded".into()));
        }
        Ok(())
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

async fn standby<T>(limit: Duration, work: impl Future<Output = Result<T, Fault>>) -> Option<T> {
    tokio::time::timeout(limit, work).await.ok()?.ok()
}

async fn once_on(mut lease: Lease, op: &Prepared, values: &[Datum]) -> Result<PgRows, Fault> {
    let answer = lease.conn().run(&op.sql, values).await
        .and_then(|rows| settle(op, values, rows))
        .map_err(|fault| fault_for(op, fault));
    finish(lease, &answer).await;
    answer
}

async fn together_on(mut lease: Lease, op: &Prepared, values: &[Datum]) -> Result<Vec<PgRows>, Fault> {
    let answer = lease.conn().run(&op.sql, values).await
        .and_then(|rows| records::split(&rows, &op.widths))
        .map_err(|fault| fault_for(op, fault));
    finish(lease, &answer).await;
    answer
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

    fn browses(&self) -> bool {
        true
    }

    fn tenant_scoped(&self) -> bool {
        self.row_security
    }

    async fn bind_tenant(&self, tx: &mut PgTx, tenant: &Datum) -> Result<(), Fault> {
        self.check_ready()?;
        tx.bind_tenant(tenant).await
    }

    fn statement(&self) -> Duration {
        self.statement
    }

    async fn alive(&self) -> Result<(), Fault> {
        self.check_ready()?;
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
        once_on(self.pool.lease().await?, op, values).await
    }

    fn replica_watch(&self) -> Option<ReplicaWatch> {
        self.replicas.as_ref()?.start()
    }

    async fn once_replica(&self, begin: Begin, op: &Prepared, values: &[Datum]) -> Result<PgRows, Fault> {
        if !begin.writes
            && let Some(copies) = &self.replicas
            && let Some((index, lease)) = copies.lease().await
        {
            if let Some(rows) = standby(self.replica_timeout(), once_on(lease, op, values)).await {
                return Ok(rows);
            }
            copies.unavailable(index);
        }
        self.once(begin, op, values).await
    }

    async fn begin(&self, begin: Begin) -> Result<PgTx, Fault> {
        let lease = self.pool.lease().await?;
        let mut tx = PgTx::new(lease, begin, self.statement);
        let long = self.host.map(|host| LongTransaction::begin(self.long, Arc::clone(&self.entry), host));
        tx.limit(self.transaction, long);
        Ok(tx)
    }

    async fn begin_locked(&self, begin: Begin, key: i64) -> Result<PgTx, Fault> {
        // Before BEGIN is sent: see `early.rs`.
        let early = self.early_lock.number(&self.pool).await?;
        let mut tx = self.begin(begin).await?;
        tx.lock(key, early);
        Ok(tx)
    }

    fn early(&self, tx: &PgTx) -> Option<u64> {
        tx.early()
    }

    async fn flush(&self) -> Result<u64, Fault> {
        self.early_lock.flush().await
    }

    fn note(&self) -> Option<String> {
        self.early_lock.note()
    }

    fn prepare_together(&self, catalog: &Catalog, ops: &[Op]) -> Option<Prepared> {
        statement::prepare_together(catalog, ops).ok()
    }

    async fn run_together(&self, _begin: Begin, op: &Prepared, values: &[Datum]) -> Result<Vec<PgRows>, Fault> {
        together_on(self.pool.lease().await?, op, values).await
    }

    async fn together_replica(&self, begin: Begin, op: &Prepared, values: &[Datum]) -> Result<Vec<PgRows>, Fault> {
        if !begin.writes
            && let Some(copies) = &self.replicas
            && let Some((index, lease)) = copies.lease().await
        {
            if let Some(rows) = standby(self.replica_timeout(), together_on(lease, op, values)).await {
                return Ok(rows);
            }
            copies.unavailable(index);
        }
        self.run_together(begin, op, values).await
    }

    async fn begin_replica(&self) -> Option<PgTx> {
        let (index, lease) = self.replicas.as_ref()?.lease().await?;
        let mut tx = PgTx::reads(lease);
        tx.replica = Some(index);
        Some(tx)
    }

    fn failed_replica(&self, tx: &PgTx) {
        if let (Some(copies), Some(index)) = (&self.replicas, tx.replica) {
            copies.unavailable(index);
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn failed_and_stalled_replica_results_allow_primary_fallback() {
        let limit = Duration::from_millis(10);
        assert_eq!(standby(limit, std::future::ready(Ok(17))).await, Some(17));
        let failure = Fault::Unavailable("test connection lost".into());
        assert_eq!(standby::<i32>(limit, std::future::ready(Err(failure))).await, None);
        assert_eq!(standby::<i32>(limit, std::future::pending()).await, None);
    }

    #[tokio::test]
    #[ignore = "needs VECTOR_TEST_PG and VECTOR_TEST_REPLICA for a physical standby"]
    async fn opt_in_reads_use_the_standby_and_unavailable_standbys_fall_back() {
        use v2_db::driver::Rows;

        let primary = std::env::var("VECTOR_TEST_PG").expect("primary settings");
        let copy = std::env::var("VECTOR_TEST_REPLICA").expect("one standby endpoint");
        let mut pairs: Vec<_> = primary.split_whitespace().filter_map(|part| part.split_once('='))
            .map(|(key, value)| (key.to_owned(), value.to_owned())).collect();
        pairs.push(("replicas".into(), copy));
        let driver = PgDriver::open("", &pairs).expect("database settings");
        let op = Op::Fixed {
            sql: "SELECT pg_catalog.pg_is_in_recovery()".into(), params: vec![], columns: 1, writes: false,
        };
        let statement = driver.prepare(&Catalog::default(), &op).expect("read plan");
        let begin = Begin { writes: false, limit: Duration::from_secs(5) };
        let local = tokio::task::LocalSet::new();
        local.run_until(async {
            let rows = driver.once(begin, &statement, &[]).await.expect("ordinary read");
            assert_eq!(rows.get(0, 0).expect("primary result"), Datum::Bool(false));
            let monitor = tokio::task::spawn_local(driver.replica_watch().expect("monitor"));
            tokio::time::timeout(Duration::from_secs(15), async {
                loop {
                    let rows = driver.once_replica(begin, &statement, &[]).await.expect("replica or primary");
                    if rows.get(0, 0).expect("recovery state") == Datum::Bool(true) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }).await.expect("the configured standby catches up");
            monitor.abort();
            let _ = monitor.await;
            driver.replicas.as_ref().expect("replicas").unavailable(0);
            let rows = driver.once_replica(begin, &statement, &[]).await.expect("fallback");
            assert_eq!(rows.get(0, 0).expect("fallback result"), Datum::Bool(false));
        }).await;
    }
}
