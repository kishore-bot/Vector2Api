//! Owned values. A module builds its answers from these. A call that has to wait
//! copies its arguments into them, because the engine's cells are only borrowed
//! until the call returns.

use v2_abi::{Cell, Value};

/// One owned value. The same kinds as a [`Cell`].
#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    Bytes(Vec<u8>),
    /// Items in order. A typed value is its fields in the order of declaration.
    List(Vec<Val>),
}

/// One value seen from outside, so that owned values and the cells of a call are
/// copied into a block by the same code.
pub(crate) enum View<'a, N> {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(&'a str),
    Bytes(&'a [u8]),
    List(&'a [N]),
}

pub(crate) trait Node: Sized {
    fn view(&self) -> View<'_, Self>;
}

impl Node for Val {
    fn view(&self) -> View<'_, Self> {
        match self {
            Self::Null => View::Null,
            Self::Bool(value) => View::Bool(*value),
            Self::Int(value) => View::Int(*value),
            Self::Float(value) => View::Float(*value),
            Self::Text(text) => View::Text(text),
            Self::Bytes(bytes) => View::Bytes(bytes),
            Self::List(items) => View::List(items),
        }
    }
}

impl<'c> Node for Cell<'c> {
    fn view(&self) -> View<'_, Self> {
        match self.get() {
            Value::Null => View::Null,
            Value::Bool(value) => View::Bool(value),
            Value::Int(value) => View::Int(value),
            Value::Float(value) => View::Float(value),
            Value::Text(text) => View::Text(text),
            Value::Bytes(bytes) => View::Bytes(bytes),
            Value::List(items) => View::List(items),
        }
    }
}

impl Val {
    /// A list of items.
    pub fn list(items: impl IntoIterator<Item = Val>) -> Self {
        Self::List(items.into_iter().collect())
    }

    /// Copies a borrowed cell, and all cells inside it.
    pub(crate) fn from_cell(cell: &Cell<'_>) -> Self {
        Self::from_value(cell.get())
    }

    pub(crate) fn from_value(value: Value<'_>) -> Self {
        match value {
            Value::Null => Self::Null,
            Value::Bool(value) => Self::Bool(value),
            Value::Int(value) => Self::Int(value),
            Value::Float(value) => Self::Float(value),
            Value::Text(text) => Self::Text(text.to_owned()),
            Value::Bytes(bytes) => Self::Bytes(bytes.to_vec()),
            Value::List(items) => Self::List(items.iter().map(Self::from_cell).collect()),
        }
    }
}

impl From<bool> for Val {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<i64> for Val {
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}

impl From<f64> for Val {
    fn from(value: f64) -> Self {
        Self::Float(value)
    }
}

impl From<&str> for Val {
    fn from(value: &str) -> Self {
        Self::Text(value.to_owned())
    }
}

impl From<String> for Val {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}

impl From<Vec<u8>> for Val {
    fn from(value: Vec<u8>) -> Self {
        Self::Bytes(value)
    }
}
