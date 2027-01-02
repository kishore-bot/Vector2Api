//! The compiled form of one plan variant: trips of statements, the slots they
//! read, and the reply. Built once at startup. A request only fills the slots,
//! runs the trips and writes the reply.

use crate::model::Kind;
use std::ops::Range;
use std::sync::Arc;

use crate::datum::Datum;
use crate::op::{Op, Slot};
use crate::failure::Failure;
use crate::json;
use crate::seal::Column;
use crate::shape::Shape;
use crate::model::FieldId;
use crate::plan::{CallerPart, Math, Refusal, Sign};

/// The most statements one plan variant may have.
pub const MAX_OPS: usize = 512;
/// The most slots one plan variant may fill.
pub const MAX_SLOTS: usize = 4_096;
/// A read without a limit returns at most this many rows.
pub const DEFAULT_ROWS: i64 = 1_000;

/// The cursor argument of a page: its values are read back by these kinds, the key last.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CursorSpec {
    pub arg: u16,
    /// Where the text is inside the argument: empty when the argument is it.
    pub path: Box<[u16]>,
    pub kinds: Vec<Kind>,
    /// Set: the cursor is sealed.
    pub sealed: Option<Arc<Hidden>>,
}

/// A page that sorts by a field which its answer leaves out. Its cursor holds the
/// value of that field, so it is sealed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hidden {
    /// The first such field, for the message of the startup.
    pub field: Box<str>,
    /// The function, its table, its order and its cursor argument.
    pub page: Box<[u8]>,
    /// The model has a tenant, which is bound in too.
    pub tenant: bool,
    /// Set: the answer of the function has the field, and this class, which a
    /// route promises, leaves it out. A guess: without a key the cursor is plain
    /// and the start warns.
    pub route: Option<Box<str>>,
}

/// One variant of a plan: the trips to run, in order.
#[derive(Clone, Debug, PartialEq)]
pub struct Program {
    /// Unit and method, for messages and the log.
    pub name: Box<str>,
    /// Every statement, in the order of the trips.
    pub ops: Vec<Op>,
    pub trips: Vec<Trip>,
    /// How many slots a run fills.
    pub slots: usize,
    /// Needs a write transaction: a write or a lock is in it.
    pub writes: bool,
    /// Needs the tenant of the request. Without one the call is refused.
    pub tenant: bool,
    /// One read and nothing else: it runs without a transaction.
    pub single: bool,
    /// The cursor arguments of the pages.
    pub cursors: Vec<CursorSpec>,
    pub reply: Reply,
}

/// Statements that run together. Fills come first, then the statements, then the
/// expectations of their rows, then the gates of `check`.
#[derive(Clone, Debug, PartialEq)]
pub struct Trip {
    pub fills: Vec<(Slot, Source)>,
    /// Indices into [`Program::ops`].
    pub ops: Range<usize>,
    pub expects: Vec<Expect>,
    pub gates: Vec<(Gate, Refusal)>,
    /// Checked after the fills, before any statement of the trip runs.
    pub checks: Vec<Check>,
    /// The checks of the reads that were joined to the trip, each with the place of its
    /// first statement in [`Program::ops`]. When one fails, only the statements before
    /// that place run, and what is expected of them is told first.
    pub late: Vec<(usize, Vec<Check>)>,
}

/// A value that is checked after its trip fills it. A failed check is answered
/// before the statements of the trip run, so no write can follow a bad value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check {
    /// The value has the form of a field of this kind. An empty value always passes.
    Kind(Slot, Kind),
    /// No duration where a whole number stands, and no number where a duration
    /// stands, also in a list: it would be read as microseconds. Only in a
    /// catalog that has a duration field.
    Unmixed(Slot, Kind),
    /// A bytes value, or each one of a list, is at most this long.
    Bytes(Slot, u32),
    /// A search text within the limits of [`crate::search`]. An empty value passes.
    Search(Slot),
    /// The keys of `set_many`: a list of at most `max`, none empty and none twice.
    /// With `uuid`, the spelling of a key does not count.
    Keys { slot: Slot, max: usize, uuid: bool },
    /// A whole number from `low` to `high`, for a limit or a page size. `what` names it.
    Range {
        slot: Slot,
        low: i64,
        high: i64,
        what: &'static str,
    },
}

