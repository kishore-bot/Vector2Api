//! The schema that the models want, in the texts that `create` writes, so a table
//! that `create` made compares equal.

use v2_db::model::Catalog;
use v2_db::names;
use v2_sql::{Dialect, Sqlite, TableShape, tables};

use crate::error::Error;
use crate::snapshot::{Snapshot, Table};

pub(super) fn build(catalog: &Catalog) -> Result<Snapshot, Error> {
    let shapes = tables(catalog, &Sqlite).map_err(Error::Model)?;
    Ok(shapes.iter().map(|shape| (shape.table.clone(), table(shape))).collect())
}

fn table(shape: &TableShape) -> Table {
    let mut out = Table { columns: shape.columns.iter().cloned().collect(), ..Table::default() };
    if let Some(key) = &shape.primary {
        let name = names::constraint(&shape.table, &[key], "pkey");
        out.rules.insert(name, format!("PRIMARY KEY ({})", list(std::slice::from_ref(key))));
    }
    for (name, columns) in &shape.unique {
        out.rules.insert(name.clone(), format!("UNIQUE ({})", list(columns)));
    }
    for link in &shape.links {
        let text = format!(
            "FOREIGN KEY ({}) REFERENCES {} ({}) ON DELETE {}",
            Sqlite.quote(&link.column),
            Sqlite.quote(&link.table),
            Sqlite.quote(&link.key),
            link.on_delete
        );
        out.rules.insert(link.name.clone(), text);
    }
    for (name, columns) in &shape.indexes {
        out.indexes.insert(name.clone(), format!("({})", list(columns)));
    }
    out
}

/// `"a", "b"`
pub(super) fn list(columns: &[String]) -> String {
    columns.iter().map(|name| Sqlite.quote(name)).collect::<Vec<_>>().join(", ")
}
