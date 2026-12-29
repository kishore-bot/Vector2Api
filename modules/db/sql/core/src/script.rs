//! What a database gets that cannot do a whole write in one statement (SQLite,
//! MySQL): one `Op` becomes a few statements, run in order inside one transaction.
//! These types are the agreement between the writer and the drivers.

use v2_db::model::{FieldId, Kind};

use crate::compiled::Column;
use crate::dialect::Bind;

/// The statements of one `Op`. No statement at all is allowed (a lock in SQLite):
/// the driver answers with an empty result of count 0.
#[derive(Clone, Debug, PartialEq)]
pub struct Script {
    pub steps: Vec<Statement>,
    /// Which place of the lists each row of the last [`Role::Read`] belongs to is
    /// found by this column of it. The driver puts the rows in the order of the lists
    /// by their key. `None`: the rows are in their right order already.
    pub sort_by_key: Option<u16>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Statement {
    pub sql: String,
    /// The values, in the order of the placeholders in the text. A slot that the text
    /// names twice is here twice.
    pub args: Vec<Arg>,
    pub role: Role,
    pub repeat: Repeat,
    /// The columns of a result. The driver reads and writes JSON by these kinds,
    /// never by a type that the server reports.
    pub columns: Vec<Column>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Arg {
    /// One value. With `bind.list` the whole list, as the text of a JSON array.
    Slot(u16, Bind),
    /// The item of a list slot at the place that runs now. Only with a [`Repeat`]
    /// other than `Once`.
    Item(u16, Kind),
    /// List slots of one length side by side, as the text of a JSON array of rows:
    /// `[[a0, b0], [a1, b1]]`.
    Rows(Vec<(u16, Kind)>),
    /// The keys that the last step before gave (`Keys` or `Insert`): the text of a
    /// JSON array. A `Keys` step drops the keys of earlier steps (the lock of an owner
    /// is a `Keys` step too). `Insert` steps that follow each other (the blocks of one
    /// statement) add their keys; the first one of them drops the earlier keys.
    Keys(Kind),
    /// A bool: whether the `AddNew` step of this run added its row.
    Added,
}
// Items of a JSON array are in the STORED form of the database (the time text of
// SQLite, a decimal as text), so they can be compared with a column.

/// How often a statement runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Repeat {
    Once,
    /// Once for each place of the lists.
    Each,
    /// For blocks of `rows` places: `args` holds the `Item`s of one row, and the text
    /// holds them `rows` times. The writer gives the same statement with falling
    /// sizes one after the other (64, 8, 1). The driver goes on with the next size when
    /// fewer places than `rows` are left; every place runs exactly once.
    Block { rows: u16 },
}

/// What a statement is for. The count and the rows of the `Op` come from its
/// `Insert`, `Write` and `Read` steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// One row with one number: how many written values point to nothing. More than 0
    /// is `Fault::Missing` with the name of this field.
    Owner { field: FieldId },
    /// Reads the keys for later steps, and locks them where the database has locks.
    /// One column: the key.
    Keys,
    /// Adds rows. Its changed rows are the count of the `Op`. It gives keys for `Arg::Keys`.
    Insert { keys: NewKeys },
    /// Changes or deletes rows. Its found rows, added up over all repeats, are the count.
    Write,
    /// The first step of a `put`: it reads the row that is there, and locks it
    /// where the database has locks. A row means that it is there.
    Find,
    /// Adds the row of a `put`, only when `Find` saw none. When the database says
    /// that the row is taken (another worker was first), the driver runs `Find`
    /// again: a row there now is the found one, else the fault stands.
    AddNew,
    /// Changes the row of a `put`, only when it was there.
    ChangeFound,
    /// Its rows are the rows of the `Op`. An `Insert` or `Write` with `columns` does
    /// this too (RETURNING): then its rows, one after the other, are the rows.
    Read,
}

/// Where the keys of added rows come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewKeys {
    /// No later step needs them.
    Unused,
    /// The database counts them: the driver takes the first number of each run and
    /// steps by the increment of the session.
    Counted,
    /// They are written values: this slot (one value, or a list).
    Slot(u16),
}
