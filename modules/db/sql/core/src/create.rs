//! `create`: the tables and indexes of the models, for SQLite and MySQL. The names
//! and the index rules are those of `migrate/src/desired.rs` (a tenant column leads
//! every key and index; a link has an index of its own; a tenant has one too).
//! Every statement says IF NOT EXISTS, so an existing table is never changed here.
//! MySQL tables compare text by its bytes (`utf8mb4_bin`). A searchable column is
//! the exception: its FULLTEXT index ignores case, as SQLite and PostgreSQL do.

use v2_db::model::{Catalog, Field, Kind, Model, OnDelete};
use v2_db::names;

use crate::create_column::column;
use crate::script_dialect::{Engine, ScriptDialect};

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
    let order = table_order(catalog, d.engine())?;
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for index in order {
        let model = &catalog.models[index];
        if !seen.insert(model.table.to_string()) {
            return Err(format!("two models use the table {}: rename one", model.table));
        }
        let (table, indexes) = table(catalog, model, d).map_err(|why| {
            format!("model {} (table {}): {why}", model.name, model.table)
        })?;
        out.push(table);
        out.extend(indexes);
    }
    Ok(out)
}

/// The models with the models they link to first.
fn table_order(catalog: &Catalog, engine: Engine) -> Result<Vec<usize>, String> {
    let count = catalog.models.len();
    let mut done = vec![false; count];
    let mut order = Vec::with_capacity(count);
    while order.len() < count {
        let before = order.len();
        for (i, model) in catalog.models.iter().enumerate() {
            if done[i] {
                continue;
            }
            let ready = model.fields.iter().filter_map(|f| f.refers).all(|r| {
                let target = usize::from(r.model.0);
                target == i || done[target]
            });
            if ready {
                done[i] = true;
                order.push(i);
            }
        }
        if order.len() == before {
            let rest: Vec<usize> = (0..count).filter(|&i| !done[i]).collect();
            // SQLite looks for a linked table only when a row is written.
            if engine == Engine::Sqlite {
                order.extend(rest);
                break;
            }
            let names: Vec<&str> = rest.iter().map(|&i| &*catalog.models[i].name).collect();
            return Err(format!(
                "the links of the models {} form a circle: MySQL makes a table after the tables it links to; \
                 make one of these links a plain field, without refers",
                names.join(", ")
            ));
        }
    }
    Ok(order)
}

fn table(catalog: &Catalog, model: &Model, d: &dyn ScriptDialect) -> Result<(Made, Vec<Made>), String> {
    if !names::valid(&model.table) {
        return Err("the table name must be a plain identifier of at most 63 characters".into());
    }
    let mysql = d.engine() == Engine::MySql;
    let table = d.quote(&model.table);
    let indexed = indexed_fields(model);
    let key = &model.fields[usize::from(model.key.0)];
    let mut lines = Vec::with_capacity(model.fields.len() + 8);
    for field in &model.fields {
        if !names::valid(&field.name) {
            return Err(format!("field {} must be a plain identifier of at most 63 characters", field.name));
        }
        if field.searchable {
            searchable_rules(model, field, mysql)?;
        }
        lines.push(column(d, field, field.name == key.name, &indexed)?);
    }
    let key_name = d.quote(&key.name);
    // SQLite makes an integer key the row number: it is written on the column line.
    let inline_key = key.kind == Kind::Int && d.engine() == Engine::Sqlite;
    if !inline_key {
        lines.push(format!("PRIMARY KEY ({key_name})"));
    }
    for unique in &model.unique {
        if unique.fields.is_empty() {
            return Err("a unique key needs at least one field".into());
        }
        let cols = lead(model, unique.fields.iter().map(|id| model.fields[usize::from(id.0)].name.as_ref()), unique.across_tenants);
        let name = constraint(&model.table, &cols, "key");
        lines.push(format!("CONSTRAINT {} UNIQUE ({})", d.quote(&name), quoted(d, &cols)));
    }
    for field in &model.fields {
        let Some(reference) = field.refers else { continue };
        let other = &catalog.models[usize::from(reference.model.0)];
        let other_key = &other.fields[usize::from(other.key.0)].name;
        let name = names::constraint(&model.table, &[field.name.as_ref()], "fkey");
        lines.push(format!(
            "CONSTRAINT {} FOREIGN KEY ({}) REFERENCES {} ({}) ON DELETE {}",
            d.quote(&name),
            d.quote(&field.name),
            d.quote(&other.table),
            d.quote(other_key),
            action(reference.on_delete)
        ));
    }
    if model.index.iter().any(Vec::is_empty) {
        return Err("an index needs at least one field".into());
    }
    let mut seen = std::collections::HashSet::new();
    let mut out_indexes = Vec::new();
    for cols in index_lists(model) {
        let name = constraint(&model.table, &cols, "idx");
        // Two rules may ask for the same index; MySQL refuses a second one.
        if !seen.insert(name.clone()) {
            continue;
        }
        if mysql {
            lines.push(format!("INDEX {} ({})", d.quote(&name), quoted(d, &cols)));
        } else {
            out_indexes.push(Made {
                name: name.clone(),
                sql: format!(
                    "CREATE INDEX IF NOT EXISTS {} ON {table} ({})",
                    d.quote(&name),
                    quoted(d, &cols)
                ),
            });
        }
    }
    let mut options = "";
    if mysql {
        for field in model.fields.iter().filter(|field| field.searchable) {
            let name = names::constraint(&model.table, &[field.name.as_ref()], "search");
            lines.push(format!("FULLTEXT INDEX {} ({})", d.quote(&name), d.quote(&field.name)));
        }
        options = " ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin";
    }
    let sql = format!(
        "CREATE TABLE IF NOT EXISTS {table} (\n  {}\n){options}",
        lines.join(",\n  ")
    );
    Ok((Made { name: model.table.to_string(), sql }, out_indexes))
}

