//! Typed reading of the arguments of a call. The engine passes one list cell, and
//! each item of it is one argument. A wrong type is refused with the index.

#[cfg(feature = "async")]
use v2_abi::TooLong;
use v2_abi::{Cell, Value};

#[cfg(feature = "async")]
use crate::arena::Arena;
use crate::error::Error;
use crate::value::Val;

/// The arguments of a call. Cheap to copy: it only borrows the cells.
#[derive(Clone, Copy, Debug)]
pub struct Args<'a> {
    items: &'a [Cell<'a>],
}

impl<'a> Args<'a> {
    /// Reads the one list cell that holds the arguments.
    pub(crate) fn from_cell(cell: &'a Cell<'a>) -> Result<Self, Error> {
        match cell.get() {
            Value::List(items) => Ok(Self { items }),
            _ => Err(Error::refused("bad_arguments", "the arguments must be one list")),
        }
    }

    /// The items of a list, such as a block of a flow.
    #[cfg(feature = "async")]
    pub(crate) fn of(items: &'a [Cell<'a>]) -> Self {
        Self { items }
    }

    /// Reads the list cell at `cell`.
    ///
    /// # Safety
    /// `cell` points to a cell that lives until the end of the call.
    pub(crate) unsafe fn from_ptr(cell: *const Cell<'a>) -> Result<Self, Error> {
        // SAFETY: promised by the caller.
        Self::from_cell(unsafe { &*cell })
    }

    /// How many arguments there are.
    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Text at `index`.
    pub fn text(&self, index: usize) -> Result<&'a str, Error> {
        match self.cell(index)? {
            Value::Text(text) => Ok(text),
            _ => Err(wrong(index, "text")),
        }
    }

    /// A whole number at `index`.
    pub fn int(&self, index: usize) -> Result<i64, Error> {
        match self.cell(index)? {
            Value::Int(number) => Ok(number),
            _ => Err(wrong(index, "a whole number")),
        }
    }

    /// A number at `index`. A whole number is accepted too.
    pub fn float(&self, index: usize) -> Result<f64, Error> {
        match self.cell(index)? {
            Value::Float(number) => Ok(number),
            Value::Int(number) => Ok(number as f64),
            _ => Err(wrong(index, "a number")),
        }
    }

    /// `true` or `false` at `index`.
    pub fn bool(&self, index: usize) -> Result<bool, Error> {
        match self.cell(index)? {
            Value::Bool(flag) => Ok(flag),
            _ => Err(wrong(index, "true or false")),
        }
    }

    /// Bytes at `index`, borrowed from the call.
    pub fn bytes(&self, index: usize) -> Result<&'a [u8], Error> {
        match self.cell(index)? {
            Value::Bytes(bytes) => Ok(bytes),
            _ => Err(wrong(index, "bytes")),
        }
    }

    /// A list at `index`, read with the same typed helpers.
    pub fn list(&self, index: usize) -> Result<Args<'a>, Error> {
        match self.cell(index)? {
            Value::List(items) => Ok(Args { items }),
            _ => Err(wrong(index, "a list")),
        }
    }

    /// Whether the argument at `index` is null, or missing.
    #[must_use]
    pub fn is_null(&self, index: usize) -> bool {
        self.items.get(index).is_none_or(|cell| matches!(cell.get(), Value::Null))
    }

    /// All arguments in one block of their own, for a call that has to wait.
    #[cfg(feature = "async")]
    pub(crate) fn keep(&self) -> Result<Arena, TooLong> {
        Arena::new(&Cell::list(self.items)?)
    }

    /// A copy of all arguments.
    #[must_use]
    pub fn to_val(&self) -> Val {
        Val::List(self.items.iter().map(Val::from_cell).collect())
    }

    /// The value of the pair with this key, in a list of `[key, value]` pairs. This
    /// is the shape of the settings. `None` when there is no such key.
    #[must_use]
    pub fn pair(&self, key: &str) -> Option<Value<'a>> {
        self.items.iter().find_map(|item| match item.get() {
            Value::List(pair) if pair.len() == 2 => match pair[0].get() {
                Value::Text(name) if name == key => Some(pair[1].get()),
                _ => None,
            },
            _ => None,
        })
    }

    /// The entries of a module kind: the `entries` pair, a list of
    /// `[name, pairs]`. An entry named `""` is the section itself. Empty when there
    /// is no `entries` pair.
    pub fn entries(&self) -> Result<Vec<(&'a str, Args<'a>)>, Error> {
        let list = match self.pair("entries") {
            None => return Ok(Vec::new()),
            Some(Value::List(list)) => list,
            Some(_) => return Err(Error::refused("bad_settings", "the entries must be a list")),
        };
        let mut entries = Vec::with_capacity(list.len());
        for entry in list {
            let Value::List(pair) = entry.get() else {
                return Err(Error::refused("bad_settings", "an entry must be a [name, pairs] list"));
            };
            let (Some(name), Some(inner)) = (pair.first(), pair.get(1)) else {
                return Err(Error::refused("bad_settings", "an entry must be a [name, pairs] list"));
            };
            let (Value::Text(name), Value::List(inner)) = (name.get(), inner.get()) else {
                return Err(Error::refused("bad_settings", "an entry must be a [name, pairs] list"));
            };
            entries.push((name, Args { items: inner }));
        }
        Ok(entries)
    }

    /// The folder of the app, absolute. Relative paths in the settings start here.
    ///
    /// # Errors
    /// The engine did not send it.
    pub fn folder(&self) -> Result<&'a str, Error> {
        self.setting("folder")
    }

    /// The flavor that runs: `dev`, `uat` or `release`.
    ///
    /// # Errors
    /// The engine did not send it.
    pub fn flavor(&self) -> Result<&'a str, Error> {
        self.setting("flavor")
    }

    fn setting(&self, key: &str) -> Result<&'a str, Error> {
        match self.pair(key) {
            Some(Value::Text(text)) => Ok(text),
            _ => Err(Error::refused("bad_settings", format!("the engine did not send the {key}. Update vector2api"))),
        }
    }

    fn cell(&self, index: usize) -> Result<Value<'a>, Error> {
        self.items
            .get(index)
            .map(Cell::get)
            .ok_or_else(|| Error::refused("bad_arguments", format!("argument {index} is missing")))
    }
}

fn wrong(index: usize, expected: &str) -> Error {
    Error::refused("bad_arguments", format!("argument {index} must be {expected}"))
}
