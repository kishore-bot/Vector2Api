//! MySQL 8.0.19+ and MariaDB 10.6+: double quotes for names (the session runs with
//! ANSI_QUOTES), `?` placeholders, `JSON_TABLE` for lists, `<=>` for empty values.
//!
//! Search uses a FULLTEXT index (`create` makes it), in boolean mode with every word
//! required. As in 1.0.0, words of one or two letters are left out, and a search with
//! no other word finds nothing. It does not see rows that its own transaction wrote
//! (InnoDB indexes them at COMMIT). Stopwords must be off when the index is made
//! (`innodb_ft_enable_stopword = 0`: per session in MySQL, a server setting in MariaDB).
//! A searchable column ignores case for its index, so every other use of it says
//! `COLLATE utf8mb4_bin`.
//! Lists of values are JSON arrays; every `JSON_TABLE` column says `ERROR ON ERROR`,
//! because the default turns a bad value into NULL in silence (manual, JSON_TABLE).

use v2_db::model::Kind;

use crate::dialect::{Bind, Dialect};
use crate::script_dialect::{Engine, ScriptDialect, null_safe};
use crate::sqlite::quote_name;

/// The dialect of MySQL 8.0.19+ and MariaDB 10.6+.
#[derive(Debug, Clone, Copy, Default)]
pub struct MySql;

/// The type of a column of `JSON_TABLE`, for a kind.
fn json_type(kind: Kind) -> &'static str {
    match kind {
        Kind::Bool => "TINYINT",
        Kind::Int => "BIGINT",
        Kind::Float => "DOUBLE",
        // TEXT stops at 64 KiB; a key or a link of kind uuid keeps its index.
        Kind::Text => "LONGTEXT",
        Kind::Uuid => "CHAR(36)",
        Kind::Date => "DATE",
        Kind::TimeOfDay => "TIME(6)",
        Kind::Duration => "BIGINT",
        Kind::Time => "DATETIME(6)",
        Kind::Decimal => "DECIMAL(38,10)",
        // The stored text travels as a string: a JSON column here would encode it twice.
        Kind::Json => "LONGTEXT",
        // As hex: `json_rows` turns it back into bytes.
        Kind::Bytes => "LONGTEXT",
    }
}

impl Dialect for MySql {
    fn quote(&self, name: &str) -> String {
        quote_name(name)
    }

    fn param(&self, slot: u16) -> String {
        crate::script_build::slot_marker(slot)
    }

