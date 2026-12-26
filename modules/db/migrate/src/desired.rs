//! The schema that the models want, built from the catalog through the dialect.
//! The one new rule against 1.0.0: on a tenant model the tenant column leads
//! every index and every unique key that is not across tenants.

use v2_db::model::{Catalog, Model};
use v2_sql::Dialect;

use crate::ddl;
use crate::error::Error;
use crate::names;
use crate::snapshot::{Snapshot, Table};

/// # Errors
/// A model has a name, type or rule that this crate cannot migrate. The text names the model.
pub fn build(catalog: &Catalog, d: &dyn Dialect) -> Result<Snapshot, Error> {
    let mut out = Snapshot::new();
    for model in &catalog.models {
        let table = table(catalog, model, d).map_err(|why| {
            Error::Model(format!("model {} (table {}): {why}", model.name, model.table))
        })?;
        if out.insert(model.table.to_string(), table).is_some() {
            return Err(Error::Model(format!("two models use the table {}: rename one", model.table)));
        }
    }
    Ok(out)
}

fn table(catalog: &Catalog, model: &Model, d: &dyn Dialect) -> Result<Table, String> {
    if !names::valid(&model.table) {
        return Err("the table name must be a plain identifier of at most 63 characters".into());
    }
    let mut out = Table::default();
    for field in &model.fields {
        if !names::valid(&field.name) {
            return Err(format!("field {} must be a plain identifier of at most 63 characters", field.name));
        }
        out.columns.insert(field.name.to_string(), ddl::column(d, field)?);
    }
    let table = &*model.table;
    let key = field_name(model, model.key.0);
    out.rules.insert(names::constraint(table, &[key], "pkey"), ddl::primary_key(d, key));

    let mut unique_lists: Vec<Vec<&str>> = Vec::new();
    for unique in &model.unique {
        let fields = unique.fields.iter().map(|id| field_name(model, id.0)).collect::<Vec<_>>();
        let columns = if unique.across_tenants { fields } else { lead(model, &fields) };
        if columns.is_empty() {
            return Err("a unique key needs at least one field".into());
        }
        let name = names::constraint(table, &columns, "key");
        out.rules.insert(name, ddl::unique(d, &columns));
        unique_lists.push(columns);
    }

    for field in &model.fields {
        let Some(reference) = field.refers else { continue };
        let other = catalog.model(reference.model);
        let other_key = field_name(other, other.key.0);
        let column = [field.name.as_ref()];
        out.rules.insert(
            names::constraint(table, &column, "fkey"),
            ddl::foreign_key(d, &field.name, &other.table, other_key, reference.on_delete),
        );
    }

    let mut indexes: Vec<Vec<&str>> = Vec::new();
    for ids in &model.index {
        if ids.is_empty() {
            return Err("an index needs at least one field".into());
        }
        let fields = ids.iter().map(|id| field_name(model, id.0)).collect::<Vec<_>>();
        indexes.push(lead(model, &fields));
    }
    // A link gets an index of its own, as in 1.0.0, without the tenant in front: when a
    // row is deleted, PostgreSQL looks for the rows that point to it by the link only.
    // The link is a key, so it also finds the rows of one tenant.
    for field in model.fields.iter().filter(|field| field.refers.is_some()) {
        let column = field.name.as_ref();
        if !unique_lists.iter().chain(&indexes).any(|columns| columns.first() == Some(&column)) {
            indexes.push(vec![column]);
        }
    }
    // Every tenant table has an index that starts with the tenant column, so a
    // query of one tenant never reads the other tenants' rows. Built with the table
    // (CREATE INDEX without CONCURRENTLY): the review text says it may block writes.
    if let Some(tenant) = model.tenant {
        indexes.push(vec![field_name(model, tenant.0)]);
    }
    for columns in indexes {
        let name = names::constraint(table, &columns, "idx");
        out.indexes.entry(name).or_insert_with(|| ddl::btree(d, &columns));
    }
    for field in model.fields.iter().filter(|field| field.searchable) {
        let name = names::constraint(table, &[field.name.as_ref()], "search");
        out.indexes.insert(name, ddl::words(d, &field.name));
    }
    Ok(out)
}

/// The name of a field by its place in the model. The catalog is built at
/// startup, so a bad place is a bug in the model code.
fn field_name(model: &Model, place: u16) -> &str {
    &model.fields[usize::from(place)].name
}

/// The tenant column first, once, then the other columns in their order. A model
/// without a tenant keeps its order.
fn lead<'a>(model: &'a Model, columns: &[&'a str]) -> Vec<&'a str> {
    let mut out = Vec::with_capacity(columns.len() + 1);
    if let Some(tenant) = model.tenant {
        out.push(field_name(model, tenant.0));
    }
    for column in columns {
        if !out.contains(column) {
            out.push(column);
        }
    }
    out
}
