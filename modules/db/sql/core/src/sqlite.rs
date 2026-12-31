//! SQLite: double quotes for names, `?` placeholders (the script puts them in
//! order), `INSTR` for text, and JSON arrays for lists.
//!
//! Functions that the SQL needs from the driver (the sqlite agent registers them):
//! - `vector2_clock(seconds integer) -> text`: the time of now plus the seconds, as
//!   the columns store a time; NULL for NULL. Used by the database clock.
//! - `vector2_sort(text) -> blob`: order-preserving key of a canonical decimal text,
//!   NULL for NULL. Used in every comparison, filter, ORDER BY and page key of a Decimal.
//! - `vector2_search(column text, text text) -> integer`: 1 when every word of `text`
//!   is a word of `column`, without case. Both are cut into words here (letters and
//!   digits); `text` is the raw value of the client. No word finds nothing. NULL when
//!   one of them is NULL. Used by `Filter::Search`.
//! - `vector2_int(value) -> integer`: the value of a sum of whole numbers; an error when
//!   it has a point, which is how SQLite gives a result past 64 bits.
//! - `vector2_float(value) -> real`: the value of a sum of floats; an error when it
//!   is infinite.
//! - `vector2_sum(text) -> text` aggregate: exact sum of canonical decimals, NULL ignored.
//! - `vector2_min(text) -> text`, `vector2_max(text) -> text` aggregates: the smallest
//!   and largest decimal by value, as canonical text.
//! - `vector2_avg(text) -> text` aggregate: exact average of canonical decimals (1.0.0 rule).

use v2_db::model::Kind;

use crate::dialect::{Bind, Dialect};
use crate::script_dialect::{Engine, ScriptDialect, null_safe};

/// The dialect of SQLite 3.35 and newer (RETURNING).
#[derive(Debug, Clone, Copy, Default)]
pub struct Sqlite;

pub(crate) fn quote_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 2);
    out.push('"');
    for c in name.chars() {
        if c == '"' {
            out.push('"');
        }
        out.push(c);
    }
    out.push('"');
    out
}

impl Dialect for Sqlite {
    fn quote(&self, name: &str) -> String {
        quote_name(name)
    }

    fn param(&self, slot: u16) -> String {
        crate::script_build::slot_marker(slot)
    }