/// What a searchable field may be. In MySQL its column ignores case, so a key or a
/// unique rule on it would ignore case too, and a link could not match its key.
fn searchable_rules(model: &Model, field: &Field, mysql: bool) -> Result<(), String> {
    let name = &field.name;
    if field.kind != Kind::Text {
        return Err(format!("field {name}: only a text field can be searchable"));
    }
    if !mysql {
        return Ok(());
    }
    let is = |id: v2_db::model::FieldId| model.fields[usize::from(id.0)].name == *name;
    if is(model.key)
        || model.tenant.is_some_and(is)
        || field.refers.is_some()
        || model.unique.iter().any(|unique| unique.fields.iter().any(|id| is(*id)))
    {
        return Err(format!(
            "field {name}: in MySQL a searchable column ignores case, so it cannot be a key, a tenant, \
             a link or part of a unique rule; search another field, or remove searchable and use contains"
        ));
    }
    Ok(())
}

/// Text fields that MySQL must index: they get a length (VARCHAR(255)), as in 1.0.0.
fn indexed_fields(model: &Model) -> Vec<String> {
    let mut out = Vec::new();
    let mut add = |name: &str| {
        if !out.iter().any(|n: &String| n == name) {
            out.push(name.to_owned());
        }
    };
    add(&model.fields[usize::from(model.key.0)].name);
    if let Some(tenant) = model.tenant {
        add(&model.fields[usize::from(tenant.0)].name);
    }
    for unique in &model.unique {
        for id in &unique.fields {
            add(&model.fields[usize::from(id.0)].name);
        }
    }
    for index in &model.index {
        for id in index {
            add(&model.fields[usize::from(id.0)].name);
        }
    }
    for field in &model.fields {
        if field.refers.is_some() {
            add(&field.name);
        }
    }
    out
}

/// The indexes that a table needs, in the order of the model: each one with the
/// tenant first, a link without a key in front, then the tenant alone.
fn index_lists(model: &Model) -> Vec<Vec<String>> {
    let mut out: Vec<Vec<String>> = Vec::new();
    for index in &model.index {
        let cols: Vec<&str> = index.iter().map(|id| model.fields[usize::from(id.0)].name.as_ref()).collect();
        out.push(lead(model, cols.into_iter(), false));
    }
    for field in model.fields.iter().filter(|f| f.refers.is_some()) {
        let starts = |cols: &Vec<String>| cols.first().is_some_and(|c| c.as_str() == &*field.name);
        let keyed = model.unique.iter().any(|u| {
            let cols = lead(model, u.fields.iter().map(|id| model.fields[usize::from(id.0)].name.as_ref()), u.across_tenants);
            cols.first().is_some_and(|c| c.as_str() == &*field.name)
        });
        if !keyed && !out.iter().any(starts) {
            out.push(vec![field.name.to_string()]);
        }
    }
    if let Some(tenant) = model.tenant {
        out.push(vec![model.fields[usize::from(tenant.0)].name.to_string()]);
    }
    out
}

/// The tenant column first (unless the key is across tenants), then the columns,
/// each once.
fn lead<'a>(model: &'a Model, columns: impl Iterator<Item = &'a str>, across: bool) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if let (Some(tenant), false) = (model.tenant, across) {
        out.push(model.fields[usize::from(tenant.0)].name.to_string());
    }
    for column in columns {
        if !out.iter().any(|c| c == column) {
            out.push(column.to_owned());
        }
    }
    out
}

/// The name of a key or an index, from the names of its columns.
fn constraint(table: &str, columns: &[String], kind: &str) -> String {
    let refs: Vec<&str> = columns.iter().map(String::as_str).collect();
    names::constraint(table, &refs, kind)
}

fn quoted(d: &dyn ScriptDialect, names: &[String]) -> String {
    names.iter().map(|n| d.quote(n)).collect::<Vec<_>>().join(", ")
}

fn action(on_delete: OnDelete) -> &'static str {
    match on_delete {
        OnDelete::Restrict => "RESTRICT",
        OnDelete::Cascade => "CASCADE",
        OnDelete::SetNull => "SET NULL",
    }
}
