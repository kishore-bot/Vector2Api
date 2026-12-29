//! The tables and functions pass the checks that the database module runs at
//! start: a mistake in a step would else show only there.

use v2_db_use::Schema;

use crate::store::db::{OWNER, functions_of_module, tables_of_module};

#[test]
fn the_tables_and_functions_are_right() {
    Schema::new(OWNER, &tables_of_module(), &functions_of_module()).expect("the database module takes them");
}
