//! A transaction, and its commit. A commit whose result is not known is asked
//! again (MongoDB may repeat it safely), and the work is never run again.

use std::time::{Duration, Instant};

use mongodb::ClientSession;
use mongodb::error::UNKNOWN_TRANSACTION_COMMIT_RESULT;
use mongodb::options::{ReadConcern, WriteConcern};
use tokio::sync::OwnedSemaphorePermit;
use v2_db::driver::Fault;
use v2_db::long_tx::LongTransaction;

use crate::fault::fault;
use crate::queue::Locks;

/// How often a commit is asked when MongoDB cannot say whether it happened.
const COMMIT_TRIES: u32 = 3;

/// One transaction. Dropping it aborts it (the session does that).
pub struct MongoTx {
    /// None for a read-only one: each read sees what is committed, as READ
    /// COMMITTED of SQL, and needs no replica set.
    pub(crate) session: Option<ClientSession>,
    /// Freed after the server has answered a commit or a rollback, or on drop.
    pub(crate) locks: Locks,
    /// A statement failed: nothing may be committed.
    pub(crate) failed: bool,
    pub(crate) opened: Instant,
    /// The place in the pool.
    pub(crate) _permit: OwnedSemaphorePermit,
    /// Says at the end of a writing one that it was long.
    pub(crate) _long: Option<LongTransaction>,
}

/// Snapshot reads and majority writes: a count after a lock sees every commit
/// that the lock did not conflict with.
pub(crate) async fn start(session: &mut ClientSession, commit_limit: Duration) -> Result<(), Fault> {
    session
        .start_transaction()
        .read_concern(ReadConcern::snapshot())
        .write_concern(WriteConcern::majority())
        .max_commit_time(commit_limit)
        .await
        .map_err(|e| fault(&e))
}

fn unconfirmed(why: &str) -> Fault {
    // Never `Contended`: the core would run the work again, and it may be stored.
    Fault::Unavailable(format!(
        "MongoDB did not confirm the commit, so the result is unknown; check the data before the work is done again: {why}"
    ))
}

pub(crate) async fn commit(session: &mut ClientSession, limit: Duration) -> Result<(), Fault> {
    let mut unknown = false;
    let mut last = String::new();
    for attempt in 1..=COMMIT_TRIES {
        match tokio::time::timeout(limit, session.commit_transaction()).await {
            Err(_) => return Err(unconfirmed("no answer in time")),
            Ok(Ok(())) => return Ok(()),
            Ok(Err(error)) if error.contains_label(UNKNOWN_TRANSACTION_COMMIT_RESULT) => {
                unknown = true;
                last = error.to_string();
                tokio::time::sleep(Duration::from_millis(100) * attempt).await;
            }
            // After one unknown answer, a later error says nothing about the first try.
            Ok(Err(error)) if unknown => return Err(unconfirmed(&error.to_string())),
            // Aborted for sure: a conflict may be run again.
            Ok(Err(error)) => return Err(fault(&error)),
        }
    }
    Err(unconfirmed(&last))
}
