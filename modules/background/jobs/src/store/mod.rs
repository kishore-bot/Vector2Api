//! The tables and functions of the module (`v2-db-use`).

pub(crate) mod add;
pub(crate) mod admin;
pub(crate) mod batches;
pub(crate) mod blocks;
pub(crate) mod claim;
pub(crate) mod sagas;
pub(crate) mod tables;
pub(crate) mod test;
pub(crate) mod upkeep;

use v2_db_use::{Function, Table};

pub(crate) fn tables() -> Vec<Table> {
    let mut all = Vec::from(tables::tables());
    all.extend(batches::tables());
    all.push(sagas::table());
    all
}

pub(crate) fn functions() -> Vec<Function> {
    // A `take` comes first, so that Neo4j refuses with the text about `take`.
    let mut all = upkeep::functions();
    all.extend(add::functions());
    all.extend(claim::functions());
    all.extend(admin::functions());
    all.extend(batches::functions());
    all.extend(blocks::functions());
    all.extend(sagas::functions());
    all.extend(crate::person::functions());
    all.extend(test::functions());
    all
}
