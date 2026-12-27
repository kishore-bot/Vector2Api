//! Removing what is over, one block of each table at a time: rows of people who
//! never come back must not stay for ever, and no run may take long.

use v2_db_use::{Arg, Col, Fun, Function, find, remove};

use super::database::DbStore;
use super::rows;
use super::tables::*;
use crate::store::StoreError;

/// The most rows of one table in one run.
pub(crate) const BLOCK: i64 = 500;

const NOW: Arg = Arg::int("now");
const MOST: Arg = Arg::int("most");
const ALL: Arg = Arg::text("ids").list();

/// Where rows end, and the two functions that remove a block of them.
struct Over {
    table: &'static str,
    ends: Col,
    find: Fun,
    remove: Fun,
}

const OVER: [Over; 4] = [
    Over { table: SESSIONS, ends: EXPIRES, find: Fun("old_sessions"), remove: Fun("drop_old_sessions") },
    Over { table: CODES, ends: EXPIRES, find: Fun("old_codes"), remove: Fun("drop_old_codes") },
    Over { table: ENDED, ends: UNTIL, find: Fun("old_ended"), remove: Fun("drop_old_ended") },
    Over {
        table: ENDED_SESSIONS,
        ends: UNTIL,
        find: Fun("old_ended_sessions"),
        remove: Fun("drop_old_ended_sessions"),
    },
];

pub(super) fn functions() -> Vec<Function> {
    OVER.iter()
        .flat_map(|over| {
            [
                Function::new(over.find, &[NOW, MOST])
                    .then(find(over.table).when(over.ends.le(NOW)).by(over.ends.asc()).limit(MOST))
                    .gives(&[ID]),
                // The end is asked again: a row may have got a later one.
                Function::new(over.remove, &[ALL, NOW])
                    .then(remove(over.table).when(ID.among(ALL)).when(over.ends.le(NOW)))
                    .gives_count(),
            ]
        })
        .collect()
}

impl DbStore {
    pub(super) async fn clean_block(&self, now: i64) -> Result<(), StoreError> {
        for over in &OVER {
            let ids = rows::ids(self.call(over.find, &[now.into(), BLOCK.into()]).await?)?;
            if !ids.is_empty() {
                self.count(over.remove, &[ids.into(), now.into()]).await?;
            }
        }
        Ok(())
    }
}
