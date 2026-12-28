//! PostgreSQL: double quotes for names, `$1` placeholders, `::type` casts, and
//! `unnest` for lists, so one statement serves any number of rows.

use v2_db::model::Kind;

use crate::dialect::{Bind, Dialect};

/// The dialect of PostgreSQL 12 and newer.
#[derive(Debug, Clone, Copy, Default)]
pub struct Postgres;

impl Dialect for Postgres {
    fn quote(&self, name: &str) -> String {
        let mut out = String::with_capacity(name.len() + 2);
        out.push('"');
        for c in name.chars() {
            // A double quote inside a name is written twice.
            if c == '"' {
                out.push('"');
            }
            out.push(c);
        }
        out.push('"');
        out
    }

    fn param(&self, slot: u16) -> String {
        format!("${}", u32::from(slot) + 1)
    }

    fn type_name(&self, kind: Kind) -> &'static str {
        match kind {
            Kind::Bool => "boolean",
            Kind::Int => "bigint",
            Kind::Float => "double precision",
            Kind::Text => "text",
            Kind::Date => "date",
            Kind::TimeOfDay => "time without time zone",
            Kind::Duration => "bigint",
            Kind::Time => "timestamp with time zone",
            Kind::Uuid => "uuid",
            Kind::Decimal => "numeric",
            Kind::Json => "jsonb",
            Kind::Bytes => "bytea",
        }
    }

    fn cast(&self, value: &str, bind: Bind) -> String {
        let list = if bind.list { "[]" } else { "" };
        format!("{value}::{}{list}", self.type_name(bind.kind))
    }

    fn contains(&self, column: &str, value: &str) -> String {
        // strpos counts from 1 and gives 0 for no match. An empty value is found.
        format!("strpos({column}, {value}) > 0")
    }

    fn starts_with(&self, column: &str, value: &str) -> String {
        format!("starts_with({column}, {value})")
    }

    // `lower(column) LIKE`, so a trigram index (or a `text_pattern_ops` one, for a
    // start) on `lower(column)` is used. `\`, `%` and `_` of the value are escaped.
    fn folded(&self, column: &str, value: &str, start: bool) -> String {
        let text = format!(r"replace(replace(replace(lower({value}), '\', '\\'), '%', '\%'), '_', '\_')");
        let front = if start { "" } else { "'%' || " };
        format!("lower({column}) LIKE {front}{text} || '%'")
    }

    fn order(&self, column: &str, down: bool) -> String {
        if down {
            format!("{column} DESC NULLS FIRST")
        } else {
            format!("{column} ASC NULLS LAST")
        }
    }

    fn group_order(&self, place: u32, _expr: &str, down: bool) -> String {
        // Output columns are numbered from 1 in SQL.
        format!("{} {}", place + 1, if down { "DESC" } else { "ASC" })
    }

    fn comparable(&self, expr: &str, _kind: Kind) -> String {
        expr.to_owned()
    }

    fn exact(&self, column: &str, value: &str) -> String {
        format!("{column} = {value}")
    }

    fn in_list(&self, column: &str, list: &str, _kind: Kind) -> String {
        format!("{column} = ANY({list})")
    }

    fn sum(&self, column: &str, kind: Kind) -> String {
        match kind {
            Kind::Int | Kind::Duration => format!("CAST(sum({column}) AS bigint)"),
            _ => format!("sum({column})"),
        }
    }

    fn average(&self, column: &str, kind: Kind) -> String {
        match kind {
            Kind::Int | Kind::Float => format!("CAST(avg({column}) AS double precision)"),
            _ => format!("avg({column})"),
        }
    }

    fn least(&self, column: &str, _kind: Kind) -> String {
        format!("min({column})")
    }

    fn most(&self, column: &str, _kind: Kind) -> String {
        format!("max({column})")
    }

    fn search(&self, column: &str, value: &str, _null_matters: bool) -> Result<String, String> {
        // Same words as the GIN index of `Searchable` fields: punctuation is a space.
        Ok(format!(
            "to_tsvector('simple', regexp_replace({column}, '[[:punct:]]+', ' ', 'g')) \
             @@ plainto_tsquery('simple', {value})"
        ))
    }

    fn same(&self, left: &str, right: &str) -> String {
        format!("({left} IS NOT DISTINCT FROM {right})")
    }

    fn equal_or_empty(&self, column: &str, value: &str) -> String {
        format!("({column} = {value} OR ({value} IS NULL AND {column} IS NULL))")
    }

    fn differs_or_filled(&self, column: &str, value: &str) -> String {
        format!("({column} <> {value} OR ({value} IS NULL AND {column} IS NOT NULL))")
    }

    fn count_when(&self, cond: &str) -> String {
        format!("count(*) FILTER (WHERE {cond})")
    }

    fn lock(&self, alias: &str, share: bool) -> String {
        let mode = if share { "SHARE" } else { "UPDATE" };
        format!(" FOR {mode} OF {}", self.quote(alias))
    }

    fn clock(&self, plus: Option<&str>) -> String {
        // The start of the statement, not of the transaction: a long transaction
        // must not write a lease with an old time. It is stable, so an index works.
        match plus {
            None => "statement_timestamp()".to_owned(),
            Some(seconds) => format!("(statement_timestamp() + {seconds} * INTERVAL '1 second')"),
        }
    }

    fn lists(&self, args: &[String], alias: &str, names: &[String], ordered: bool) -> String {
        let names = names
            .iter()
            .map(|name| self.quote(name))
            .collect::<Vec<_>>()
            .join(", ");
        let with = if ordered { " WITH ORDINALITY" } else { "" };
        format!(
            "unnest({}){with} AS {}({names})",
            args.join(", "),
            self.quote(alias)
        )
    }
}
