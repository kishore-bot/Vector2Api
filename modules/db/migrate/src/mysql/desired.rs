//! The schema that the models want, in the texts that `create` writes. A decimal
//! default is written without its trailing zeros, as the live read writes it.

use v2_db::model::Catalog;
use v2_db::names;
use v2_sql::{Dialect, MySql, TableShape, tables};

use crate::error::Error;
use crate::snapshot::{Snapshot, Table};

pub(super) fn build(catalog: &Catalog) -> Result<Snapshot, Error> {
    let shapes = tables(catalog, &MySql).map_err(Error::Model)?;
    Ok(shapes.iter().map(|shape| (shape.table.clone(), table(shape))).collect())
}

fn table(shape: &TableShape) -> Table {
    let columns = shape.columns.iter().map(|(name, text)| (name.clone(), plain_decimal(text))).collect();
    let mut out = Table { columns, ..Table::default() };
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
            MySql.quote(&link.column),
            MySql.quote(&link.table),
            MySql.quote(&link.key),
            link.on_delete
        );
        out.rules.insert(link.name.clone(), text);
    }
    for (name, columns) in &shape.indexes {
        out.indexes.insert(name.clone(), format!("({})", list(columns)));
    }
    for (name, column) in &shape.searches {
        out.indexes.insert(name.clone(), format!("FULLTEXT ({})", list(std::slice::from_ref(column))));
    }
    out
}

/// `"a", "b"`
pub(super) fn list(columns: &[String]) -> String {
    columns.iter().map(|name| MySql.quote(name)).collect::<Vec<_>>().join(", ")
}

/// `'1.50'` of a decimal column is `'1.5'`: the server pads it to the scale. It
/// pads a `TIME(6)` too, so a time of day has its one spelling.
pub(super) fn plain_decimal(text: &str) -> String {
    let Some((head, value)) = text.split_once(" DEFAULT '") else { return text.to_owned() };
    let Some(value) = value.strip_suffix('\'') else { return text.to_owned() };
    if head.starts_with("TIME(6)")
        && let Some(micros) = v2_schema::time_of_day(value)
    {
        return format!("{head} DEFAULT '{}'", v2_schema::time_text(micros));
    }
    if !head.starts_with("DECIMAL") || !value.contains('.') {
        return text.to_owned();
    }
    let value = value.trim_end_matches('0').trim_end_matches('.');
    format!("{head} DEFAULT '{value}'")
}

#[cfg(test)]
mod tests {
    use super::plain_decimal;

    #[test]
    fn a_time_default_is_the_same_however_the_server_pads_it() {
        for (read, written) in [("09:30:00.000000", "09:30:00"), ("09:30:00", "09:30:00"), ("23:59:59.000005", "23:59:59.000005")] {
            let text = format!("TIME(6) NOT NULL DEFAULT '{read}'");
            assert_eq!(plain_decimal(&text), format!("TIME(6) NOT NULL DEFAULT '{written}'"));
        }
        assert_eq!(plain_decimal("DECIMAL(38,10) DEFAULT '1.50'"), "DECIMAL(38,10) DEFAULT '1.5'");
    }
}