    fn type_name(&self, kind: Kind) -> &'static str {
        match kind {
            Kind::Bool | Kind::Int | Kind::Duration => "INTEGER",
            Kind::Float => "REAL",
            Kind::Bytes => "BLOB",
            _ => "TEXT",
        }
    }

    fn cast(&self, value: &str, _bind: Bind) -> String {
        value.to_owned()
    }

    fn contains(&self, column: &str, value: &str) -> String {
        format!("instr({column}, {value}) > 0")
    }

    // `lower` of SQLite folds ASCII letters only.
    fn folded(&self, column: &str, value: &str, start: bool) -> String {
        let (column, value) = (format!("lower({column})"), format!("lower({value})"));
        match start {
            true => self.starts_with(&column, &value),
            false => self.contains(&column, &value),
        }
    }

    fn starts_with(&self, column: &str, value: &str) -> String {
        // The first place of the value is 1, so the value starts the column.
        format!("instr({column}, {value}) = 1")
    }

    fn search(&self, column: &str, value: &str, _null_matters: bool) -> Result<String, String> {
        Ok(format!("vector2_search({column}, {value}) = 1"))
    }

    fn same(&self, left: &str, right: &str) -> String {
        null_safe(left, right, "IS")
    }

    fn equal_or_empty(&self, column: &str, value: &str) -> String {
        format!("({column} = {value} OR ({value} IS NULL AND {column} IS NULL))")
    }

    fn differs_or_filled(&self, column: &str, value: &str) -> String {
        format!("({column} <> {value} OR ({value} IS NULL AND {column} IS NOT NULL))")
    }

    fn count_when(&self, cond: &str) -> String {
        format!("count(CASE WHEN {cond} THEN 1 END)")
    }

    fn lock(&self, _alias: &str, _share: bool) -> String {
        String::new()
    }

    fn clock(&self, plus: Option<&str>) -> String {
        // The driver gives the function: the stored text of a time, so that the
        // order of the texts stays the order of the times. `now` of SQLite itself
        // has another form. The database is in this process, so is its clock.
        format!("vector2_clock({})", plus.unwrap_or("0"))
    }

    fn lists(&self, _args: &[String], _alias: &str, _names: &[String], _ordered: bool) -> String {
        // Scripts never use this: they build lists with `json_list` and `json_rows`.
        "(lists are not used by SQLite scripts)".to_owned()
    }

    fn order(&self, column: &str, down: bool) -> String {
        // SQLite sorts an empty value first, so it is moved last by its own key.
        if down {
            format!("({column} IS NULL) DESC, {column} DESC")
        } else {
            format!("({column} IS NULL) ASC, {column} ASC")
        }
    }

    fn group_order(&self, _place: u32, expr: &str, down: bool) -> String {
        self.order(expr, down)
    }

    fn comparable(&self, expr: &str, kind: Kind) -> String {
        if kind == Kind::Decimal {
            format!("vector2_sort({expr})")
        } else {
            expr.to_owned()
        }
    }

    fn exact(&self, column: &str, value: &str) -> String {
        // SQLite compares text by its bytes already.
        format!("{column} = {value}")
    }

    fn in_list(&self, column: &str, list: &str, kind: Kind) -> String {
        let table = self.json_list(list, "v", kind, "j");
        let inner = self.comparable("\"j\".\"v\"", kind);
        format!(
            "{} IN (SELECT {inner} FROM {table})",
            self.comparable(column, kind)
        )
    }

    fn sum(&self, column: &str, kind: Kind) -> String {
        match kind {
            Kind::Decimal => format!("vector2_sum({column})"),
            _ => format!("sum({column})"),
        }
    }

    fn average(&self, column: &str, kind: Kind) -> String {
        match kind {
            Kind::Decimal => format!("vector2_avg({column})"),
            _ => format!("avg({column})"),
        }
    }

    fn least(&self, column: &str, kind: Kind) -> String {
        match kind {
            Kind::Decimal => format!("vector2_min({column})"),
            _ => format!("min({column})"),
        }
    }

    fn most(&self, column: &str, kind: Kind) -> String {
        match kind {
            Kind::Decimal => format!("vector2_max({column})"),
            _ => format!("max({column})"),
        }
    }
}

impl ScriptDialect for Sqlite {
    fn engine(&self) -> Engine {
        Engine::Sqlite
    }

    fn row_locks(&self) -> bool {
        false
    }

    fn returning(&self) -> bool {
        true
    }

    fn json_list(&self, json: &str, name: &str, _kind: Kind, alias: &str) -> String {
        format!(
            "(SELECT value AS {} FROM json_each({json})) AS {}",
            quote_name(name),
            quote_name(alias)
        )
    }

    fn json_rows(&self, json: &str, names: &[(String, Kind)], alias: &str) -> String {
        let columns = names
            .iter()
            .enumerate()
            .map(|(i, (name, kind))| {
                let cell = format!("json_extract(value, '$[{i}]')");
                // JSON holds no bytes: the driver writes them as hex.
                let cell = if *kind == Kind::Bytes { format!("unhex({cell})") } else { cell };
                format!("{cell} AS {}", quote_name(name))
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "(SELECT {columns} FROM json_each({json})) AS {}",
            quote_name(alias)
        )
    }
}

#[cfg(test)]
mod bytes_tests {
    use super::*;

    #[test]
    fn rows_of_bytes_are_read_from_hex() {
        let text = Sqlite.json_rows("?", &[("id".into(), Kind::Int), ("data".into(), Kind::Bytes)], "x");
        assert!(text.contains("unhex(json_extract(value, '$[1]')) AS \"data\""), "{text}");
    }
}
