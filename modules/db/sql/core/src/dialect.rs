//! What differs between SQL databases. A dialect writes names, placeholders,
//! casts and a few functions. The rules of a plan stay in the compiler, so a
//! new database only needs this trait.

use v2_db::model::Kind;

/// How the value of one slot is bound: its kind, and whether it is a list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bind {
    pub kind: Kind,
    pub list: bool,
}

pub trait Dialect: Send + Sync {
    /// A name, quoted. Names come from the catalog only, but a `"` in one
    /// must still not end the name.
    fn quote(&self, name: &str) -> String;

    /// The placeholder of a slot. The first slot is the first placeholder.
    fn param(&self, slot: u16) -> String;

    /// The name of the database type for a kind.
    fn type_name(&self, kind: Kind) -> &'static str;

    /// `value` as the type of `bind`, so the server knows the type at once.
    fn cast(&self, value: &str, bind: Bind) -> String;

    /// True when `column` holds `value` as text.
    fn contains(&self, column: &str, value: &str) -> String;

    /// True when `column` starts with `value`.
    fn starts_with(&self, column: &str, value: &str) -> String;

    /// True when the words of `value` are in the words of `column`, the same
    /// words that the index of the column holds.
    fn search(&self, column: &str, value: &str) -> String;

    /// Equal, where two empty values are equal too.
    fn same(&self, left: &str, right: &str) -> String;

    /// Equal to a value of a nullable field: an empty value matches an empty column.
    /// The value is named twice, so it must be a parameter (`$n`), not an expression.
    fn equal_or_empty(&self, column: &str, value: &str) -> String;

    /// Not equal to a value of a nullable field: an empty value matches every filled
    /// column. Not `NOT equal_or_empty`: that is NULL, so no row, for an empty value.
    fn differs_or_filled(&self, column: &str, value: &str) -> String;

    /// The number of rows where `cond` is true, in an aggregate.
    fn count_when(&self, cond: &str) -> String;

    /// The lock of the rows of `alias`, with a leading space. `share` takes a
    /// shared lock that still blocks writers.
    fn lock(&self, alias: &str, share: bool) -> String;

    /// A table made of lists: row `i` holds the `i`-th item of each list, named
    /// `names`. With `ordered` the last name is the position, from 1.
    fn lists(&self, args: &[String], alias: &str, names: &[String], ordered: bool) -> String;
}