/// Where the value of a slot comes from.
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Const(Datum),
    /// A slot that an earlier fill filled.
    Slot(Slot),
    /// The value in `of`, sealed for the row whose key is in `key`. With `many`,
    /// both are lists.
    Seal {
        of: Box<Self>,
        key: Box<Self>,
        column: Arc<Column>,
        many: bool,
    },
    /// A stored sealed value that a later step reads.
    Open {
        of: Box<Self>,
        key: Box<Self>,
        column: Arc<Column>,
    },
    /// The keyed hash that is stored beside a sealed value.
    Blind {
        of: Box<Self>,
        column: Arc<Column>,
        many: bool,
    },
    /// The sort key of a `Sorted()` text, for the hidden column. With `many`,
    /// the value is a list.
    SortKey {
        of: Box<Self>,
        many: bool,
    },
    /// The hashes of one value with every key, for `==`.
    BlindAll {
        of: Box<Self>,
        column: Arc<Column>,
    },
    /// An argument, then the fields of it by their places. A missing value is
    /// None.
    Arg {
        arg: u16,
        path: Box<[u16]>,
    },
    Now,
    Tenant,
    /// A value of the caller, for the rules of `only`.
    Caller(CallerPart),
    /// The user of the request for the audit log, or None.
    Actor,
    /// The value of a column in the first row that a statement gave.
    Prior {
        op: usize,
        column: u16,
        /// The value is a duration, kept as a whole number of microseconds.
        span: bool,
    },
    /// The values of a column in every row that a statement gave, as a list.
    Priors {
        op: usize,
        column: u16,
    },
    Math {
        op: Math,
        left: Box<Self>,
        right: Box<Self>,
    },
    /// How many rows a statement changed.
    Changed {
        op: usize,
    },
    /// The field at `path` of each item of a list: a column for a bulk write.
    Items {
        of: Box<Self>,
        path: Box<[u16]>,
    },
    /// The list in `of` without its None values, for `in_`.
    NoNulls {
        of: Box<Self>,
    },
    /// The same value as many times as the list in `like` is long.
    Repeat {
        of: Box<Self>,
        like: Slot,
    },
    /// The UUID keys of one add ([`crate::new_key`]). `step` is the add, so that
    /// two adds never share a key. `given` holds what the code wrote; `like` is
    /// the list of the rows of an add with `each=`.
    NewKey {
        step: u16,
        given: Option<Slot>,
        like: Option<Slot>,
    },
    /// The document of a JSON field ([`crate::shape`]) from the values in `of`.
    /// With `many`, one document for each item of the list in `of`.
    Document {
        of: Box<Self>,
        shape: Arc<Shape>,
        field: Box<str>,
        many: bool,
    },
    /// The values of a JSON field that an earlier statement gave as a document.
    Cells {
        of: Box<Self>,
        shape: Arc<Shape>,
        field: Box<str>,
    },
}

/// What `check` asserts on slot values.
#[derive(Clone, Debug, PartialEq)]
pub enum Gate {
    Compare {
        left: Slot,
        sign: Sign,
        right: Slot,
        /// How the two values are ordered: exact for decimals, without case for UUIDs.
        kind: Option<Kind>,
    },
    All(Vec<Self>),
    Any(Vec<Self>),
    Not(Box<Self>),
}

/// A statement that must give a certain answer, checked after its trip.
#[derive(Clone, Debug, PartialEq)]
pub struct Expect {
    pub op: usize,
    pub need: Need,
    pub fail: Failure,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Need {
    /// At least one row came back.
    Rows,
    /// At least one row was changed.
    Changed,
    /// The number in this column of the first row is above zero.
    Positive { column: u16 },
    /// The first two numbers of the first row are the same, or the statement `unless`
    /// changed no row.
    Alike { unless: Option<usize> },
    /// No more rows than this came back.
    AtMost(usize),
    /// As many rows as the list in this slot is long.
    AllOf(Slot),
}

/// A name of a field or group, with its key already written as JSON: `"name":`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Name {
    pub json: Box<[u8]>,
    pub text: Box<str>,
}

impl Name {
    #[must_use]
    pub fn new(text: &str) -> Self {
        Self {
            json: json::key(text),
            text: text.into(),
        }
    }
}

/// One field of a reply: its name and the column it comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Col {
    pub name: Name,
    pub column: u16,
    /// For the column of a JSON field.
    pub shape: Option<Arc<Shape>>,
    /// For an encrypted field: what is bound in, and the column of the row key.
    pub sealed: Option<(Arc<Column>, u16)>,
    /// A duration: the database keeps microseconds in a whole number.
    pub span: bool,
    /// No shape, seal or duration: the value goes out as the database gives it.
    pub plain: bool,
}

/// How the answer is written.
#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    Nothing,
    /// A value that the slots hold.
    Slot(Slot),
    /// The value of a JSON field, held by a slot: written with its names.
    Document {
        slot: Slot,
        shape: Arc<Shape>,
        field: Box<str>,
    },
    /// One row of a statement, as an object.
    Row { op: usize, cols: Box<[Col]> },
    /// Many rows of a statement, as an array of objects.
    Rows { op: usize, cols: Box<[Col]> },
    /// `{"items": [...], "next": cursor}`. The page reads `size` rows from the
    /// statement, which fetches one more to see if more follow.
    Page {
        op: usize,
        cols: Box<[Col]>,
        size: Slot,
        /// The columns of the order fields, for the cursor.
        cursor: Box<[u16]>,
        sealed: Option<Arc<Hidden>>,
        /// The names of the two fields, when they are not `items` and `next`.
        names: Option<Box<[Name; 2]>>,
    },
    /// One column of a statement, without a name: the value of its one row, or
    /// the list of its values.
    Column { op: usize, col: Box<Col>, one: bool },
    /// The groups of a statement, as an array of objects.
    Groups { op: usize, cols: Box<[Col]> },
    Object(Box<[(Name, Reply)]>),
    /// A list of a fixed length, as the plan wrote it out.
    List(Box<[Reply]>),
}

impl Reply {
    /// The pages of the answer whose cursor is sealed.
    #[must_use]
    pub fn hidden(&self) -> Vec<&Hidden> {
        match self {
            Self::Page { sealed, .. } => sealed.as_deref().into_iter().collect(),
            Self::Object(items) => items.iter().flat_map(|(_, inner)| inner.hidden()).collect(),
            Self::List(items) => items.iter().flat_map(Self::hidden).collect(),
            _ => Vec::new(),
        }
    }
}

/// The column of a field: its place among the fields that a statement gives.
#[must_use]
pub fn column_of(fields: &[FieldId], field: FieldId) -> Option<u16> {
    fields
        .iter()
        .position(|candidate| *candidate == field)
        .and_then(|index| u16::try_from(index).ok())
}
