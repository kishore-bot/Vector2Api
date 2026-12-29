//! What an `@db` function does, as data: steps in written order. The first error
//! in this order is the answer. No tenant rule, no SQL and no database name.

use crate::datum::Datum;
use crate::model::{FieldId, ModelId};

/// The place of a step in the [`Plan`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StepId(pub u16);

#[derive(Clone, Debug)]
pub struct Plan {
    /// Unit and method, for messages and the log.
    pub name: Box<str>,
    pub steps: Vec<Step>,
    pub answer: Answer,
}

/// Where a value comes from.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Const(Datum),
    /// An argument of the function. The path goes into a typed argument, field by
    /// field.
    Arg {
        arg: u16,
        path: Vec<u16>,
    },
    /// A field of the row that an earlier step gave.
    Row {
        step: StepId,
        field: FieldId,
    },
    /// The number that an earlier `count` gave, or how many rows an earlier
    /// `change`, `remove` or `take` changed: 0 means that a race was lost.
    Counted(StepId),
    /// Whether an earlier `put` added its row (true) or found it (false).
    Inserted(StepId),
    /// The time of the DATABASE, plus this many seconds (may be negative). Only
    /// a whole new value of `change`, `take` or `put`, or one side of their
    /// conditions. Where several machines work, a lease must use this clock.
    Clock(Option<Box<Self>>),
    /// The time of the request. The same in every step.
    Now,
    /// A value of the caller. Only a rule of `only` holds one.
    Caller(CallerPart),
    /// The item of the list in [`Step::Add::each`]; the path as in `Arg`.
    Item {
        path: Vec<u16>,
    },
    /// A column of the row that a `change` changes: `position=Task.position - 1`.
    Column(FieldId),
    Math {
        op: Math,
        left: Box<Self>,
        right: Box<Self>,
    },
}

