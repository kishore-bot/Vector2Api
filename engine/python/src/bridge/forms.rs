//! Checked values of a request as cells of a module, without Python. The cells are
//! those that `vector2` would send after building the Python objects.

use typed_arena::Arena;
use v2_abi::{Cell, TooLong};
use v2_schema::{Data, Value, data_kind, micros, parse_duration};

/// How a checked value becomes a cell. Compiled at startup.
pub(crate) enum Form {
    /// The value itself.
    Plain,
    /// A UUID: Python writes it in lower case.
    Lower,
    /// `["time", microseconds since 1970]`
    Time,
    /// `["span", microseconds]`
    Duration,
    List(Box<Form>),
    /// The fields in order, with what stands for one that was left out.
    Object(Vec<(Form, Option<Stored>)>),
    /// One for each member of a union, with the JSON kind it reads.
    Union(Vec<(&'static str, Form)>),
}

/// A default, read once at startup.
pub(crate) enum Stored {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(Box<str>),
    /// A list without items, the usual default of a list in the query.
    Empty,
}

/// Where an argument stands in the request.
pub(crate) enum Place {
    Path(usize),
    Query(usize),
    Body,
    /// The `user_id` of the verified caller, never anything of the request.
    Caller,
}

/// One argument of a call.
pub(crate) struct Input {
    pub place: Place,
    pub form: Form,
    pub default: Option<Stored>,
}

/// What the cells of one call point to.
#[derive(Default)]
pub(crate) struct Keep<'a> {
    lists: Arena<Vec<Cell<'a>>>,
    texts: Arena<String>,
}

/// The check and the form come from one type, so only a value that is too long for
/// a cell can cause this.
pub(crate) struct Misfit;

impl From<TooLong> for Misfit {
    fn from(_: TooLong) -> Self {
        Self
    }
}

type Made<'a> = Result<Cell<'a>, Misfit>;

impl<'a> Keep<'a> {
    /// Keeps a text that is made for this call.
    pub fn text(&'a self, text: String) -> &'a str {
        self.texts.alloc(text)
    }

    pub fn list(&'a self, cells: Vec<Cell<'a>>) -> Made<'a> {
        let cells: &'a Vec<Cell<'a>> = self.lists.alloc(cells);
        Ok(Cell::list(cells)?)
    }

    /// A list of the request. Its tag keeps it apart from a time.
    fn tagged(&'a self, items: impl ExactSizeIterator<Item = Made<'a>>) -> Made<'a> {
        let mut cells = Vec::with_capacity(items.len() + 1);
        cells.push(Cell::text("list")?);
        for item in items {
            cells.push(item?);
        }
        self.list(cells)
    }
}

impl Stored {
    fn cell<'a>(&'a self, keep: &'a Keep<'a>) -> Made<'a> {
        Ok(match self {
            Self::Empty => return keep.tagged(std::iter::empty()),
            Self::Null => Cell::NULL,
            Self::Bool(flag) => Cell::bool(*flag),
            Self::Int(number) => Cell::int(*number),
            Self::Float(number) => Cell::float(*number),
            Self::Text(text) => Cell::text(text)?,
        })
    }
}

impl Input {
    pub fn cell<'a>(
        &'a self,
        path: &'a [Value],
        query: &'a [Data],
        body: Option<&'a Data>,
        user_id: Option<&'a str>,
        keep: &'a Keep<'a>,
    ) -> Made<'a> {
        let value = match self.place {
            // Without a verified caller no value is ever made up.
            Place::Caller => return Ok(Cell::text(user_id.ok_or(Misfit)?)?),
            Place::Path(at) => path.get(at).ok_or(Misfit)?,
            Place::Query(at) => match query.get(at).ok_or(Misfit)? {
                Data::Value(value) => value,
                data => return self.form.data(data, keep),
            },
            Place::Body => return self.form.data(body.ok_or(Misfit)?, keep),
        };
        match (value, &self.default) {
            (Value::Null, Some(default)) => default.cell(keep),
            (value, _) => self.form.value(value, keep),
        }
    }
}

impl Form {
    fn value<'a>(&'a self, value: &'a Value, keep: &'a Keep<'a>) -> Made<'a> {
        Ok(match (self, value) {
            (_, Value::Null) => Cell::NULL,
            (Self::Union(members), _) => {
                let kind = match value {
                    Value::Bool(_) => "bool",
                    Value::Text(_) => "text",
                    _ => "number",
                };
                return member(members, kind)?.value(value, keep);
            }
            (Self::Time, Value::Text(text)) => {
                let at = micros(text).ok_or(Misfit)?;
                return keep.list(vec![Cell::text("time")?, Cell::int(at)]);
            }
            (Self::Duration, Value::Text(text)) => {
                let micros = parse_duration(text).map_err(|_| Misfit)?;
                return keep.list(vec![Cell::text("span")?, Cell::int(micros)]);
            }
            (Self::Lower, Value::Text(text)) if text.bytes().any(|b| b.is_ascii_uppercase()) => {
                let text: &'a String = keep.texts.alloc(text.to_ascii_lowercase());
                Cell::text(text)?
            }
            (Self::Plain | Self::Lower, Value::Text(text)) => Cell::text(text)?,
            (Self::Plain, Value::Bool(flag)) => Cell::bool(*flag),
            (Self::Plain, Value::Int(number)) => Cell::int(*number),
            (Self::Plain, Value::Float(number)) => Cell::float(*number),
            _ => return Err(Misfit),
        })
    }

    fn data<'a>(&'a self, data: &'a Data, keep: &'a Keep<'a>) -> Made<'a> {
        match (data, self) {
            (Data::Value(Value::Null), _) => Ok(Cell::NULL),
            (_, Self::Union(members)) => member(members, data_kind(data))?.data(data, keep),
            (Data::Value(value), _) => self.value(value, keep),
            (Data::List(items), Self::List(form)) => {
                keep.tagged(items.iter().map(|item| form.data(item, keep)))
            }
            (Data::Object(values), Self::Object(fields)) if values.len() == fields.len() => {
                keep.tagged(values.iter().zip(fields).map(|(value, (form, default))| {
                    match (value, default) {
                        (Some(value), _) => form.data(value, keep),
                        (None, Some(default)) => default.cell(keep),
                        (None, None) => Err(Misfit),
                    }
                }))
            }
            _ => Err(Misfit),
        }
    }
}

fn member<'a>(members: &'a [(&'static str, Form)], kind: &str) -> Result<&'a Form, Misfit> {
    let found = members.iter().find(|(member, _)| *member == kind);
    found.map(|(_, form)| form).ok_or(Misfit)
}
