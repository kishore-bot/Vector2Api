//! What a test reads: the jobs of the table, the newest first.

use v2_db_use::{Fun, Function, find};

use crate::store::tables::*;

pub(crate) const LISTED: Fun = Fun("listed");
/// The most that one test reads.
const MOST: i64 = 1000;

pub(crate) fn functions() -> Vec<Function> {
    vec![
        Function::new(LISTED, &[])
            .then(find(JOBS).by(MADE.desc()).limit(MOST))
            .gives(&[ID, NAME, INPUT, BINARY, TENANT, USER, RUN_AT, STATE]),
    ]
}
