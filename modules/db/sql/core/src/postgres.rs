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
            Kind::Time => "timestamp with time zone",
            Kind::Uuid => "uuid",
            Kind::Decimal => "numeric",
            Kind::Json => "jsonb",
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

    fn search(&self, column: &str, value: &str) -> String {
        // Same words as the GIN index of `Searchable` fields: punctuation is a space.
        format!(
            "to_tsvector('simple', regexp_replace({column}, '[[:punct:]]+', ' ', 'g')) \
             @@ plainto_tsquery('simple', {value})"
        )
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
