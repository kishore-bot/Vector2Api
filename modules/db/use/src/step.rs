//! The steps of a function.

use crate::expr::{Arg, Assign, Cond, Expr, Order, Sign};
use crate::table::Col;

#[derive(Clone, Debug)]
pub(crate) enum Action {
    Get(Expr),
    Find,
    Count,
    Add,
    Change,
    Remove,
    Page { size: Expr, cursor: Expr },
    Take(Expr),
    Put(Vec<Col>),
    Check { left: Expr, sign: Sign, right: Expr, code: &'static str, message: &'static str },
}

impl Action {
    pub(crate) fn word(&self) -> &'static str {
        match self {
            Self::Get(_) => "get",
            Self::Find => "find",
            Self::Count => "count",
            Self::Add => "add",
            Self::Change => "change",
            Self::Remove => "remove",
            Self::Page { .. } => "page",
            Self::Take(_) => "take",
            Self::Put(_) => "put",
            Self::Check { .. } => "check",
        }
    }
}

/// One step. A part that the step cannot use is refused when the module opens.
#[derive(Clone, Debug)]
pub struct Step {
    pub(crate) action: Action,
    pub(crate) table: &'static str,
    pub(crate) name: &'static str,
    pub(crate) conds: Vec<Cond>,
    pub(crate) sets: Vec<Assign>,
    pub(crate) updates: Vec<Assign>,
    pub(crate) order: Vec<Order>,
    pub(crate) limit: Option<Expr>,
    pub(crate) lock: bool,
    /// The list of rows of an `add` for many.
    pub(crate) each: Option<Arg>,
}

fn step(action: Action, table: &'static str) -> Step {
    Step {
        action,
        table,
        name: "",
        conds: Vec::new(),
        sets: Vec::new(),
        updates: Vec::new(),
        order: Vec::new(),
        limit: None,
        lock: false,
        each: None,
    }
}

/// The row with this key; a missing one is `E_NOT_FOUND`.
#[must_use]
pub fn get(table: &'static str, key: impl Into<Expr>) -> Step {
    step(Action::Get(key.into()), table)
}

/// The rows that fit.
#[must_use]
pub fn find(table: &'static str) -> Step {
    step(Action::Find, table)
}

/// How many rows fit.
#[must_use]
pub fn count(table: &'static str) -> Step {
    step(Action::Count, table)
}

/// A new row.
#[must_use]
pub fn add(table: &'static str) -> Step {
    step(Action::Add, table)
}

/// Changes every row that fits. Put the old state into the condition: a count of
/// 0 then says that another worker was first.
#[must_use]
pub fn change(table: &'static str) -> Step {
    step(Action::Change, table)
}

/// Removes every row that fits.
#[must_use]
pub fn remove(table: &'static str) -> Step {
    step(Action::Remove, table)
}

/// Rows after a cursor.
#[must_use]
pub fn page(table: &'static str, size: impl Into<Expr>, cursor: impl Into<Expr>) -> Step {
    step(Action::Page { size: size.into(), cursor: cursor.into() }, table)
}

/// Takes up to `limit` free rows and changes them in the same step. Rows that
/// another worker holds are skipped.
#[must_use]
pub fn take(table: &'static str, limit: impl Into<Expr>) -> Step {
    step(Action::Take(limit.into()), table)
}

/// Adds the row, or finds the one with the same values in `on` (the key or a
/// unique rule). The values of the new row and the changes of an old one are both
/// written with [`Step::set`] and [`Step::update`]; without an `update` a row
/// that is there stays as it is.
#[must_use]
pub fn put(table: &'static str, on: &[Col]) -> Step {
    step(Action::Put(on.to_vec()), table)
}

/// Refuses the call with this code and text unless the test holds.
#[must_use]
pub fn check(left: impl Into<Expr>, sign: Sign, right: impl Into<Expr>, code: &'static str, message: &'static str) -> Step {
    step(Action::Check { left: left.into(), sign, right: right.into(), code, message }, "")
}

impl Step {
    /// The name by which later steps ask for the result of this one.
    #[must_use]
    pub fn named(mut self, name: &'static str) -> Self {
        self.name = name;
        self
    }

    /// Only rows that fit this condition too.
    #[must_use]
    pub fn when(mut self, cond: Cond) -> Self {
        self.conds.push(cond);
        self
    }

    /// A value of a new row (`add`, `put`) or of a changed one (`change`, `take`).
    #[must_use]
    pub fn set(mut self, assign: Assign) -> Self {
        self.sets.push(assign);
        self
    }

    /// One new row for each row of `rows`, all in one statement: only for `add`.
    /// A value of the row is [`crate::item`]; other values are the same in all.
    #[must_use]
    pub fn each(mut self, rows: Arg) -> Self {
        self.each = Some(rows);
        self
    }

    /// A change of the row that a `put` found: `COUNT.set(COUNT.plus(1))`.
    #[must_use]
    pub fn update(mut self, assign: Assign) -> Self {
        self.updates.push(assign);
        self
    }

    /// The order of `find`, `page` and `take`.
    #[must_use]
    pub fn by(mut self, order: Order) -> Self {
        self.order.push(order);
        self
    }

    /// The most rows of a `find`.
    #[must_use]
    pub fn limit(mut self, limit: impl Into<Expr>) -> Self {
        self.limit = Some(limit.into());
        self
    }

    /// `get` and `find` lock their rows until the end of the transaction.
    #[must_use]
    pub fn lock(mut self) -> Self {
        self.lock = true;
        self
    }
}
