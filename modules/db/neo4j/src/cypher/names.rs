//! Names of labels, properties and relationship types. They come only from the
//! catalog and are written in backticks, so a name never ends the text.

use v2_db::model::Catalog;
use v2_db::names::valid;

/// Quotes a name for Cypher. A backtick inside a name is doubled.
#[must_use]
pub fn quote(name: &str) -> String {
    format!("`{}`", name.replace('`', "``"))
}

/// The hidden property of a decimal: its sort key.
#[must_use]
pub fn sort_of(column: &str) -> String {
    format!("vector2_sort_{column}")
}

/// The hidden property of a searchable text: its words, lower case, space-separated.
#[must_use]
pub fn words_of(column: &str) -> String {
    format!("vector2_words_{column}")
}

/// The relationship type of a link: the field name in upper case, as 1.0.0 wrote it.
#[must_use]
pub fn rel_of(field: &str) -> String {
    field.to_uppercase()
}

/// The property that a write sets and removes to take a lock on a node.
pub const LOCK: &str = "vector2_lock";

/// The label of the key counters.
pub const COUNTERS: &str = "vector2_counters";

/// Every table and field name of the catalog must be a plain name.
///
/// # Errors
/// A name is not a plain identifier.
pub fn check(catalog: &Catalog) -> Result<(), String> {
    for model in &catalog.models {
        let names = std::iter::once(&model.table).chain(model.fields.iter().map(|field| &field.name));
        if let Some(bad) = names.into_iter().find(|name| !valid(name)) {
            return Err(format!("{}: {bad:?} is not a plain name; rename it in the model", model.name));
        }
    }
    Ok(())
}
