//! A filter as a tree with places for the values. `compile` makes it once at
//! startup, `fill` turns it into a MongoDB filter for each run.

use v2_db::op::Slot;

use crate::spec::{Coll, Key};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cmp {
    Equal,
    NotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
}

#[derive(Debug)]
pub(crate) enum Cond {
    All(Box<[Cond]>),
    Any(Box<[Cond]>),
    /// Never matches an empty value, on either side.
    Compare { key: Key, cmp: Cmp, slot: Slot },
    /// `Compare` of a nullable field, where an empty value asks for empty fields.
    Same { key: Key, equal: bool, slot: Slot },
    Null { name: Box<str>, empty: bool },
    /// A time field against the clock of the database, plus the seconds.
    Clock { name: Box<str>, cmp: Cmp, plus: Option<Slot> },
    In { key: Key, negated: bool, slot: Slot },
    /// `In` with the values that the subquery with this number gives.
    InSub { key: Key, negated: bool, sub: usize },
    /// `contains` or `starts_with`.
    Text { name: Box<str>, start: bool, fold: bool, negated: bool, slot: Slot },
    Search { name: Box<str>, slot: Slot },
}

/// A column of the rows of another collection. It is read before the statement
/// that uses it, in the same transaction.
#[derive(Debug)]
pub(crate) struct Sub {
    pub coll: Coll,
    pub take: Key,
    pub filter: Cond,
}