    fn type_name(&self, kind: Kind) -> &'static str {
        match kind {
            Kind::Bool => "BOOLEAN",
            Kind::Int => "BIGINT",
            Kind::Float => "DOUBLE",
            Kind::Text => "TEXT",
            Kind::Date => "DATE",
            Kind::TimeOfDay => "TIME(6)",
            Kind::Duration => "BIGINT",
            Kind::Time => "DATETIME(6)",
            Kind::Uuid => "CHAR(36)",
            Kind::Decimal => "DECIMAL(38,10)",
            Kind::Json => "JSON",
            Kind::Bytes => "LONGBLOB",
        }
    }

    fn cast(&self, value: &str, bind: Bind) -> String {
        // A decimal sent as text would be compared as a double: cast it to the column type.
        if bind.kind == Kind::Decimal && !bind.list {
            format!("CAST({value} AS DECIMAL(38,10))")
        } else {
            value.to_owned()
        }
    }

    fn contains(&self, column: &str, value: &str) -> String {
        format!("INSTR({column}, {value}) > 0")
    }

    // `lower` keeps the collation of the column, which compares bytes.
    fn folded(&self, column: &str, value: &str, start: bool) -> String {
        let (column, value) = (format!("lower({column})"), format!("lower({value})"));
        match start {
            true => self.starts_with(&column, &value),
            false => self.contains(&column, &value),
        }
    }

    fn starts_with(&self, column: &str, value: &str) -> String {
        format!("INSTR({column}, {value}) = 1")
    }

    fn by_bytes(&self, column: String, searchable: bool) -> String {
        if searchable {
            format!("{column} COLLATE utf8mb4_bin")
        } else {
            column
        }
    }

    fn search(&self, column: &str, value: &str, null_matters: bool) -> Result<String, String> {
        // The text of the client never reaches boolean mode as it is: `-`, `*`, `"` and
        // others are operators there. Only letters and digits stay, words under 3 go
        // out, and every word that is left gets one `+`. No word gives the empty text.
        let words = format!("TRIM(REGEXP_REPLACE(COALESCE({value}, ''), '[^[:alnum:]]+', ' '))");
        let long = format!("REGEXP_REPLACE(CONCAT(' ', {words}, ' '), ' [[:alnum:]]{{1,2}}(?= )', '')");
        let query = format!("REPLACE(RTRIM({long}), ' ', ' +')");
        let found = format!("MATCH ({column}) AGAINST ({query} IN BOOLEAN MODE)");
        Ok(if null_matters {
            // MATCH says 0 for an empty column; `NOT` must leave such a row out.
            format!("{found} > IF({column} IS NULL, NULL, 0)")
        } else {
            found
        })
    }

    fn same(&self, left: &str, right: &str) -> String {
        null_safe(left, right, "<=>")
    }

    fn count_when(&self, cond: &str) -> String {
        format!("count(CASE WHEN {cond} THEN 1 END)")
    }

    fn lock(&self, _alias: &str, share: bool) -> String {
        // Both forms exist in MySQL and MariaDB; `FOR SHARE` is not in MariaDB.
        if share {
            " LOCK IN SHARE MODE".to_owned()
        } else {
            " FOR UPDATE".to_owned()
        }
    }

    fn clock(&self, plus: Option<&str>) -> String {
        // Times are stored in UTC. The value is the same all through a statement.
        match plus {
            None => "UTC_TIMESTAMP(6)".to_owned(),
            Some(seconds) => format!("TIMESTAMPADD(SECOND, {seconds}, UTC_TIMESTAMP(6))"),
        }
    }

    fn lists(&self, _args: &[String], _alias: &str, _names: &[String], _ordered: bool) -> String {
        // Scripts never use this: they build lists with `json_list` and `json_rows`.
        "(lists are not used by MySQL scripts)".to_owned()
    }

    fn order(&self, column: &str, down: bool) -> String {
        // MySQL has no NULLS LAST: an empty value is sorted first, so it gets its own key.
        if down {
            format!("({column} IS NULL) DESC, {column} DESC")
        } else {
            format!("({column} IS NULL) ASC, {column} ASC")
        }
    }

    fn group_order(&self, _place: u32, expr: &str, down: bool) -> String {
        self.order(expr, down)
    }

    fn comparable(&self, expr: &str, _kind: Kind) -> String {
        expr.to_owned()
    }

    fn exact(&self, column: &str, value: &str) -> String {
        // utf8mb4_bin ignores trailing spaces, and a hand-made table may ignore case:
        // the bytes must be compared too.
        format!("({column} = {value} AND CAST({column} AS BINARY) = CAST({value} AS BINARY))")
    }

    // Text, with its last spaces: `"ann"` is not `"ann "`. The plain comparison stays
    // beside that of the bytes, because only it can use the index. Order and pages
    // keep the plain one on both sides, so no row is lost between two pages.
    fn equal(&self, column: &str, value: &str, kind: Kind) -> String {
        match kind {
            Kind::Text => self.exact(column, value),
            _ => format!("{column} = {value}"),
        }
    }

    fn differs(&self, column: &str, value: &str, kind: Kind) -> String {
        match kind {
            Kind::Text => format!("CAST({column} AS BINARY) <> CAST({value} AS BINARY)"),
            _ => format!("{column} <> {value}"),
        }
    }

    fn in_rows(&self, column: &str, taken: &str, rest: &str, kind: Kind) -> String {
        match kind {
            Kind::Text => {
                format!("({column}, CAST({column} AS BINARY)) IN (SELECT {taken}, CAST({taken} AS BINARY) {rest})")
            }
            _ => format!("{column} IN (SELECT {taken} {rest})"),
        }
    }

    fn in_list(&self, column: &str, list: &str, kind: Kind) -> String {
        let table = self.json_list(list, "v", kind, "j");
        let plain = format!("{column} IN (SELECT \"j\".\"v\" FROM {table})");
        match kind {
            Kind::Text => format!(
                "({plain} AND CAST({column} AS BINARY) IN (SELECT CAST(\"j\".\"v\" AS BINARY) FROM {table}))"
            ),
            _ => plain,
        }
    }

    fn sum(&self, column: &str, kind: Kind) -> String {
        match kind {
            Kind::Int | Kind::Duration => format!("CAST(sum({column}) AS SIGNED)"),
            _ => format!("sum({column})"),
        }
    }

    fn average(&self, column: &str, kind: Kind) -> String {
        match kind {
            // CAST AS DOUBLE is not in MariaDB; adding a double literal gives a double.
            Kind::Int | Kind::Float => format!("(avg({column}) + 0e0)"),
            _ => format!("avg({column})"),
        }
    }

    fn least(&self, column: &str, _kind: Kind) -> String {
        format!("min({column})")
    }

    fn most(&self, column: &str, _kind: Kind) -> String {
        format!("max({column})")
    }
}

impl ScriptDialect for MySql {
    fn engine(&self) -> Engine {
        Engine::MySql
    }

    fn row_locks(&self) -> bool {
        true
    }

    fn returning(&self) -> bool {
        false
    }

    fn json_list(&self, json: &str, name: &str, kind: Kind, alias: &str) -> String {
        format!(
            "JSON_TABLE({json}, '$[*]' COLUMNS ({} {} PATH '$' ERROR ON ERROR)) AS {}",
            quote_name(name),
            json_type(kind),
            quote_name(alias)
        )
    }

    fn json_rows(&self, json: &str, names: &[(String, Kind)], alias: &str) -> String {
        let columns = names
            .iter()
            .enumerate()
            .map(|(i, (name, kind))| {
                format!(
                    "{} {} PATH '$[{i}]' ERROR ON ERROR",
                    quote_name(name),
                    json_type(*kind)
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        let table = format!("JSON_TABLE({json}, '$[*]' COLUMNS ({columns}))");
        if names.iter().all(|(_, kind)| *kind != Kind::Bytes) {
            return format!("{table} AS {}", quote_name(alias));
        }
        let out = names
            .iter()
            .map(|(name, kind)| match kind {
                Kind::Bytes => format!("UNHEX({0}) AS {0}", quote_name(name)),
                _ => quote_name(name),
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!("(SELECT {out} FROM {table} AS {0}) AS {0}", quote_name(alias))
    }
}

#[cfg(test)]
mod bytes_tests {
    use super::*;

    #[test]
    fn rows_of_bytes_are_read_from_hex() {
        let text = MySql.json_rows("?", &[("data".into(), Kind::Bytes)], "x");
        assert!(text.starts_with("(SELECT UNHEX(\"data\") AS \"data\" FROM JSON_TABLE("), "{text}");
    }
}
