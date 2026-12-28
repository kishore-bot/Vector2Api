//! `lock=` with an early lock (`lock_commit = "early"`): the transaction commits
//! with `synchronous_commit = off`, so the lock is free before the disk has
//! written, and a later small transaction with the setting of the connection
//! puts all before it on the disk. The answer waits for that one.
//!
//! The flush has one connection of its own, beside the pool, and it is never
//! connected again for a flush. A server that crashed after a COMMIT and started
//! again would answer a new connection gladly, although the commit is gone. So
//! each connection has a number: a transaction takes the number before its
//! BEGIN, and its commit is confirmed only by a flush on that same connection,
//! which proves that the server ran all the time between.
//!
//! The disk way is taken when the entry says so, when the connections have
//! `synchronous_commit = off` by the owner's own setting, or when the server
//! refuses the flush.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use v2_db::datum::Datum;
use v2_db::driver::{Fault, Rows};

use crate::conn::Conn;
use crate::pool::Pool;

/// A transactional message writes a commit record, and its COMMIT waits for the
/// disk and the synchronous replicas, on every version of PostgreSQL.
const FLUSH: &str = "SELECT pg_logical_emit_message(true, 'vector2', '')";

/// How long a flush may take before the outcome is unsure.
const LIMIT: Duration = Duration::from_secs(30);

/// The connection of the flush and its number.
#[derive(Default)]
struct Wire {
    number: u64,
    conn: Option<Arc<Conn>>,
}

pub(crate) struct EarlyLock {
    wanted: bool,
    /// Set for good when this database takes the disk way after all.
    disk: AtomicBool,
    /// Held while a connection is made, never while a flush runs.
    wire: tokio::sync::Mutex<Wire>,
    note: Mutex<Option<String>>,
}

impl EarlyLock {
    pub(crate) fn new(wanted: bool) -> Self {
        Self { wanted, disk: AtomicBool::new(false), wire: tokio::sync::Mutex::default(), note: Mutex::new(None) }
    }

    /// The number of the flush connection, for a transaction of `lock=` that has
    /// sent nothing yet. None: the disk way.
    ///
    /// # Errors
    /// The server cannot be reached now; the next command asks again.
    pub(crate) async fn number(&self, pool: &Pool) -> Result<Option<u64>, Fault> {
        if !self.wanted || self.disk.load(Ordering::Relaxed) {
            return Ok(None);
        }
        // With the wait for the others: a server that does not answer must not
        // make them queue one connect after the other.
        let found = tokio::time::timeout(pool.wait(), self.connected(pool)).await;
        found.unwrap_or_else(|_| Err(Fault::Unavailable("no connection for the flush of lock= in time".into())))
    }

    async fn connected(&self, pool: &Pool) -> Result<Option<u64>, Fault> {
        let mut wire = self.wire.lock().await;
        if wire.conn.as_ref().is_some_and(|conn| conn.is_open()) {
            return Ok(Some(wire.number));
        }
        let mut conn = pool.connect().await?;
        let rows = conn.run("SELECT pg_catalog.current_setting('synchronous_commit')", &[]).await?;
        if rows.get(0, 0)? == Datum::Text("off".into()) {
            return Ok(self.stays("synchronous_commit is off on this connection".into()));
        }
        match conn.batch(FLUSH).await {
            Ok(()) => {}
            // The server said no, for example the role may not call the function.
            Err(Fault::Broken(why)) => return Ok(self.stays(format!("the flush is refused ({why})"))),
            Err(fault) => return Err(fault),
        }
        wire.number += 1;
        wire.conn = Some(Arc::new(conn));
        Ok(Some(wire.number))
    }

    /// One flush of the log, in autocommit. The number of the connection it ran on.
    pub(crate) async fn flush(&self) -> Result<u64, Fault> {
        let (number, conn) = {
            let wire = self.wire.lock().await;
            (wire.number, wire.conn.clone())
        };
        let Some(conn) = conn else {
            return Err(Fault::Unavailable("the connection of the flush is gone".into()));
        };
        let done = tokio::time::timeout(LIMIT, conn.batch(FLUSH)).await.unwrap_or(Err(Fault::TooSlow));
        if let Err(fault) = done {
            let mut wire = self.wire.lock().await;
            if wire.number == number {
                wire.conn = None;
            }
            return Err(fault);
        }
        Ok(number)
    }

    fn stays(&self, why: String) -> Option<u64> {
        self.disk.store(true, Ordering::Relaxed);
        let text = format!("lock=: {why}, so each command waits for the disk while it holds its lock, as with lock_commit = \"disk\"");
        *self.note.lock().unwrap_or_else(PoisonError::into_inner) = Some(text);
        None
    }

    /// The line for the log, once.
    pub(crate) fn note(&self) -> Option<String> {
        self.note.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}
