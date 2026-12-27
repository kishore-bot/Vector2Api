//! The last source of an export and of an erase with audited models: the entries
//! of the person in the audit log.

use std::time::{SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use v2_sdk::{Error, Reply};

use crate::datum::Datum;
use crate::driver::Driver;
use crate::person::{Log, Person};
use crate::person_wire::{Part, Removed, erase_reply, export_reply};
use crate::reply::Out;

/// The rows of one export block, as `v2_audit_of_person` limits them.
const BLOCK: usize = 200;

#[derive(Deserialize)]
struct Entry {
    c0: i64,
    c1: String,
}

#[derive(Deserialize)]
struct Count {
    c0: i64,
}

impl<D: Driver> Person<D> {
    async fn log_run<T: for<'a> Deserialize<'a>>(&self, plan: usize, args: &[Datum]) -> Result<Vec<T>, Error> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_micros());
        let now = i64::try_from(now).unwrap_or(i64::MAX);
        let odd = || Error::failed("E_INTERNAL", "the audit log came back in another form");
        match self.db.run(plan, None, None, now, args, true).await? {
            Out::Json(bytes) => serde_json::from_slice(&bytes).map_err(|_| odd()),
            Out::Cells(_) => Err(odd()),
        }
    }

    /// One block of the entries after `cursor`; `at` is this source.
    pub(super) async fn export_log(&self, log: &Log, tenant: &str, user: &str, at: usize, cursor: &str) -> Result<Reply, Error> {
        let after: i64 = match cursor {
            "" => 0,
            text => text.parse().map_err(|_| Error::refused("E_VALIDATION", "this cursor is not from the block before"))?,
        };
        let args = [Datum::Text(tenant.into()), Datum::Text(user.into()), Datum::Int(after)];
        let rows: Vec<Entry> = self.log_run(log.export, &args).await?;
        let next = rows.last().filter(|_| rows.len() == BLOCK).map(|last| format!("{at}:{}", last.c0));
        let rows = rows.into_iter().map(|row| row.c1).collect();
        Ok(export_reply(vec![Part { table: log.table.clone(), kept: String::new(), rows }], next))
    }

    /// Blanks the user's name in the log and every entry of a row that was theirs.
    pub(super) async fn erase_log(&self, log: &Log, tenant: &str, user: &str) -> Result<Reply, Error> {
        let args = [Datum::Text(tenant.into()), Datum::Text(user.into())];
        let rows: Vec<Count> = self.log_run(log.forget, &args).await?;
        let count = rows.first().map_or(0, |row| row.c0);
        Ok(erase_reply(vec![Removed { table: log.table.clone(), count }], None))
    }
}
