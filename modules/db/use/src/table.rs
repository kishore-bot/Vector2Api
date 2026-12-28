//! The tables of a module. A column is a constant, so a wrong name of a column
//! does not compile.

use v2_db::datum::Datum;
use v2_db::model::Kind;
pub use v2_db::model::OnDelete;

use crate::param::Param;

/// A column: its name and its kind. The same constant may stand in several tables.
#[derive(Clone, Copy, Debug)]
pub struct Col {
    pub(crate) name: &'static str,
    pub(crate) kind: Kind,
    pub(crate) nullable: bool,
    pub(crate) searchable: bool,
    /// The most bytes of a column of bytes.
    pub(crate) max_bytes: u32,
}

macro_rules! kinds {
    ($($(#[$doc:meta])* $make:ident => $kind:ident),* $(,)?) => {
        impl Col {
            $($(#[$doc])* #[must_use] pub const fn $make(name: &'static str) -> Self {
                Self { name, kind: Kind::$kind, nullable: false, searchable: false, max_bytes: 0 }
            })*
        }
    };
}

kinds! {
    bool => Bool,
    int => Int,
    float => Float,
    text => Text,
    /// A date, given and read as text `YYYY-MM-DD`.
    date => Date,
    /// A moment in UTC: see [`crate::Time`].
    time => Time,
    /// A UUID, given and read as text.
    uuid => Uuid,
    /// A decimal, given and read as text.
    decimal => Decimal,
}

impl Col {
    /// Raw bytes, such as a vector, at most `most` of them.
    #[must_use]
    pub const fn bytes(name: &'static str, most: u32) -> Self {
        Self { name, kind: Kind::Bytes, nullable: false, searchable: false, max_bytes: most }
    }

    /// The column may be empty.
    #[must_use]
    pub const fn nullable(mut self) -> Self {
        self.nullable = true;
        self
    }

    /// The text can be searched, and compares by its bytes.
    #[must_use]
    pub const fn searchable(mut self) -> Self {
        self.searchable = true;
        self
    }

    /// The name of the column.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        self.name
    }
}

/// Whom the rows of a table belong to. Every table has to say it.
#[derive(Clone, Copy, Debug)]
pub enum Tenant {
    /// The engine fills this column and adds it to every condition. A call
    /// without a tenant is refused.
    Column(Col),
    /// The rows belong to no tenant. A queue that a worker reads for all tenants
    /// keeps the tenant as a normal column, and puts it into every later call.
    NoTenant,
}

#[derive(Clone, Debug)]
pub(crate) struct Column {
    pub col: Col,
    pub default: Option<Datum>,
    pub now: bool,
    pub link: Option<(&'static str, OnDelete)>,
}

/// One table. Its name starts with `v2_`.
#[derive(Clone, Debug)]
pub struct Table {
    pub(crate) name: &'static str,
    pub(crate) columns: Vec<Column>,
    pub(crate) tenant: Option<&'static str>,
    pub(crate) key: Option<&'static str>,
    pub(crate) version: Option<&'static str>,
    pub(crate) deleted: Option<&'static str>,
    /// Columns, and whether the rule counts for the whole table.
    pub(crate) unique: Vec<(Vec<Col>, bool)>,
    pub(crate) index: Vec<Vec<Col>>,
}

impl Table {
    /// A table without columns, apart from the tenant column when it has one.
    #[must_use]
    pub fn new(name: &'static str, tenant: Tenant) -> Self {
        let table = Self {
            name,
            columns: Vec::new(),
            tenant: None,
            key: None,
            version: None,
            deleted: None,
            unique: Vec::new(),
            index: Vec::new(),
        };
        match tenant {
            Tenant::NoTenant => table,
            Tenant::Column(col) => {
                let mut table = table.column(col);
                table.tenant = Some(col.name);
                table
            }
        }
    }

    /// Adds a column.
    #[must_use]
    pub fn column(mut self, col: Col) -> Self {
        self.columns.push(Column { col, default: None, now: false, link: None });
        self
    }

    /// Adds the key. A `uuid` or `int` key is made for each new row.
    #[must_use]
    pub fn key(mut self, col: Col) -> Self {
        self.key = Some(col.name);
        self.column(col)
    }

    /// Adds a column with a value for rows that give none.
    #[must_use]
    pub fn column_or(mut self, col: Col, default: impl Into<Param>) -> Self {
        self = self.column(col);
        if let Some(last) = self.columns.last_mut() {
            last.default = Some(default.into().0);
        }
        self
    }

    /// Adds a time column that takes the time of the call for a new row.
    #[must_use]
    pub fn made_now(mut self, col: Col) -> Self {
        self = self.column(col);
        if let Some(last) = self.columns.last_mut() {
            last.now = true;
        }
        self
    }

    /// Adds a column that holds the key of a row of another table of this owner.
    #[must_use]
    pub fn link(mut self, col: Col, table: &'static str, on_delete: OnDelete) -> Self {
        self = self.column(col);
        if let Some(last) = self.columns.last_mut() {
            last.link = Some((table, on_delete));
        }
        self
    }

    /// Adds an `int` column that every change counts up.
    #[must_use]
    pub fn version(mut self, col: Col) -> Self {
        self.version = Some(col.name);
        self.column(col)
    }

    /// Adds a nullable time column: a removed row is marked here and stays.
    #[must_use]
    pub fn deleted(mut self, col: Col) -> Self {
        self.deleted = Some(col.name);
        self.column(col)
    }

    /// No two rows of a tenant have the same values in these columns.
    #[must_use]
    pub fn unique(mut self, cols: &[Col]) -> Self {
        self.unique.push((cols.to_vec(), false));
        self
    }

    /// Like [`Table::unique`], but over the rows of all tenants.
    #[must_use]
    pub fn unique_across_tenants(mut self, cols: &[Col]) -> Self {
        self.unique.push((cols.to_vec(), true));
        self
    }

    /// An index. On MySQL a `take` needs one that fits its condition and order.
    #[must_use]
    pub fn index(mut self, cols: &[Col]) -> Self {
        self.index.push(cols.to_vec());
        self
    }
}
