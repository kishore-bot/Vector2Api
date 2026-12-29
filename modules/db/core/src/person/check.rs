//! What the marks must say so that an erase is complete and touches no row of
//! another person. The rules are those of 1.0.0.

use std::collections::BTreeSet;

use crate::model::{Catalog, FieldId, Kind, Model, ModelId, OnDelete};
use crate::person::marks::{Marks, Mode, Owner};

/// The most ways from a user id to a table, over all marks of one database.
const MOST_PATHS: usize = 64;

/// The model that a `Person` field points to, when its rows are a person's: then
/// the row belongs to who owns that one. None: the field holds the user id.
pub(crate) fn parent(catalog: &Catalog, marks: &Marks, model: ModelId, field: FieldId) -> Option<ModelId> {
    let found = catalog.model(model).field(field).refers?;
    marks.owners.contains_key(&found.model).then_some(found.model)
}

pub(crate) fn check(catalog: &Catalog, marks: &Marks) -> Result<(), String> {
    for (&id, owners) in &marks.owners {
        let model = catalog.model(id);
        // A table without a tenant would take the rows of every tenant that has a
        // user of this id (as in 1.0.0).
        if model.tenant.is_none() {
            return Err(format!(
                "{} has no tenant, so an erase could not stay inside one. Use tenant=True, or remove Person()",
                model.name
            ));
        }
        for owner in owners {
            check_owner(catalog, marks, id, owner)?;
            if owner.mode != owners[0].mode {
                return Err(format!("{}: all its Person() fields need the same erase=", model.name));
            }
        }
    }
    for &(id, field) in &marks.personal {
        check_personal(catalog, marks, id, field)?;
    }
    for (at, model) in catalog.models.iter().enumerate() {
        let id = ModelId(u16::try_from(at).unwrap_or(u16::MAX));
        check_refs(catalog, marks, id, model)?;
    }
    for &id in marks.owners.keys() {
        circle(catalog, marks, id, &mut Vec::new())?;
    }
    Ok(())
}

fn check_owner(catalog: &Catalog, marks: &Marks, id: ModelId, owner: &Owner) -> Result<(), String> {
    let model = catalog.model(id);
    let field = model.field(owner.field);
    let here = format!("{}.{}", model.name, field.name);
    if field.encrypted || model.tenant == Some(owner.field) {
        return Err(format!("{here}: rows are found by this field, so it cannot be Encrypted() or the tenant"));
    }
    if !matches!(field.kind, Kind::Int | Kind::Uuid | Kind::Text) {
        return Err(format!("{here}: a user id is a str, an int or a UUID"));
    }
    if let Some(found) = field.refers
        && !marks.owners.contains_key(&found.model)
    {
        let other = &catalog.model(found.model).name;
        return Err(format!("{here} points to {other}, which names no person. Mark the user field of {other} with Person(...)"));
    }
    match (owner.mode, owner.reason.is_empty()) {
        (Mode::Keep, true) => {
            return Err(format!("{here}: erase=\"keep\" needs why the rows stay, such as reason=\"tax law\""));
        }
        (Mode::Delete | Mode::Blank, false) => return Err(format!("{here}: reason= goes with erase=\"keep\" only")),
        _ => {}
    }
    if owner.mode == Mode::Blank && (!field.nullable || model.key == owner.field) {
        return Err(format!("{here}: erase=\"blank\" empties this field, so it needs `| None` and is not the key"));
    }
    Ok(())
}

fn check_personal(catalog: &Catalog, marks: &Marks, id: ModelId, field: FieldId) -> Result<(), String> {
    let model = catalog.model(id);
    let found = model.field(field);
    let here = format!("{}.{}", model.name, found.name);
    if marks.owners.get(&id).is_none_or(|owners| owners[0].mode != Mode::Blank) {
        return Err(format!("{here}: Personal() fields are emptied by erase=\"blank\"; {} has no Person() of that kind", model.name));
    }
    let needed = [Some(model.key), model.tenant, model.deleted, model.version];
    if needed.contains(&Some(field)) || found.made.is_some() || found.refers.is_some() {
        return Err(format!("{here} cannot be Personal(): the database or a reference needs it"));
    }
    if !found.nullable {
        return Err(format!("{here}: erase=\"blank\" empties it, so it needs `| None`"));
    }
    Ok(())
}

/// Every reference to a row of a person says what happens to it.
fn check_refs(catalog: &Catalog, marks: &Marks, id: ModelId, model: &Model) -> Result<(), String> {
    let mine = marks.owners.get(&id);
    for (at, field) in model.fields.iter().enumerate() {
        let Some(found) = field.refers else { continue };
        let Some(theirs) = marks.owners.get(&found.model) else { continue };
        if found.on_delete == OnDelete::SetNull {
            continue;
        }
        let here = format!("{}.{}", model.name, field.name);
        let other = &catalog.model(found.model).name;
        let link = mine.and_then(|owners| owners.iter().find(|owner| usize::from(owner.field.0) == at));
        match link {
            None => {
                return Err(format!(
                    "{here} points to {other}, which is personal data. Add Person(erase=...) to it, or on_delete=\"set_null\""
                ));
            }
            Some(link) if theirs[0].mode == Mode::Delete && link.mode != Mode::Delete => {
                return Err(format!(
                    "{here}: {other} rows are deleted, so these cannot stay. Use erase=\"delete\", or on_delete=\"set_null\""
                ));
            }
            Some(_) => {}
        }
    }
    Ok(())
}

fn circle(catalog: &Catalog, marks: &Marks, id: ModelId, above: &mut Vec<ModelId>) -> Result<(), String> {
    if above.contains(&id) {
        return Err(format!(
            "{}: Person() references go in a circle. Break it with a set_null reference that has no Person()",
            catalog.model(id).name
        ));
    }
    above.push(id);
    let parents: BTreeSet<ModelId> =
        marks.owners[&id].iter().filter_map(|owner| parent(catalog, marks, id, owner.field)).collect();
    for next in parents {
        circle(catalog, marks, next, above)?;
    }
    above.pop();
    Ok(())
}

/// One way from a user id to a table: the `Person` fields, the one that holds the
/// user id first. Only after [`check`], which refuses circles.
pub(crate) type Path = Vec<(ModelId, FieldId)>;

pub(crate) fn paths(catalog: &Catalog, marks: &Marks) -> Result<Vec<Path>, String> {
    let mut all = Vec::new();
    for &id in marks.owners.keys() {
        all.extend(paths_of(catalog, marks, id, &mut 0)?);
        if all.len() > MOST_PATHS {
            break;
        }
    }
    if all.len() > MOST_PATHS {
        return Err(too_many());
    }
    Ok(all)
}

fn too_many() -> String {
    format!("the Person() marks give more than {MOST_PATHS} ways from a user to a table. Use fewer Person() references")
}

fn paths_of(catalog: &Catalog, marks: &Marks, id: ModelId, seen: &mut usize) -> Result<Vec<Path>, String> {
    let mut found = Vec::new();
    for owner in &marks.owners[&id] {
        let above = match parent(catalog, marks, id, owner.field) {
            Some(next) => paths_of(catalog, marks, next, seen)?,
            None => vec![Vec::new()],
        };
        for mut path in above {
            path.push((id, owner.field));
            found.push(path);
            *seen += 1;
            if *seen > MOST_PATHS * MOST_PATHS {
                return Err(too_many());
            }
        }
    }
    Ok(found)
}
