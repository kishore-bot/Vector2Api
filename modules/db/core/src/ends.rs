//! The transactions of the async code: `begin`, `end` and the sweep of the idle
//! ones. A commit here is where the cache learns what a transaction wrote.

use std::time::Instant;

use crate::db::Db;
use crate::driver::{Begin, Driver, Fault};
use crate::failure::Failure;
use crate::retry::Pause;
use crate::tx::Open;

impl<D: Driver, P: Pause> Db<D, P> {
    /// `db.begin/1`: a new transaction, for `async def` code. Idle ones are rolled back first.
    pub async fn begin(&self, writes: bool) -> Result<u64, Failure> {
        self.sweep().await;
        let reserved = self.sessions.reserve()?;
        let id = reserved.id();
        match self
            .driver
            .begin(Begin {
                writes,
                limit: self.statement,
            })
            .await
        {
            Ok(tx) => {
                let written = self.cache.untouched();
                reserved.opened(writes, Open { tx, writes: written });
                Ok(id)
            }
            Err(fault) => {
                reserved.failed();
                Err(self.log_fault(fault))
            }
        }
    }

    /// `db.end/1`. After it the number refuses every statement. A commit after a
    /// failed statement is a fault: the transaction is rolled back.
    pub async fn end(&self, id: u64, commit: bool) -> Result<(), Failure> {
        // A statement still runs: the end is marked, and the transaction is rolled
        // back when that statement gives it back.
        let Some((Open { tx, mut writes }, poisoned)) = self.sessions.end(id, commit)? else {
            return Ok(());
        };
        if commit && !poisoned {
            self.cache.mark(&mut writes).await;
            writes.committing();
            let done = self.driver.commit(tx).await;
            writes.ended(&done);
            drop(writes);
            self.cache.send().await;
            return done.map_err(|fault| self.log_fault(fault));
        }
        let _ = self.driver.rollback(tx).await;
        drop(writes);
        self.cache.send().await;
        if commit {
            Err(Failure::Fault(Fault::Broken(
                "a statement failed in this transaction, so it was rolled back; nothing was saved".into(),
            )))
        } else {
            Ok(())
        }
    }

    /// Rolls back the transactions that were left idle too long.
    pub async fn sweep(&self) {
        for open in self.sessions.expired(Instant::now()) {
            let _ = self.driver.rollback(open.tx).await;
        }
    }
}