/// What a rule may read of the caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallerPart {
    User,
    Tenant,
    Permissions,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Math {
    Add,
    Sub,
    Mul,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sign {
    Equal,
    NotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
}

/// A condition of `where=`.
#[derive(Clone, Debug, PartialEq)]
pub enum Cond {
    /// Against a value that is None, `Equal` and `NotEqual` ask for (not) empty.
    Compare {
        field: FieldId,
        sign: Sign,
        value: Value,
    },
    /// The value is a list.
    In {
        field: FieldId,
        values: Value,
    },
    /// A column of the rows of another model, in the same statement.
    InRows {
        field: FieldId,
        model: ModelId,
        take: FieldId,
        wheres: Vec<Self>,
    },
    /// Text in a text. Special characters of the database are plain characters.
    /// `fold`: without case (`case=False`).
    Contains {
        field: FieldId,
        value: Value,
        fold: bool,
    },
    StartsWith {
        field: FieldId,
        value: Value,
        fold: bool,
    },
    Search {
        field: FieldId,
        value: Value,
    },
    All(Vec<Self>),
    Any(Vec<Self>),
    Not(Box<Self>),
    /// Left out when this argument is None: `optional(...)`.
    Given {
        value: Value,
        part: Box<Self>,
    },
}

/// A condition of `check`, on values that the runner has.
#[derive(Clone, Debug, PartialEq)]
pub enum Test {
    Compare {
        left: Value,
        sign: Sign,
        right: Value,
    },
    All(Vec<Self>),
    Any(Vec<Self>),
    Not(Box<Self>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Order {
    pub field: FieldId,
    pub down: bool,
}

/// The error of a `check`: the class (its code and status) and the text.
#[derive(Clone, Debug, PartialEq)]
pub struct Refusal {
    pub code: Box<str>,
    pub message: Box<str>,
}

#[derive(Clone, Debug)]
pub enum Step {
    /// One row by its key. A missing row is `NotFound`.
    /// `wheres` are empty as written; rules of `only` go there.
    Get {
        model: ModelId,
        key: Value,
        wheres: Vec<Cond>,
        lock: bool,
    },
    Find {
        model: ModelId,
        wheres: Vec<Cond>,
        order: Vec<Order>,
        limit: Option<Value>,
        lock: bool,
    },
    Count {
        model: ModelId,
        wheres: Vec<Cond>,
    },
    /// `each` is a list: one row for each item, all or none.
    Add {
        model: ModelId,
        values: Vec<(FieldId, Value)>,
        each: Option<Value>,
    },
    Change {
        model: ModelId,
        wheres: Vec<Cond>,
        set: Vec<(FieldId, Value)>,
    },
    /// Marks the rows when the model has a `deleted` field.
    Remove {
        model: ModelId,
        wheres: Vec<Cond>,
    },
    /// Stores the changed fields of a row; `Conflict` when its version is older.
    Save {
        model: ModelId,
        key: Value,
        /// As in `Get`.
        wheres: Vec<Cond>,
        set: Vec<(FieldId, Value)>,
        version: Option<Value>,
    },
    /// `set_many`: different values for many rows, all or none. `each` is the list
    /// of rows; `key` and the values of `set` are [`Value::Item`] of it.
    SetMany {
        model: ModelId,
        /// As in `Get`.
        wheres: Vec<Cond>,
        each: Value,
        key: Value,
        set: Vec<(FieldId, Value)>,
    },
    Check {
        test: Test,
        error: Refusal,
    },
    /// Numbers for each group, for `group`.
    Group {
        model: ModelId,
        wheres: Vec<Cond>,
        by: Vec<FieldId>,
        sums: Vec<(Sum, Option<FieldId>)>,
        /// The place in `by`, or after it in `sums`, and whether it goes down.
        order: Vec<(u16, bool)>,
        limit: Option<Value>,
    },
    /// Takes free rows, changes them in the same step and gives them with the new
    /// values, in `order` of the OLD values. A row that another worker holds is
    /// skipped, never waited for. Only modules have this step.
    Take {
        model: ModelId,
        wheres: Vec<Cond>,
        order: Vec<Order>,
        limit: Value,
        set: Vec<(FieldId, Value)>,
    },
    /// Adds the row, or changes the one that has the same values in `on` (the key or
    /// a unique rule). An empty `set` changes nothing. Only modules have this step.
    Put {
        model: ModelId,
        values: Vec<(FieldId, Value)>,
        on: Vec<FieldId>,
        set: Vec<(FieldId, Value)>,
    },
    /// Rows after a cursor, and whether more follow.
    Page {
        model: ModelId,
        wheres: Vec<Cond>,
        order: Vec<Order>,
        size: Value,
        cursor: Value,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sum {
    Count,
    CountDistinct,
    Sum,
    Average,
    Least,
    Most,
}

/// What the function returns.
#[derive(Clone, Debug)]
pub enum Answer {
    Nothing,
    Value(Value),
    /// The row or the rows of a step, with these fields under these names.
    Rows {
        step: StepId,
        fields: Vec<(Box<str>, FieldId)>,
    },
    /// A page: `items`, `next`.
    Page {
        step: StepId,
        fields: Vec<(Box<str>, FieldId)>,
    },
    /// A page under other names than `items` and `next`: `page(into=TaskPage)`.
    NamedPage {
        step: StepId,
        fields: Vec<(Box<str>, FieldId)>,
        names: [Box<str>; 2],
    },
    /// One field of the rows of a step, without a name: the value of the row of a
    /// `get`, or the list of the values of a `find`. The parts of `load`.
    Column {
        step: StepId,
        field: FieldId,
    },
    /// Groups, in the names of the result class: first `by`, then `sums`.
    Groups {
        step: StepId,
        names: Vec<Box<str>>,
    },
    /// A result class made of values.
    Object(Vec<(Box<str>, Self)>),
    /// Result classes written out one by one: a list of a fixed length.
    List(Vec<Self>),
}
