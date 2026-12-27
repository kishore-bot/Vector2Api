//! What a report of the database says besides the rows: fields that look like a
//! person and have no mark, so nothing is forgotten in silence.

use crate::model::{Catalog, FieldId, ModelId};
use crate::person::marks::{Marks, Mode};

/// Field names that usually hold something of a person.
const LOOKS: [&str; 24] = [
    "user", "user_id", "owner", "owner_id", "author", "author_id", "created_by", "updated_by", "customer_id",
    "member_id", "person_id", "email", "email_address", "phone", "phone_number", "mobile", "first_name",
    "last_name", "full_name", "address", "birthday", "birth_date", "date_of_birth", "ip_address",
];

fn ids(catalog: &Catalog) -> impl Iterator<Item = (ModelId, &crate::model::Model)> {
    (0_u16..).map(ModelId).zip(&catalog.models)
}

/// A model without a mark: every field that looks like a person. A model that
/// `blank` keeps: those that it would leave.
pub(crate) fn warnings(catalog: &Catalog, marks: &Marks) -> Vec<String> {
    let mut found = Vec::new();
    for (id, model) in ids(catalog) {
        let owners = marks.owners.get(&id);
        if owners.is_some_and(|owners| owners[0].mode != Mode::Blank) {
            continue;
        }
        for (at, field) in (0_u16..).map(FieldId).zip(&model.fields) {
            let marked = owners.is_some_and(|owners| owners.iter().any(|owner| owner.field == at))
                || marks.personal.contains(&(id, at))
                || marks.not_personal.contains(&(id, at));
            if marked || model.tenant == Some(at) || !LOOKS.contains(&&*field.name) {
                continue;
            }
            let (name, field) = (&model.name, &field.name);
            found.push(match owners {
                Some(_) => format!(
                    "NOT COVERED: {name}.{field} looks personal and an erase leaves it. Mark it with Personal(), \
                     or NotPersonal()"
                ),
                None => format!(
                    "NOT COVERED: {name}.{field} looks personal and {name} has no Person() mark. Mark the user \
                     field with Person(erase=...), or this field with NotPersonal()"
                ),
            });
        }
    }
    found
}

/// What a report says when the database has no mark at all.
pub(crate) fn notes(marks: &Marks) -> Vec<String> {
    let none = "NOT COVERED: no model of the database has a Person() mark, so none of its tables is in this report.";
    marks.owners.is_empty().then(|| none.to_owned()).into_iter().collect()
}
