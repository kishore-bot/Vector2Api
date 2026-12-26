//! One open transaction. After a failed action only a rollback is possible:
//! COMMIT is never sent then, and a commit with an unknown result is never run
//! again.

use std::sync::Arc;
use std::time::Duration;

use neo4rs::{Query, Row, Txn};
use v2_db::driver::Fault;

use crate::cypher::prepare::Rules;
use crate::server::fault::fault;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Open,
    /// An action failed, or its future was dropped before it ended. Only a
    /// rollback follows.
    Faulted,
}

/// Dropped without `commit` or `rollback`, its connection is closed, and the
/// server rolls the transaction back.
pub struct NeoTx {
    /// None once a statement took too long: the connection was closed.
    txn: Option<Txn>,
    state: State,
    pub(crate) writes: bool,
    /// For each statement.
    limit: Duration,
    /// The rules of the model of the action that runs.
    rules: Arc<Rules>,
}

impl NeoTx {
    pub(crate) fn new(txn: Txn, writes: bool, limit: Duration) -> Self {
        Self { txn: Some(txn), state: State::Open, writes, limit, rules: Arc::default() }
    }

    /// Before an action. If its future is dropped half way, the state stays
    /// faulted, so no COMMIT is sent for work nobody saw succeed.
    pub(crate) fn enter(&mut self, rules: &Arc<Rules>) -> Result<(), Fault> {
        match (self.state, &self.txn) {
            (State::Open, Some(_)) => {
                self.state = State::Faulted;
                self.rules = Arc::clone(rules);
                Ok(())
            }
            (State::Faulted, _) => Err(Fault::Broken(
                "an earlier statement failed; only a rollback is possible".into(),
            )),
            (State::Open, None) => Err(Fault::Closed),
        }
    }

    /// After every statement of an action answered without a fault.
    pub(crate) fn leave(&mut self) {
        self.state = State::Open;
    }

    /// Runs one statement and reads all its rows.
    pub(crate) async fn rows(&mut self, query: Query) -> Result<Vec<Row>, Fault> {
        let txn = self.txn.as_mut().ok_or(Fault::Closed)?;
        let answer = tokio::time::timeout(self.limit, collect(txn, query)).await;
        match answer {
            Ok(rows) => rows.map_err(|error| fault(&error, &self.rules)),
            Err(_) => {
                // The answer is still on its way: the connection is closed.
                self.txn = None;
                Err(Fault::TooSlow)
            }
        }
    }

    /// Runs one statement whose rows nobody reads, in one trip.
    pub(crate) async fn exec(&mut self, query: Query) -> Result<(), Fault> {
        let txn = self.txn.as_mut().ok_or(Fault::Closed)?;
        let answer = tokio::time::timeout(self.limit, txn.run(query)).await;
        match answer {
            Ok(done) => done.map_err(|error| fault(&error, &self.rules)),
            Err(_) => {
                self.txn = None;
                Err(Fault::TooSlow)
            }
        }
    }

    /// `Ok` only after the server has run COMMIT.
    pub(crate) async fn commit(mut self) -> Result<(), Fault> {
        if self.state == State::Faulted {
            let _ = self.rollback().await;
            return Err(Fault::Broken(
                "a statement failed before COMMIT; the transaction was rolled back".into(),
            ));
        }
        let txn = self.txn.take().ok_or(Fault::Closed)?;
        match tokio::time::timeout(self.limit, txn.commit()).await {
            Ok(Ok(())) => Ok(()),
            // The server answered: the result is known.
            Ok(Err(error @ neo4rs::Error::Neo4j(_))) => Err(fault(&error, &self.rules)),
            Ok(Err(error)) => Err(unknown(&error.to_string())),
            Err(_) => Err(unknown("no answer in time")),
        }
    }

    pub(crate) async fn rollback(mut self) -> Result<(), Fault> {
        // Without a transaction the connection is closed already, and the server rolls back.
        let Some(txn) = self.txn.take() else { return Ok(()) };
        txn.rollback().await.map_err(|error| fault(&error, &self.rules))
    }
}

/// Never `Contended`: the commit may have happened, so it is not run again.
fn unknown(why: &str) -> Fault {
    Fault::Unavailable(format!("the result of the commit is unknown; check the data before writing again: {why}"))
}

async fn collect(txn: &mut Txn, query: Query) -> Result<Vec<Row>, neo4rs::Error> {
    let mut stream = txn.execute(query).await?;
    let mut rows = Vec::new();
    while let Some(row) = stream.next(&mut *txn).await? {
        rows.push(row);
    }
    Ok(rows)
}
