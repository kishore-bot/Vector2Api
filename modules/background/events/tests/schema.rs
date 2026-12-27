//! The tables and functions fit each other.

#[test]
fn the_tables_and_functions_are_right() {
    v2_events::schema().expect("a mistake in the tables or functions");
}
