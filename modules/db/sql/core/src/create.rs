//! `create`: the tables and indexes of the models, for SQLite and MySQL. The names
//! and the index rules are those of `migrate/src/desired.rs` (a tenant column leads
//! every key and index; a link has an index of its own; a tenant has one too).
//! Every statement says IF NOT EXISTS, so an existing table is never changed here.
//! MySQL tables compare text by its bytes (`utf8mb4_bin`). A searchable column is
//! the exception: its FULLTEXT index ignores case, as SQLite and PostgreSQL do.

use v2_db::model::Catalog;

use crate::script_dialect::{Engine, ScriptDialect};
use crate::shape::{TableShape, tables};

/// One statement of `create`, with the name of the table or the index it makes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Made {
    pub name: String,
    pub sql: String,
}

/// # Errors
/// A name is not a plain identifier, two models share a table, a rule does not suit
/// its field, or (MySQL) the links form a circle. The text names the model.
pub fn create(catalog: &Catalog, d: &dyn ScriptDialect) -> Result<Vec<Made>, String> {
    let mut out = Vec::new();
    for shape in tables(catalog, d)? {
        let (table, indexes) = statements(&shape, d);
        out.push(table);
        out.extend(indexes);
    }
    Ok(out)
}

fn statements(shape: &TableShape, d: &dyn ScriptDialect) -> (Made, Vec<Made>) {
    let mysql = d.engine() == Engine::MySql;
    let table = d.quote(&shape.table);
    let mut lines: Vec<String> =
        shape.columns.iter().map(|(name, text)| format!("{} {text}", d.quote(name))).collect();
    if let Some(key) = &shape.primary {
        lines.push(format!("PRIMARY KEY ({})", d.quote(key)));
    }
    for (name, cols) in &shape.unique {
        lines.push(format!("CONSTRAINT {} UNIQUE ({})", d.quote(name), quoted(d, cols)));
    }
    for link in &shape.links {
        lines.push(format!(
            "CONSTRAINT {} FOREIGN KEY ({}) REFERENCES {} ({}) ON DELETE {}",
            d.quote(&link.name),
            d.quote(&link.column),
            d.quote(&link.table),
            d.quote(&link.key),
            link.on_delete
        ));
    }
    let mut out = Vec::new();
    for (name, cols) in &shape.indexes {
        if mysql {
            lines.push(format!("INDEX {} ({})", d.quote(name), quoted(d, cols)));
        } else {
            out.push(Made {
                name: name.clone(),
                sql: format!("CREATE INDEX IF NOT EXISTS {} ON {table} ({})", d.quote(name), quoted(d, cols)),
            });
        }
    }
    for (name, column) in &shape.searches {
        lines.push(format!("FULLTEXT INDEX {} ({})", d.quote(name), d.quote(column)));
    }
    let options = if mysql { " ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin" } else { "" };
    let sql = format!("CREATE TABLE IF NOT EXISTS {table} (\n  {}\n){options}", lines.join(",\n  "));
    (Made { name: shape.table.clone(), sql }, out)
}

fn quoted(d: &dyn ScriptDialect, names: &[String]) -> String {
    names.iter().map(|n| d.quote(n)).collect::<Vec<_>>().join(", ")
}
