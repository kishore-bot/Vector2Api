//! The transactions of the async code: `begin`, `end` and the sweep of the idle
//! ones. A commit here is where the cache learns what a transaction wrote.

use std::time::Instant;

use futures_util::StreamExt;

use crate::lock::Turn;
use crate::db::Db;
use crate::driver::{Begin, Driver, Fault};
use crate::failure::Failure;
use crate::retry::Pause;
use crate::tx::Open;

/// How many rollbacks of one sweep run at the same time.
const ROLLBACKS_AT_ONCE: usize = 16;

impl<D: Driver, P: Pause> Db<D, P> {
    /// `db.begin/1`: a new transaction, for `async def` code. Idle ones are rolled back first.
    pub async fn begin(&self, writes: bool) -> Result<u64, Failure> {
        self.sweep().await;
        self.opened(writes, None).await
    }

    /// `db.begin_locked/1`: a writing transaction that holds the lock `key`
    /// ([`crate::lock::lock_key`]) from its first statement to its end.
    pub async fn begin_locked(&self, key: i64) -> Result<u64, Failure> {
        self.sweep().await;
        // Before the place in the table, so that those who wait do not fill it.
        let turn = self.turn(key).await?;
        self.opened(true, Some((key, turn))).await
    }

    /// The place of this process in the line of a lock; none with one writer.
    pub(crate) async fn turn(&self, key: i64) -> Result<Option<Turn>, Failure> {
        if self.driver.one_writer() {
            return Ok(None);
        }
        let turn = self.turns.take(key, self.statement).await;
        turn.map(Some).map_err(|fault| self.log_fault(fault))
    }

    async fn opened(&self, writes: bool, lock: Option<(i64, Option<Turn>)>) -> Result<u64, Failure> {
        let reserved = self.sessions.reserve()?;
        let id = reserved.id();
        let begin = Begin { writes, limit: self.statement };
        let (opened, turn) = match lock {
            None => (self.driver.begin(begin).await, None),
            Some((key, turn)) => (self.begin_noted(begin, key).await, turn),
        };
        match opened {
            Ok(tx) => {
                self.reached();
                let written = self.cache.untouched();
                reserved.opened(writes, Open { tx, writes: written, turn });
                Ok(id)
            }
            Err(fault) => {
                reserved.failed();
                Err(self.log_fault(fault))
            }
        }
    }

    /// [`Driver::begin_locked`], and its line for the log.
    pub(crate) async fn begin_noted(&self, begin: Begin, key: i64) -> Result<D::Tx, Fault> {
        let opened = self.driver.begin_locked(begin, key).await;
        if let Some(note) = self.driver.note() {
            self.log_text(&note);
        }
        opened
    }

    /// `db.end/1`. After it the number refuses every statement. A commit after a
    /// failed statement is a fault: the transaction is rolled back.
    pub async fn end(&self, id: u64, commit: bool) -> Result<(), Failure> {
        // A statement still runs: the end is marked, and the transaction is rolled
        // back when that statement gives it back.
        let Some((Open { tx, mut writes, turn }, poisoned)) = self.sessions.end(id, commit)? else {
            return Ok(());
        };
        // `lock=` with an early lock: whatever the end, it is told only after the
        // disk, since what this command read may not be there yet.
        let early = self.driver.early(&tx);
        if commit && !poisoned {
            self.cache.mark(&mut writes).await;
            writes.committing();
            let mut done = self.driver.commit(tx).await.map_err(|fault| self.log_fault(fault));
            // The lock is free: the next one of the line may have its connection now.
            drop(turn);
            if let Some(number) = early && let Err(unsure) = self.flushed(number).await {
                done = Err(unsure);
            }
            writes.ran(&done);
            drop(writes);
            self.cache.send().await;
            return done;
        }
        let _ = self.driver.rollback(tx).await;
        drop(turn);
        drop(writes);
        self.cache.send().await;
        if let Some(number) = early {
            self.flushed(number).await?;
        }
        if commit {
            Err(Failure::Fault(Fault::Broken(
                "a statement failed in this transaction, so it was rolled back; nothing was saved".into(),
            )))
        } else {
            Ok(())
        }
    }

    /// Rolls back the transactions that were left idle too long, side by side: on a
    /// lost connection a rollback takes its whole time limit.
    pub async fn sweep(&self) {
        let expired = self.sessions.expired(Instant::now());
        futures_util::stream::iter(expired)
            .for_each_concurrent(ROLLBACKS_AT_ONCE, |open| async move {
                let _ = self.driver.rollback(open.tx).await;
            })
            .await;
    }
}
