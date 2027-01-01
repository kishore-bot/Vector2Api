//! What differs between SQL databases. A dialect writes names, placeholders,
//! casts and a few functions. The rules of a plan stay in the compiler, so a
//! new database only needs this trait.

use v2_db::model::Kind;

/// How the value of one slot is bound: its kind, and whether it is a list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bind {
    pub kind: Kind,
    pub list: bool,
}

pub trait Dialect: Send + Sync {
    /// A name, quoted. Names come from the catalog only, but a `"` in one
    /// must still not end the name.
    fn quote(&self, name: &str) -> String;

    /// The placeholder of a slot. The first slot is the first placeholder.
    fn param(&self, slot: u16) -> String;

    /// The name of the database type for a kind.
    fn type_name(&self, kind: Kind) -> &'static str;

    /// `value` as the type of `bind`, so the server knows the type at once.
    fn cast(&self, value: &str, bind: Bind) -> String;

    /// True when `column` holds `value` as text.
    fn contains(&self, column: &str, value: &str) -> String;

    /// `contains`, or with `start` `starts_with`, without case. No sign in `value`
    /// counts as a pattern.
    fn folded(&self, column: &str, value: &str, start: bool) -> String;

    /// Order of one sort key, with the empty value as the LARGEST (last when it goes up).
    fn order(&self, column: &str, down: bool) -> String;

    /// Order of an output column of a group, by its place (from 0) and its expression.
    fn group_order(&self, place: u32, expr: &str, down: bool) -> String;

    /// The form in which a column or a value of `kind` compares exactly (decimals in SQLite).
    fn comparable(&self, expr: &str, kind: Kind) -> String;

    /// Equal for a tenant field of kind text or uuid: bytes must be equal, not only letters.
    fn exact(&self, column: &str, value: &str) -> String;

    /// Equal, and not equal, for a value of `kind`. Under a `NOT` both are NULL for an
    /// empty value, like the plain signs.
    fn equal(&self, column: &str, value: &str, kind: Kind) -> String {
        let _ = kind;
        format!("{column} = {value}")
    }

    fn differs(&self, column: &str, value: &str, kind: Kind) -> String {
        let _ = kind;
        format!("{column} <> {value}")
    }

    /// `column` is among `taken`, the column of `rest` (`FROM ... WHERE ...`).
    fn in_rows(&self, column: &str, taken: &str, rest: &str, kind: Kind) -> String {
        let _ = kind;
        format!("{column} IN (SELECT {taken} {rest})")
    }

    /// `column` is one of the values of the list `list` (one list argument).
    fn in_list(&self, column: &str, list: &str, kind: Kind) -> String;

    /// Sums and averages of a field by its kind (the result kinds are in `number_kind`).
    fn sum(&self, column: &str, kind: Kind) -> String;
    fn average(&self, column: &str, kind: Kind) -> String;
    fn least(&self, column: &str, kind: Kind) -> String;
    fn most(&self, column: &str, kind: Kind) -> String;

    /// A column as it is compared, sorted and grouped: by its bytes. `searchable` is a
    /// column that a database may have to store with a collation that ignores case.
    fn by_bytes(&self, column: String, searchable: bool) -> String {
        let _ = searchable;
        column
    }

    /// True when `column` starts with `value`.
    fn starts_with(&self, column: &str, value: &str) -> String;

    /// True when the words of `value` are in the words of `column`, the same
    /// words that the index of the column holds.
    /// A database without this search is refused with a text, never answered in silence.
    /// `null_matters`: the column can be empty and the search stands under a `NOT`, so
    /// the answer for an empty column must be NULL and not false.
    fn search(&self, column: &str, value: &str, null_matters: bool) -> Result<String, String>;

    /// Equal, where two empty values are equal too.
    fn same(&self, left: &str, right: &str) -> String;

    /// Equal to a value of a nullable field: an empty value matches an empty column.
    /// The value is named twice, so it must be a parameter (`$n`), not an expression.
    fn equal_or_empty(&self, column: &str, value: &str, kind: Kind) -> String {
        format!("({} OR ({value} IS NULL AND {column} IS NULL))", self.equal(column, value, kind))
    }

    /// Not equal to a value of a nullable field: an empty value matches every filled
    /// column. Not `NOT equal_or_empty`: that is NULL, so no row, for an empty value.
    fn differs_or_filled(&self, column: &str, value: &str, kind: Kind) -> String {
        format!("({} OR ({value} IS NULL AND {column} IS NOT NULL))", self.differs(column, value, kind))
    }

    /// The number of rows where `cond` is true, in an aggregate.
    fn count_when(&self, cond: &str) -> String;

    /// The lock of the rows of `alias`, with a leading space. `share` takes a
    /// shared lock that still blocks writers.
    fn lock(&self, alias: &str, share: bool) -> String;

    /// The clock of the database, plus the seconds of the placeholder `plus`, in the
    /// form that a time column holds. An empty value of `plus` gives an empty time.
    fn clock(&self, plus: Option<&str>) -> String;

    /// `lock`, but rows that another transaction holds are left out and never waited
    /// for. Empty where the database has no row locks: there only one writes at a time.
    fn skip_locked(&self, alias: &str) -> String {
        let lock = self.lock(alias, false);
        if lock.is_empty() {
            lock
        } else {
            format!("{lock} SKIP LOCKED")
        }
    }

    /// A table made of lists: row `i` holds the `i`-th item of each list, named
    /// `names`. With `ordered` the last name is the position, from 1.
    fn lists(&self, args: &[String], alias: &str, names: &[String], ordered: bool) -> String;
}
