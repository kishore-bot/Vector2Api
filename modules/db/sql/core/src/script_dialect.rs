//! What a database without one-statement writes needs on top of [`Dialect`]:
//! the placeholders of a script, JSON lists for many rows, and which features exist.

use v2_db::model::Kind;

use crate::dialect::Dialect;

/// Which engine writes the text. The text of the two engines differs in types only
/// where a table is created.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    Sqlite,
    MySql,
}

pub trait ScriptDialect: Dialect {
    fn engine(&self) -> Engine;

    /// True when rows can be locked (`FOR UPDATE`). SQLite has none: a write
    /// transaction takes the whole file.
    fn row_locks(&self) -> bool;

    /// True when insert, update and delete can return rows (`RETURNING`).
    fn returning(&self) -> bool;

    /// A table with one column `name` of `kind` made from a JSON array of scalars.
    /// `alias` names the table. The text holds one placeholder for the array.
    fn json_list(&self, json: &str, name: &str, kind: Kind, alias: &str) -> String;

    /// A table made from a JSON array of rows (`[[a0, b0], [a1, b1]]`): column `i`
    /// is `names[i]` of `kind`, read from place `i` of each row.
    fn json_rows(&self, json: &str, names: &[(String, Kind)], alias: &str) -> String;
}

/// The condition that is true for equal values, where two empty values are equal too,
/// written with a null-safe operator of the engine.
pub(crate) fn null_safe(left: &str, right: &str, operator: &str) -> String {
    format!("({left} {operator} {right})")
}
