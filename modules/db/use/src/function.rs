//! A function of a module: its arguments, its steps and what it gives.

use crate::expr::{Arg, Expr};
use crate::step::Step;
use crate::table::Col;

/// The name of a function. Keep it in a constant, so a wrong name does not compile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fun(pub &'static str);

#[derive(Clone, Debug)]
pub(crate) enum Gives {
    Nothing,
    Rows(Vec<Col>),
    Count,
    Value(Expr),
}

/// One function. It runs as one `@db` function does: its steps in order, all in
/// one transaction.
#[derive(Clone, Debug)]
pub struct Function {
    pub(crate) fun: Fun,
    pub(crate) args: Vec<Arg>,
    pub(crate) steps: Vec<Step>,
    pub(crate) gives: Gives,
}

impl Function {
    /// The values of a call come in the order of `args`.
    #[must_use]
    pub fn new(fun: Fun, args: &[Arg]) -> Self {
        Self { fun, args: args.to_vec(), steps: Vec::new(), gives: Gives::Nothing }
    }

    /// Adds a step.
    #[must_use]
    pub fn then(mut self, step: Step) -> Self {
        self.steps.push(step);
        self
    }

    /// Gives these columns of the last step: one row for `get`, `add` and `put`
    /// (with whether it is new), rows for `find`, `take` and `page`.
    #[must_use]
    pub fn gives(mut self, cols: &[Col]) -> Self {
        self.gives = Gives::Rows(cols.to_vec());
        self
    }

    /// Gives how many rows the last step counted or changed.
    #[must_use]
    pub fn gives_count(mut self) -> Self {
        self.gives = Gives::Count;
        self
    }

    /// Gives one value, such as a column of the row of an earlier step.
    #[must_use]
    pub fn gives_value(mut self, value: impl Into<Expr>) -> Self {
        self.gives = Gives::Value(value.into());
        self
    }
}
