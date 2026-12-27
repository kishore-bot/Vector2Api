//! Whether a value fits the column it meets. The plan of the database module has
//! no kinds for arguments, so this is checked here, when the module opens.

use v2_db::datum::Datum;
use v2_db::model::Kind;
use v2_sdk::Error;

use crate::expr::{Expr, Node};
use crate::resolve::At;
use crate::table::Col;

/// How a value is used with a column.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Use {
    /// Compared with it.
    Compare,
    /// A list that may hold it.
    Among,
    /// Written into it.
    Write,
}

/// What a value holds. No kind: the empty value.
struct Of {
    kind: Option<Kind>,
    list: bool,
    optional: bool,
    /// Where it comes from, for the message.
    from: String,
}

fn one(kind: Kind, from: impl Into<String>) -> Of {
    Of { kind: Some(kind), list: false, optional: false, from: from.into() }
}

/// A whole number also fits a float column.
fn takes(column: Kind, value: Kind) -> bool {
    column == value || (column == Kind::Float && value == Kind::Int)
}

fn word(kind: Kind) -> String {
    format!("{kind:?}").to_lowercase()
}

impl At<'_> {
    fn of(&self, expr: &Expr) -> Result<Of, Error> {
        Ok(match &expr.0 {
            Node::Arg(arg) => Of {
                kind: Some(arg.kind),
                list: arg.list,
                optional: arg.optional,
                from: format!("the argument {}", arg.name),
            },
            Node::Const(datum) => {
                let kind = match datum {
                    Datum::Null => None,
                    Datum::Bool(_) => Some(Kind::Bool),
                    Datum::Int(_) => Some(Kind::Int),
                    Datum::Float(_) => Some(Kind::Float),
                    Datum::Time(_) => Some(Kind::Time),
                    _ => Some(Kind::Text),
                };
                Of { kind, list: false, optional: false, from: "a fixed value".into() }
            }
            Node::Stored(col) => one(col.kind, format!("the column {}", col.name)),
            Node::Item(place) => {
                let col = self.item_col(*place)?;
                Of { optional: col.nullable, ..one(col.kind, format!("item({place})")) }
            }
            Node::Row(step, col) => one(col.kind, format!("{} of the step {step}", col.name)),
            Node::Clock(plus) => {
                if let Some(plus) = plus {
                    self.number(plus, "the seconds of clock_plus")?;
                }
                one(Kind::Time, "the clock")
            }
            Node::Now => one(Kind::Time, "now()"),
            Node::Counted(_) => one(Kind::Int, "a count"),
            Node::WasNew(_) => one(Kind::Bool, "was_new"),
            Node::Math(_, left, right) => {
                let (left, right) = (self.of(left)?, self.of(right)?);
                let numbers = |kind| matches!(kind, Some(Kind::Int | Kind::Float | Kind::Decimal));
                if !numbers(left.kind) || !numbers(right.kind) || left.list || right.list {
                    return Err(self.fail(format!("plus and minus need numbers, not {} and {}", left.from, right.from)));
                }
                let optional = left.optional || right.optional;
                Of { optional, ..left }
            }
        })
    }

    /// Checks a value against the column `col` of the table of this step.
    pub(crate) fn fit(&self, col: Col, expr: &Expr, how: Use) -> Result<(), Error> {
        let table = self.table()?;
        let found = table.columns.iter().find(|column| column.col.name == col.name);
        let col = found.map_or(col, |column| column.col);
        let place = format!("{}.{}", table.name, col.name);
        let value = self.of(expr)?;
        if value.list != (how == Use::Among) {
            let want = if how == Use::Among { "a list argument" } else { "one value, not a list" };
            return Err(self.fail(format!("{place} needs {want}; {} is not that", value.from)));
        }
        if how == Use::Write && !col.nullable && (value.kind.is_none() || value.optional) {
            return Err(self.fail(format!(
                "{place} is never empty, but {} may be; make the column nullable or the value required",
                value.from
            )));
        }
        let Some(kind) = value.kind else { return Ok(()) };
        // A fixed text is also a date, a UUID or a decimal; a fixed number a decimal.
        let fixed = matches!(&expr.0, Node::Const(_))
            && match kind {
                Kind::Text => matches!(col.kind, Kind::Date | Kind::Uuid | Kind::Decimal),
                Kind::Int => col.kind == Kind::Decimal,
                _ => false,
            };
        if takes(col.kind, kind) || fixed {
            Ok(())
        } else {
            Err(self.fail(format!("{place} is {}, but {} is {}", word(col.kind), value.from, word(kind))))
        }
    }

    /// A limit, a page size or seconds: one whole number that is always there.
    pub(crate) fn number(&self, expr: &Expr, what: &str) -> Result<(), Error> {
        let value = self.of(expr)?;
        if value.kind == Some(Kind::Int) && !value.list && !value.optional {
            Ok(())
        } else {
            Err(self.fail(format!("{what} must be a whole number that is never empty, not {}", value.from)))
        }
    }

    /// The cursor of a page: a text, or empty for the first page.
    pub(crate) fn cursor(&self, expr: &Expr) -> Result<(), Error> {
        let value = self.of(expr)?;
        if matches!(value.kind, None | Some(Kind::Text)) && !value.list {
            Ok(())
        } else {
            Err(self.fail(format!("the cursor of a page is a text, not {}", value.from)))
        }
    }

    /// Both sides of a `check` compare.
    pub(crate) fn same(&self, left: &Expr, right: &Expr) -> Result<(), Error> {
        let (left, right) = (self.of(left)?, self.of(right)?);
        let fits = match (left.kind, right.kind) {
            (Some(a), Some(b)) => takes(a, b) || takes(b, a),
            _ => true,
        };
        if fits && !left.list && !right.list {
            Ok(())
        } else {
            Err(self.fail(format!("check cannot compare {} with {}", left.from, right.from)))
        }
    }
}
