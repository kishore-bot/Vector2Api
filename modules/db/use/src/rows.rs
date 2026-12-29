//! Many new rows in one statement: `add(TABLE).each(ROWS).set(COL.set(item(0)))`,
//! where `ROWS` is a list of rows and `item(n)` is the place `n` of each row.

use v2_db::datum::Datum;
use v2_db::model::Kind;
use v2_db::plan::Value;
use v2_sdk::Error;

use crate::expr::{Arg, Expr, Node};
use crate::resolve::At;
use crate::step::Step;
use crate::table::Col;

impl Arg {
    /// A list of rows for `add(...).each(...)`. Each row is a list with one value
    /// for each column here, in this order; only their kinds and whether they may
    /// be empty count.
    #[must_use]
    pub const fn rows(name: &'static str, row: &'static [Col]) -> Self {
        Self { name, kind: Kind::Text, list: true, optional: false, row }
    }
}

/// The place `place` of the row that `each` is at.
#[must_use]
pub fn item(place: u16) -> Expr {
    Expr(Node::Item(place))
}

/// Whether one value of this kind may hold this.
pub(crate) fn holds(kind: Kind, value: &Datum) -> bool {
    matches!(
        (kind, value),
        (Kind::Bool, Datum::Bool(_))
            | (Kind::Int, Datum::Int(_))
            | (Kind::Float, Datum::Float(_) | Datum::Int(_))
            | (Kind::Time, Datum::Time(_))
            | (Kind::Bytes, Datum::Bytes(_))
            | (Kind::Text | Kind::Date | Kind::Uuid | Kind::Decimal, Datum::Text(_))
    )
}

/// Whether the value of a call is a list of rows of this form.
pub(crate) fn holds_rows(row: &[Col], value: &Datum) -> bool {
    let cell = |(col, cell): (&Col, &Datum)| match cell {
        Datum::Null => col.nullable,
        other => holds(col.kind, other),
    };
    let one = |item: &Datum| match item {
        Datum::List(cells) => cells.len() == row.len() && row.iter().zip(cells.iter()).all(cell),
        _ => false,
    };
    matches!(value, Datum::List(items) if items.iter().all(one))
}

impl At<'_> {
    /// The column that says what `item(place)` holds in this step.
    pub(crate) fn item_col(&self, place: u16) -> Result<Col, Error> {
        let each = self.function.steps.get(self.step).and_then(|step| step.each);
        let each = each.ok_or_else(|| self.fail("item(...) works only in add(...).each(...)"))?;
        each.row.get(usize::from(place)).copied().ok_or_else(|| {
            self.fail(format!("the rows {} have {} places, so there is no item({place})", each.name, each.row.len()))
        })
    }

    /// The list of `each`, after the checks that only it needs.
    pub(crate) fn each_of(&self, said: &Step) -> Result<Option<Value>, Error> {
        let Some(each) = said.each else { return Ok(None) };
        if each.row.is_empty() {
            return Err(self.fail(format!("each needs rows; make {} with Arg::rows", each.name)));
        }
        if said.sets.iter().any(|set| matches!(set.1.0, Node::Clock(_))) {
            return Err(self.fail(
                "add(...).each(...) cannot write clock(). Read the clock of the database first and give it as a value",
            ));
        }
        let place = self.function.args.iter().position(|one| one.name == each.name);
        let place = place.ok_or_else(|| {
            self.fail(format!("the rows {} are not in the list of Function::new", each.name))
        })?;
        let arg = crate::schema::number(place, each.name)?;
        Ok(Some(Value::Arg { arg, path: Vec::new() }))
    }
}
