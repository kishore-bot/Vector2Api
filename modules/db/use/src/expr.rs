//! The words inside a step: arguments, values, conditions, changes and order.

use v2_db::datum::Datum;
use v2_db::model::Kind;
pub use v2_db::plan::Sign;
use v2_db::plan::Math;

use crate::param::Time;
use crate::table::Col;

/// An argument of a function: a constant with a name and a kind.
#[derive(Clone, Copy, Debug)]
pub struct Arg {
    pub(crate) name: &'static str,
    pub(crate) kind: Kind,
    pub(crate) list: bool,
    pub(crate) optional: bool,
    /// The places of one row, for a list of rows; empty for every other value.
    pub(crate) row: &'static [Col],
}

macro_rules! arg_kinds {
    ($($make:ident => $kind:ident),* $(,)?) => {
        impl Arg {
            $(#[must_use] pub const fn $make(name: &'static str) -> Self {
                Self { name, kind: Kind::$kind, list: false, optional: false, row: &[] }
            })*
        }
    };
}

arg_kinds! {
    bool => Bool, int => Int, float => Float, text => Text, date => Date, time => Time,
    uuid => Uuid, decimal => Decimal,
}

impl Arg {
    /// An argument of the kind of a column.
    #[must_use]
    pub const fn of(name: &'static str, col: Col) -> Self {
        Self { name, kind: col.kind, list: false, optional: false, row: &[] }
    }

    /// A list of values of this kind, for [`Col::among`].
    #[must_use]
    pub const fn list(mut self) -> Self {
        self.list = true;
        self
    }

    /// The call may give the empty value.
    #[must_use]
    pub const fn optional(mut self) -> Self {
        self.optional = true;
        self
    }
}

/// A value of a step.
#[derive(Clone, Debug)]
pub struct Expr(pub(crate) Node);

#[derive(Clone, Debug)]
pub(crate) enum Node {
    Arg(Arg),
    Const(Datum),
    Stored(Col),
    Clock(Option<Box<Expr>>),
    Now,
    Row(&'static str, Col),
    Counted(&'static str),
    WasNew(&'static str),
    Math(Math, Box<Expr>, Box<Expr>),
    /// A place of the row that `each` is at.
    Item(u16),
}

/// The clock of the DATABASE. Leases use it, because machines may differ.
#[must_use]
pub fn clock() -> Expr {
    Expr(Node::Clock(None))
}

/// The clock of the database plus seconds (may be negative).
#[must_use]
pub fn clock_plus(seconds: impl Into<Expr>) -> Expr {
    Expr(Node::Clock(Some(Box::new(seconds.into()))))
}

/// The time of the call, the same in every step.
#[must_use]
pub fn now() -> Expr {
    Expr(Node::Now)
}

/// The empty value.
#[must_use]
pub fn none() -> Expr {
    Expr(Node::Const(Datum::Null))
}

/// A column of the row that the step with this name gave.
#[must_use]
pub fn row(step: &'static str, col: Col) -> Expr {
    Expr(Node::Row(step, col))
}

/// How many rows the step with this name counted or changed.
#[must_use]
pub fn counted(step: &'static str) -> Expr {
    Expr(Node::Counted(step))
}

/// Whether the `put` with this name added its row.
#[must_use]
pub fn was_new(step: &'static str) -> Expr {
    Expr(Node::WasNew(step))
}

impl From<Arg> for Expr {
    fn from(arg: Arg) -> Self {
        Self(Node::Arg(arg))
    }
}

/// The stored value of a column of the row that is changed.
impl From<Col> for Expr {
    fn from(col: Col) -> Self {
        Self(Node::Stored(col))
    }
}

impl From<i64> for Expr {
    fn from(value: i64) -> Self {
        Self(Node::Const(Datum::Int(value)))
    }
}

impl From<bool> for Expr {
    fn from(value: bool) -> Self {
        Self(Node::Const(Datum::Bool(value)))
    }
}

impl From<&str> for Expr {
    fn from(value: &str) -> Self {
        Self(Node::Const(Datum::Text(value.into())))
    }
}

impl From<Time> for Expr {
    fn from(value: Time) -> Self {
        Self(Node::Const(Datum::Time(value.0)))
    }
}

/// A condition of a step.
#[derive(Clone, Debug)]
pub struct Cond(pub(crate) Rule);

#[derive(Clone, Debug)]
pub(crate) enum Rule {
    Compare(Col, Sign, Expr),
    Among(Col, Expr),
    Contains(Col, Expr),
    StartsWith(Col, Expr),
    All(Vec<Cond>),
    Any(Vec<Cond>),
    Not(Box<Cond>),
    Given(Expr, Box<Cond>),
}

/// At least one of the conditions.
#[must_use]
pub fn any(conds: impl IntoIterator<Item = Cond>) -> Cond {
    Cond(Rule::Any(conds.into_iter().collect()))
}

/// Every one of the conditions.
#[must_use]
pub fn all(conds: impl IntoIterator<Item = Cond>) -> Cond {
    Cond(Rule::All(conds.into_iter().collect()))
}

/// The opposite.
#[must_use]
pub fn not(cond: Cond) -> Cond {
    Cond(Rule::Not(Box::new(cond)))
}

/// The condition is left out when the argument is empty.
#[must_use]
pub fn given(arg: Arg, cond: Cond) -> Cond {
    Cond(Rule::Given(arg.into(), Box::new(cond)))
}

/// A new value of a column.
#[derive(Clone, Debug)]
pub struct Assign(pub(crate) Col, pub(crate) Expr);

/// One part of an order.
#[derive(Clone, Copy, Debug)]
pub struct Order(pub(crate) Col, pub(crate) bool);

macro_rules! compare {
    ($($word:ident => $sign:ident),* $(,)?) => {
        impl Col {
            $(#[must_use] pub fn $word(self, value: impl Into<Expr>) -> Cond {
                Cond(Rule::Compare(self, Sign::$sign, value.into()))
            })*
        }
    };
}

compare! {
    eq => Equal, ne => NotEqual, lt => Less, le => LessEqual,
    gt => Greater, ge => GreaterEqual,
}

impl Col {
    /// The column is empty.
    #[must_use]
    pub fn is_none(self) -> Cond {
        self.eq(none())
    }

    /// The value is one of a list argument.
    #[must_use]
    pub fn among(self, values: Arg) -> Cond {
        Cond(Rule::Among(self, values.into()))
    }

    #[must_use]
    pub fn contains(self, value: impl Into<Expr>) -> Cond {
        Cond(Rule::Contains(self, value.into()))
    }

    #[must_use]
    pub fn starts_with(self, value: impl Into<Expr>) -> Cond {
        Cond(Rule::StartsWith(self, value.into()))
    }

    /// Writes this value into the column.
    #[must_use]
    pub fn set(self, value: impl Into<Expr>) -> Assign {
        Assign(self, value.into())
    }

    /// The stored value plus another: counters.
    #[must_use]
    pub fn plus(self, value: impl Into<Expr>) -> Expr {
        Expr(Node::Math(Math::Add, Box::new(self.into()), Box::new(value.into())))
    }

    #[must_use]
    pub fn minus(self, value: impl Into<Expr>) -> Expr {
        Expr(Node::Math(Math::Sub, Box::new(self.into()), Box::new(value.into())))
    }

    /// Smallest first.
    #[must_use]
    pub const fn asc(self) -> Order {
        Order(self, false)
    }

    /// Largest first.
    #[must_use]
    pub const fn desc(self) -> Order {
        Order(self, true)
    }
}
