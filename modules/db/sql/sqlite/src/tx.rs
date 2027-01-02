//! A transaction on one leased connection. It takes the connection with its first
//! statement, and BEGIN goes with that (IMMEDIATE for a write, so the write lock is taken
//! then). There is one writer: what nobody uses yet holds nobody up. After a failed
//! statement only a rollback is possible, and a dropped transaction rolls back on its thread.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use v2_db::datum::Datum;
use v2_db::driver::Fault;

use crate::fault;
use crate::lane::{Lane, Lease};
use crate::prepare::{Plan, Prepared};
use crate::rows::SqliteRows;
use crate::run;
use crate::worker::{Conn, Job, Worker, heard};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Open,
    /// A statement failed, or its future was dropped before it answered. Only a
    /// rollback follows.
    Faulted,
    /// Committed, rolled back or lost. Takes nothing more.
    Done,
}

/// One open transaction. Dropped without `commit` or `rollback`, it rolls back.
pub struct SqliteTx {
    lane: Arc<Lane>,
    writes: bool,
    /// None until the first statement.
    lease: Option<Lease>,
    state: State,
    limit: Duration,
}

/// Rolls back when a transaction is still open on the connection. Safe to call
/// when none is: a connection with no transaction is left alone.
pub(crate) fn roll_back(conn: &mut Conn) {
    if !conn.db.is_autocommit() {
        let _ = conn.db.execute_batch("ROLLBACK");
    }
}

/// The answer of a call on the thread, with the statement's own answer inside.
pub(crate) fn flatten<T>(answer: Result<Result<T, Fault>, Fault>) -> Result<T, Fault> {
    answer.and_then(|inner| inner)
}

impl SqliteTx {
    pub(crate) fn new(lane: Arc<Lane>, writes: bool, limit: Duration) -> Self {
        Self { lane, writes, lease: None, state: State::Open, limit }
    }

    /// The thread for the next statement, and the BEGIN that goes before the first one.
    /// Until the statement has answered only a rollback is possible, so a request that is
    /// dropped in the middle still rolls back.
    async fn next(&mut self) -> Result<(Worker, Option<&'static str>), Fault> {
        self.check_open()?;
        self.state = State::Faulted;
        if let Some(lease) = &self.lease {
            return Ok((lease.worker().clone(), None));
        }
        let lease = self.lane.lease().await?;
        let worker = lease.worker().clone();
        self.lease = Some(lease);
        Ok((worker, Some(if self.writes { "BEGIN IMMEDIATE" } else { "BEGIN DEFERRED" })))
    }

    fn check_open(&self) -> Result<(), Fault> {
        match self.state {
            State::Open => Ok(()),
            State::Faulted => Err(Fault::Broken("an earlier statement failed; only a rollback is possible".into())),
            State::Done => Err(Fault::Closed),
        }
    }

    /// One statement. Any failure leaves the transaction faulted.
    pub(crate) async fn run(&mut self, op: &Prepared, values: &[Datum]) -> Result<SqliteRows, Fault> {
        let (worker, begin) = self.next().await?;
        let (plan, values, limit): (Arc<Plan>, Vec<Datum>, Duration) = (Arc::clone(&op.0), values.to_vec(), self.limit);
        let answer = worker
            .call(move |conn| {
                start(conn, begin)?;
                conn.arm(limit);
                let out = run::run(&conn.db, &plan, &values);
                conn.disarm();
                out
            })
            .await;
        let rows = flatten(answer)?;
        self.state = State::Open;
        Ok(rows)
    }

