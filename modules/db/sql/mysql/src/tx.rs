//! A transaction on one connection. Its statements run in order. After a failed
//! statement only a rollback is sent: COMMIT is never sent. A transaction that is
//! dropped without an end closes its connection (`Conn`), so the server rolls it
//! back. `mysql_async` does not do that: it only knows transactions it started.

use std::time::{Duration, Instant};

use v2_db::datum::Datum;
use v2_db::driver::{Begin, Fault};

use crate::conn::{Conn, lost};
use crate::prepare::Prepared;
use crate::rows::MyRows;
use crate::run::run_steps;

/// One open transaction. Its connection is held until `commit` or `rollback`.
pub struct MyTx {
    conn: Conn,
    /// A statement failed, or its future was dropped before it answered.
    faulted: bool,
    /// The limit of one statement.
    limit: Duration,
    /// The transaction may not stay open past this.
    deadline: Instant,
}

impl MyTx {
    /// Opens the transaction on the connection, open for `longest` at most.
    ///
    /// # Errors
    /// The server refuses to start the transaction.
    pub(crate) async fn start(mut conn: Conn, begin: Begin, longest: Duration) -> Result<Self, Fault> {
        let limit = conn.cap_limit(begin.limit);
        let deadline = Instant::now() + longest;
        conn.start(begin.writes).await?;
        Ok(Self { conn, faulted: false, limit, deadline })
    }

    /// One statement, in the transaction.
    ///
    /// # Errors
    /// An earlier statement failed, the transaction is too old, or this statement fails.
    pub(crate) async fn run(&mut self, op: &Prepared, values: &[Datum]) -> Result<MyRows, Fault> {
        if self.faulted {
            return Err(Fault::Broken(
                "an earlier statement failed; only a rollback is possible".into(),
            ));
        }
        // Faulted until every step of this call is seen to succeed.
        self.faulted = true;
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(Fault::TooSlow);
        }
        self.conn.set_limit(self.limit.min(left));
        match run_steps(&mut self.conn, op, values).await {
            Ok(rows) => {
                self.faulted = false;
                Ok(rows)
            }
            Err(fault) => {
                if lost(&fault) {
                    self.conn.poison();
                }
                Err(fault)
            }
        }
    }

    /// Several statements in order. The answer is the first fault, with its place.
    ///
    /// # Errors
    /// The first statement that fails, with its place in `ops`.
    pub(crate) async fn run_all(
        &mut self,
        ops: &[(&Prepared, &[Datum])],
    ) -> Result<Vec<MyRows>, (usize, Fault)> {
        let mut out = Vec::with_capacity(ops.len());
        for (index, (op, values)) in ops.iter().enumerate() {
            match self.run(op, values).await {
                Ok(rows) => out.push(rows),
                Err(fault) => return Err((index, fault)),
            }
        }
        Ok(out)
    }

    /// COMMIT, only when every statement was seen to succeed. Otherwise the
    /// transaction is rolled back and the answer is a fault.
    ///
    /// # Errors
    /// A statement failed earlier, the transaction is too old, or the server does
    /// not confirm the COMMIT.
    pub(crate) async fn commit(mut self) -> Result<(), Fault> {
        let late = Instant::now() >= self.deadline;
        if self.faulted || late {
            let fault = if self.faulted {
                Fault::Broken("a statement failed before COMMIT; the transaction was rolled back".into())
            } else {
                Fault::TooSlow
            };
            self.rollback().await?;
            return Err(fault);
        }
        self.conn.set_limit(self.limit);
        self.conn.finish("COMMIT").await
    }

    /// Ends the transaction without committing.
    ///
    /// # Errors
    /// The server refuses the rollback; the connection is then closed.
    pub(crate) async fn rollback(mut self) -> Result<(), Fault> {
        // A lost connection is closed by the drop, and that rolls back.
        if !self.conn.usable() {
            return Ok(());
        }
        self.conn.set_limit(self.limit);
        self.conn.finish("ROLLBACK").await
    }
}
