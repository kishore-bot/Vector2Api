//! The answer of a call, read from its cells.

use std::sync::Arc;

use v2_sdk::{Error, Val};

use crate::param::FromCell;
use crate::table::Col;

/// What a function gives back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shape {
    Nothing,
    Count,
    Value,
    One,
    Many,
    Page,
    Put,
}

/// One row, with the columns that `gives` named.
#[derive(Clone, Debug)]
pub struct Row {
    columns: Arc<[&'static str]>,
    cells: Vec<Val>,
}

impl Row {
    /// The value of a column: `row.get::<String>(NAME)?`.
    ///
    /// # Errors
    /// The function does not give the column, or it holds another type. An empty
    /// value needs `Option<T>`.
    pub fn get<T: FromCell>(&self, col: Col) -> Result<T, Error> {
        let place = self.columns.iter().position(|name| *name == col.name);
        let cell = place.and_then(|place| self.cells.get(place));
        let cell = cell.ok_or_else(|| broken(format!("the function does not give {}; add it to .gives", col.name)))?;
        T::from_cell(cell).ok_or_else(|| broken(format!("the column {} holds another type", col.name)))
    }
}

/// The answer of [`crate::Store::run`].
#[derive(Debug)]
pub struct Answer {
    shape: Shape,
    columns: Arc<[&'static str]>,
    value: Val,
}

fn broken(message: String) -> Error {
    Error::failed("bad_answer", message)
}

fn row_of(columns: &Arc<[&'static str]>, value: Val) -> Result<Row, Error> {
    match value {
        Val::List(cells) if cells.len() == columns.len() => Ok(Row { columns: Arc::clone(columns), cells }),
        _ => Err(broken("the database module gave no row".into())),
    }
}

fn rows_of(columns: &Arc<[&'static str]>, value: Val) -> Result<Vec<Row>, Error> {
    match value {
        Val::List(items) => items.into_iter().map(|item| row_of(columns, item)).collect(),
        _ => Err(broken("the database module gave no rows".into())),
    }
}

impl Answer {
    pub(crate) fn new(shape: Shape, columns: Arc<[&'static str]>, value: Val) -> Self {
        Self { shape, columns, value }
    }

    fn expect(&self, shape: Shape, how: &str) -> Result<(), Error> {
        if self.shape == shape {
            Ok(())
        } else {
            Err(broken(format!("this function does not give {how}; see its .gives")))
        }
    }

    /// The number of `gives_count`.
    ///
    /// # Errors
    /// The function gives something else.
    pub fn count(self) -> Result<i64, Error> {
        self.expect(Shape::Count, "a count")?;
        i64::from_cell(&self.value).ok_or_else(|| broken("the count is no number".into()))
    }

    /// The value of `gives_value`.
    ///
    /// # Errors
    /// The function gives something else, or another type.
    pub fn value<T: FromCell>(self) -> Result<T, Error> {
        self.expect(Shape::Value, "one value")?;
        T::from_cell(&self.value).ok_or_else(|| broken("the value has another type".into()))
    }

    /// The row of a `get` or an `add`.
    ///
    /// # Errors
    /// The function gives something else.
    pub fn row(self) -> Result<Row, Error> {
        self.expect(Shape::One, "one row")?;
        row_of(&self.columns, self.value)
    }

    /// The rows of a `find` or a `take`.
    ///
    /// # Errors
    /// The function gives something else.
    pub fn rows(self) -> Result<Vec<Row>, Error> {
        self.expect(Shape::Many, "rows")?;
        rows_of(&self.columns, self.value)
    }

    /// The row of a `put`, and whether it is new.
    ///
    /// # Errors
    /// The function gives something else.
    pub fn put(self) -> Result<(Row, bool), Error> {
        self.expect(Shape::Put, "the row of a put")?;
        let [row, new] = pair(self.value)?;
        let new = bool::from_cell(&new).ok_or_else(|| broken("the database module did not say if it is new".into()))?;
        Ok((row_of(&self.columns, row)?, new))
    }

    /// The rows of a `page` and the cursor of the next one.
    ///
    /// # Errors
    /// The function gives something else.
    pub fn page(self) -> Result<(Vec<Row>, Option<String>), Error> {
        self.expect(Shape::Page, "a page")?;
        let [items, next] = pair(self.value)?;
        let next = Option::<String>::from_cell(&next).ok_or_else(|| broken("the cursor is no text".into()))?;
        Ok((rows_of(&self.columns, items)?, next))
    }
}

fn pair(value: Val) -> Result<[Val; 2], Error> {
    match value {
        Val::List(items) => items.try_into().map_err(|_| broken("the answer has another form".into())),
        _ => Err(broken("the answer has another form".into())),
    }
}