    /// Several statements in order on the thread. The answer is the first failure,
    /// with its place in `ops`.
    pub(crate) async fn run_all(&mut self, ops: &[(&Prepared, &[Datum])]) -> Result<Vec<SqliteRows>, (usize, Fault)> {
        let (worker, begin) = self.next().await.map_err(|fault| (0, fault))?;
        let work: Vec<(Arc<Plan>, Vec<Datum>)> =
            ops.iter().map(|(op, values)| (Arc::clone(&op.0), values.to_vec())).collect();
        let limit = self.limit;
        let answer = worker
            .call(move |conn| {
                start(conn, begin).map_err(|fault| (0, fault))?;
                let mut out = Vec::with_capacity(work.len());
                let mut failure = None;
                for (index, (plan, values)) in work.iter().enumerate() {
                    // The limit is for each statement, not for all of them together.
                    conn.arm(limit);
                    match run::run(&conn.db, plan, values) {
                        Ok(rows) => out.push(rows),
                        Err(fault) => {
                            failure = Some((index, fault));
                            break;
                        }
                    }
                }
                conn.disarm();
                failure.map_or(Ok(out), Err)
            })
            .await;
        match answer {
            Ok(Ok(rows)) => {
                self.state = State::Open;
                Ok(rows)
            }
            Ok(Err(failure)) => Err(failure),
            Err(fault) => Err((0, fault)),
        }
    }

    /// `Ok` only after COMMIT is done. A transaction with a failed statement is
    /// rolled back instead: COMMIT is never sent after one.
    pub(crate) async fn commit(mut self) -> Result<(), Fault> {
        let state = self.state;
        self.state = State::Done;
        let Some(mut lease) = self.lease.take() else {
            // Nothing ran: nothing to commit. Or no connection was free.
            return if state == State::Open { Ok(()) } else { Err(not_committed()) };
        };
        if state != State::Open {
            let _ = end(&mut lease).await;
            return Err(not_committed());
        }
        let worker = lease.worker().clone();
        let broken = worker.mark();
        let answer = worker
            .hand(move |conn| {
                let done = conn.db.execute_batch("COMMIT").map_err(|error| fault::plain(&error));
                if done.is_err() {
                    // COMMIT that failed leaves the transaction open: roll it back, before
                    // the thread does anything else.
                    roll_back(conn);
                    broken.store(!conn.db.is_autocommit(), Ordering::Release);
                }
                done
            })
            .await?;
        // The disk works now. The next writer may stand behind this commit: its first
        // statement runs when the commit has ended, without a way back to here between them.
        let kept = (!self.writes).then_some(lease);
        let done = flatten(heard(answer).await);
        drop(kept);
        done
    }

    /// Ends the transaction without committing.
    pub(crate) async fn rollback(mut self) -> Result<(), Fault> {
        self.state = State::Done;
        match self.lease.take() {
            Some(mut lease) => end(&mut lease).await,
            None => Ok(()),
        }
    }
}

fn not_committed() -> Fault {
    Fault::Broken("a statement failed before COMMIT; the transaction was rolled back".into())
}

/// BEGIN, on the thread and right before the first statement.
fn start(conn: &mut Conn, begin: Option<&'static str>) -> Result<(), Fault> {
    let Some(begin) = begin else { return Ok(()) };
    roll_back(conn);
    conn.db.execute_batch(begin).map_err(|error| fault::plain(&error))
}

/// Rolls back. The connection is closed only when a transaction stays open on it:
/// closing the one connection of `:memory:` would throw the whole database away.
async fn end(lease: &mut Lease) -> Result<(), Fault> {
    let answer = lease
        .worker()
        .call(|conn| {
            roll_back(conn);
            conn.db.is_autocommit()
        })
        .await;
    if matches!(answer, Ok(true)) {
        return Ok(());
    }
    lease.discard();
    answer.and(Err(Fault::Broken("the rollback did not end the transaction".into())))
}

impl Drop for SqliteTx {
    /// A transaction that nobody ended rolls back. The rollback is queued before the
    /// connection goes back, so the next user of the connection never sees it open.
    fn drop(&mut self) {
        if let Some(lease) = self.lease.take() {
            let job: Job = Box::new(roll_back);
            lease.worker().queue(job);
        }
    }
}
