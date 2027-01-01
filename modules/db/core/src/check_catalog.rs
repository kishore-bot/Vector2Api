//! Startup checks of the catalog: every id exists, the engine's fields have the
//! kinds it needs, and encrypted fields are not used as keys or in rules.

use crate::error::{Error, Res};
use crate::model::{Catalog, Field, FieldId, Kind, MAX_FIELD_BYTES, Made, Model, ModelId, SORTED};

pub const MAX_MODELS: usize = 1_000;
pub const MAX_FIELDS: usize = 256;

const AT: &str = "check_catalog";

pub fn check(catalog: &Catalog) -> Res<()> {
    if catalog.models.len() > MAX_MODELS {
        return Err(Error::new(
            AT,
            format!("{} models; the limit is {MAX_MODELS}", catalog.models.len()),
        ));
    }
    for model in &catalog.models {
        check_model(catalog, model)?;
    }
    Ok(())
}

fn check_model(catalog: &Catalog, model: &Model) -> Res<()> {
    let at = format!("{AT}: model \"{}\"", model.name);
    if model.name.is_empty() || model.table.is_empty() {
        return Err(Error::new(&at, "a model needs a class name and a table name"));
    }
    if model.fields.is_empty() || model.fields.len() > MAX_FIELDS {
        return Err(Error::new(
            &at,
            format!("{} fields; a model has 1 to {MAX_FIELDS}", model.fields.len()),
        ));
    }
    for (i, field) in model.fields.iter().enumerate() {
        if model.fields[..i].iter().any(|other| other.name == field.name) {
            return Err(Error::new(
                &at,
                format!("field \"{}\" is named twice; rename one", field.name),
            ));
        }
    }
    let key = field_of(model, model.key, &at, "key")?;
    if key.encrypted {
        return Err(Error::new(&at, format!("the key \"{}\" is encrypted; a key must be plain so it can be found", key.name)));
    }
    if !matches!(key.kind, Kind::Int | Kind::Uuid | Kind::Text) {
        return Err(Error::new(&at, format!("the key \"{}\" must be int, uuid or text", key.name)));
    }
    if let Some(tenant) = model.tenant {
        let field = field_of(model, tenant, &at, "tenant")?;
        if field.encrypted || !matches!(field.kind, Kind::Int | Kind::Uuid | Kind::Text) {
            return Err(Error::new(&at, format!("the tenant \"{}\" must be plain int, uuid or text", field.name)));
        }
    }
    if let Some(deleted) = model.deleted {
        let field = field_of(model, deleted, &at, "deleted")?;
        if !matches!(field.kind, Kind::Time | Kind::Bool) {
            return Err(Error::new(&at, format!("the deleted field \"{}\" must be time or bool", field.name)));
        }
    }
    if let Some(version) = model.version {
        let field = field_of(model, version, &at, "version")?;
        if field.encrypted || field.kind != Kind::Int {
            return Err(Error::new(&at, format!("the version field \"{}\" must be a plain int", field.name)));
        }
    }
    for field in &model.fields {
        check_field(catalog, field, &at)?;
        if field.made == Some(Made::Sorted) {
            check_sorted(model, field, &at)?;
        }
    }
    for unique in &model.unique {
        if unique.fields.is_empty() {
            return Err(Error::new(&at, "a unique rule needs at least one field"));
        }
        for id in &unique.fields {
            if field_of(model, *id, &at, "unique")?.kind == Kind::Bytes {
                return Err(Error::new(&at, "bytes cannot be unique; keep a hash of them as text and make that unique"));
            }
            if field_of(model, *id, &at, "unique")?.encrypted {
                return Err(Error::new(&at, "an encrypted field cannot be unique; make a plain field unique"));
            }
        }
    }
    for index in &model.index {
        for id in index {
            if field_of(model, *id, &at, "index")?.kind == Kind::Bytes {
                return Err(Error::new(&at, "bytes cannot be indexed; index a text field"));
            }
            if field_of(model, *id, &at, "index")?.encrypted {
                return Err(Error::new(&at, "an encrypted field cannot be indexed; index a plain field"));
            }
        }
    }
    Ok(())
}

/// A sort column is a nullable text beside the plain text that its name says.
fn check_sorted(model: &Model, column: &Field, at: &str) -> Res<()> {
    let at = format!("{at}: field \"{}\"", column.name);
    let base = column.name.strip_suffix(SORTED);
    let found = model.fields.iter().enumerate().find(|(_, field)| Some(&*field.name) == base);
    let Some((place, field)) = found else {
        return Err(Error::new(&at, "a sort column stands beside the text that its name says"));
    };
    let plain = field.kind == Kind::Text && !field.encrypted && field.made.is_none() && field.refers.is_none();
    let keyed = [Some(model.key), model.tenant].into_iter().flatten().any(|id| usize::from(id.0) == place);
    if !plain || keyed || column.kind != Kind::Text || !column.nullable {
        return Err(Error::new(&at, "Sorted() suits a plain text: not encrypted, no key, tenant or reference"));
    }
    Ok(())
}

fn check_field(catalog: &Catalog, field: &Field, at: &str) -> Res<()> {
    let at = format!("{at}: field \"{}\"", field.name);
    if field.kind == Kind::Bytes {
        if field.max_bytes == 0 || field.max_bytes > MAX_FIELD_BYTES {
            return Err(Error::new(&at, format!("bytes need a size limit from 1 to {MAX_FIELD_BYTES}: write Annotated[bytes, MaxLen(n)]")));
        }
        if field.searchable || field.refers.is_some() {
            return Err(Error::new(&at, "bytes cannot be searched or refer to a model; use a text or a key"));
        }
        if field.default.as_ref().is_some_and(|value| !value.is_null()) {
            return Err(Error::new(&at, "bytes have no default value; write `| None` or give the value in add(...)"));
        }
    }
    if field.encrypted {
        if field.kind != Kind::Text || field.searchable || field.refers.is_some() || field.made.is_some() {
            return Err(Error::new(&at, "an encrypted field is a plain text: no search, no reference, not made by the engine"));
        }
        if field.default.as_ref().is_some_and(|value| !value.is_null()) {
            return Err(Error::new(&at, "an encrypted field has no default, which would stand open in a migration file"));
        }
    }
    if field.made == Some(Made::Key) && !matches!(field.kind, Kind::Int | Kind::Uuid) {
        return Err(Error::new(&at, "a made key must be int (counted) or uuid (made from the time)"));
    }
    if let Some(reference) = field.refers
        && catalog.models.len() <= usize::from(reference.model.0)
    {
        return Err(Error::new(&at, format!("it refers to model {}, which does not exist", reference.model.0)));
    }
    Ok(())
}

fn field_of<'a>(model: &'a Model, id: FieldId, at: &str, role: &str) -> Res<&'a Field> {
    model.fields.get(usize::from(id.0)).ok_or_else(|| {
        Error::new(
            at,
            format!("the {role} refers to field {} of {}, which does not exist", id.0, model.name),
        )
    })
}

/// The model of a number, for messages.
#[must_use]
pub fn model_name(catalog: &Catalog, id: ModelId) -> String {
    catalog
        .models
        .get(usize::from(id.0))
        .map_or_else(|| format!("model {}", id.0), |model| model.name.to_string())
}
