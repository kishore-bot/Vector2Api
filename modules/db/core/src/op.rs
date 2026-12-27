//! What a driver prepares: one trip to the database, with every rule already in
//! it. A driver never adds or drops a condition.

use crate::model::{FieldId, ModelId};
use crate::plan::{Math, Order, Sign, Sum};

/// The place of a value in the list that comes with each run. The slots of a
/// statement are numbered from 0 without a gap, and the list holds those only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Slot(pub u16);

/// The value of a column in a write.
#[derive(Clone, Debug, PartialEq)]
pub enum Put {
    Slot(Slot),
    Column(FieldId),
    /// The clock of the database, plus the seconds in the slot (a whole number).
    Clock(Option<Slot>),
    Math {
        op: Math,
        left: Box<Self>,
        right: Box<Self>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Filter {
    Compare {
        field: FieldId,
        sign: Sign,
        slot: Slot,
    },
    /// `Compare` where an empty value matches an empty field:
    /// `Equal` is `(col = $1 OR ($1 IS NULL AND col IS NULL))`, `NotEqual` is
    /// `(col <> $1 OR ($1 IS NULL AND col IS NOT NULL))`.
    /// For a nullable field, and for a required one when the value may be None
    /// and the plain comparison would lose rows (`!=`, or `==` under `not`).
    /// The driver must not use IS NOT DISTINCT FROM here.
    Same {
        field: FieldId,
        sign: Sign,
        slot: Slot,
    },
    /// Empty, or not empty.
    Null {
        field: FieldId,
        empty: bool,
    },
    /// A time field against the clock of the database, plus the seconds in the slot.
    Clock {
        field: FieldId,
        sign: Sign,
        plus: Option<Slot>,
    },
    /// The slot holds a list. An empty list matches nothing.
    In {
        field: FieldId,
        slot: Slot,
    },
    InRows {
        field: FieldId,
        model: ModelId,
        take: FieldId,
        filter: Box<Self>,
    },
    /// `fold`: without case (`case=False`).
    Contains {
        field: FieldId,
        slot: Slot,
        fold: bool,
    },
    StartsWith {
        field: FieldId,
        slot: Slot,
        fold: bool,
    },
    Search {
        field: FieldId,
        slot: Slot,
    },
    /// An empty list is true.
    All(Vec<Self>),
    /// An empty list is false.
    Any(Vec<Self>),
    /// The rows for which the inner condition is false. An empty field compared
    /// with a filled value stays unknown, so its row comes back neither way. An
    /// empty VALUE is different: under an odd number of `Not`, `Same` with an
    /// empty value must give every filled field for `Equal` and every empty one
    /// for `NotEqual`, and an empty value in the rows of `InRows` must not take
    /// every row away.
    Not(Box<Self>),
}

/// The tenant of the request must own the row that a new value points to. The
/// driver holds that row until the end of the transaction, and answers with
/// [`Fault::Missing`](crate::driver::Fault::Missing) when it is not there.
#[derive(Clone, Debug, PartialEq)]
pub struct Owned {
    pub model: ModelId,
    /// Which of the written fields points to it.
    pub field: FieldId,
    pub filter: Filter,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    /// The SQL of one database, a constant of a module (`db.fixed/1`). `params`
    /// are the values of `$1`, `$2` and so on; `columns` of the answer come back.
    /// Only PostgreSQL runs it.
    Fixed {
        sql: std::sync::Arc<str>,
        params: Vec<Slot>,
        columns: u16,
        writes: bool,
    },
    /// `limit` is always there: a read has an end. With `lock` the rows are held,
    /// in the order of the key.
    Select {
        model: ModelId,
        fields: Vec<FieldId>,
        filter: Filter,
        order: Vec<Order>,
        limit: Slot,
        lock: bool,
    },
    /// Locks all rows of the filter in the order of the key and gives nothing
    /// back. It has no limit, so it never misses a row.
    Lock {
        model: ModelId,
        filter: Filter,
    },
    /// Several numbers over the rows of `filter`; one column for each mark.
    Counts {
        model: ModelId,
        filter: Filter,
        marks: Vec<Filter>,
    },
    Group {
        model: ModelId,
        filter: Filter,
        by: Vec<FieldId>,
        sums: Vec<(Sum, Option<FieldId>)>,
        order: Vec<(u16, bool)>,
        limit: Slot,
    },
    /// Rows after the cursor values in `after` (one slot for each entry of
    /// `order`, all empty for the first page).
    Page {
        model: ModelId,
        fields: Vec<FieldId>,
        filter: Filter,
        order: Vec<Order>,
        after: Vec<Slot>,
        limit: Slot,
    },
    /// One row. `give` are the fields that come back.
    Insert {
        model: ModelId,
        values: Vec<(FieldId, Put)>,
        owned: Vec<Owned>,
        give: Vec<FieldId>,
    },
    /// Many rows in one statement. Each slot holds a list, all of the same length.
    InsertMany {
        model: ModelId,
        values: Vec<(FieldId, Slot)>,
        owned: Vec<Owned>,
        give: Vec<FieldId>,
    },
    /// Gives `give` of each changed row, or only their number when it is empty.
    Update {
        model: ModelId,
        filter: Filter,
        set: Vec<(FieldId, Put)>,
        owned: Vec<Owned>,
        give: Vec<FieldId>,
    },
    /// Different values for many rows in one statement. The slots hold lists of
    /// the same length; `key` picks the row. Rows are locked in the order of the key.
    UpdateMany {
        model: ModelId,
        filter: Filter,
        key: Slot,
        set: Vec<(FieldId, Slot)>,
        owned: Vec<Owned>,
        /// The version of each changed row counts up by one, in the same statement.
        bump: Option<FieldId>,
    },
    Delete {
        model: ModelId,
        filter: Filter,
    },
    /// Locks up to `limit` rows of `filter` that no other transaction holds, in
    /// `order` then the key, changes them and gives `fields` with the new values,
    /// in the order of the values before the change.
    Take {
        model: ModelId,
        fields: Vec<FieldId>,
        filter: Filter,
        order: Vec<Order>,
        limit: Slot,
        set: Vec<(FieldId, Put)>,
    },
    /// Adds the row of `values`, or changes the row that `find` picks. `conflict`
    /// are the columns of the unique rule, as the database has them (the tenant in
    /// front). `guard` holds the tenant and deleted rules: a row that it refuses is
    /// never changed or given, the answer is [`Fault::Taken`](crate::driver::Fault::Taken).
    /// Gives one row: `give`, then a bool that is true for an added row.
    Upsert {
        model: ModelId,
        values: Vec<(FieldId, Put)>,
        conflict: Vec<FieldId>,
        find: Filter,
        guard: Filter,
        set: Vec<(FieldId, Put)>,
        owned: Vec<Owned>,
        give: Vec<FieldId>,
    },
}
