//! Rules for the tables of several owners in one database: the app, and each
//! module that keeps tables there.

use crate::error::{Error, Res};
use crate::model::{Catalog, ModelId};

/// What only the tables of modules start with.
const MODULE_PREFIX: &str = "v2_";

/// Without case: some databases take `V2_x` and `v2_x` for one name.
fn of_module(table: &str) -> bool {
    table.get(..MODULE_PREFIX.len()).is_some_and(|start| start.eq_ignore_ascii_case(MODULE_PREFIX))
}

/// Whether these are tables of the app. Only they have a policy of row security.
pub(crate) fn of_app(catalog: &Catalog) -> bool {
    catalog.models.iter().any(|model| !of_module(&model.table))
}

/// A module table starts with `v2_`, and no table of the app does.
pub(crate) fn names_fit(owner: &str, catalog: &Catalog) -> Res<()> {
    for model in &catalog.models {
        let marked = of_module(&model.table);
        let wrong = match (owner.is_empty(), marked) {
            (true, true) => "starts with v2_, which is kept for the tables of modules; rename it",
            (false, false) => "is a module table, so its name starts with v2_; rename it",
            _ => continue,
        };
        return Err(Error::new(
            owner_name(owner),
            format!("the table \"{}\" of the model {} {wrong}", model.table, model.name),
        ));
    }
    Ok(())
}

/// Two owners never have one table. The message names both.
pub(crate) fn no_table_twice(owner: &str, held: &Catalog, joining: &str, catalog: &Catalog) -> Res<()> {
    for model in &catalog.models {
        let same = held.models.iter().find(|other| other.table.eq_ignore_ascii_case(&model.table));
        if let Some(other) = same {
            return Err(Error::new(
                "database",
                format!(
                    "the table \"{}\" is the model {} of {} and the model {} of {}; rename one",
                    model.table,
                    other.name,
                    owner_name(owner),
                    model.name,
                    owner_name(joining)
                ),
            ));
        }
    }
    Ok(())
}

fn owner_name(owner: &str) -> String {
    if owner.is_empty() {
        "the app".to_owned()
    } else {
        format!("the module {owner}")
    }
}

/// One catalog of several. A link points to a model of its own owner, so it moves
/// by the number of models before that owner.
pub(crate) fn together<'a>(catalogs: impl Iterator<Item = &'a Catalog>) -> Catalog {
    let mut all = Catalog::default();
    for catalog in catalogs {
        let before = u16::try_from(all.models.len()).unwrap_or(u16::MAX);
        for model in &catalog.models {
            let mut model = model.clone();
            for field in &mut model.fields {
                if let Some(reference) = &mut field.refers {
                    reference.model = ModelId(reference.model.0.saturating_add(before));
                }
            }
            all.models.push(model);
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Field, FieldId, Kind, Model, OnDelete, Reference};

    fn catalog(table: &str, link: Option<u16>) -> Catalog {
        let refers = link.map(|model| Reference {
            model: ModelId(model),
            on_delete: OnDelete::Restrict,
        });
        let id = Field {
            name: "id".into(),
            kind: Kind::Uuid,
            nullable: false,
            made: None,
            default: None,
            refers,
            encrypted: false,
            searchable: false,
            max_bytes: 0,
            shape: None,
        };
        Catalog {
            models: vec![Model {
                name: "Row".into(),
                table: table.into(),
                fields: vec![id],
                key: FieldId(0),
                tenant: None,
                deleted: None,
                version: None,
                unique: Vec::new(),
                index: Vec::new(),
            }],
        }
    }

    #[test]
    fn only_a_module_table_starts_with_v2() {
        assert!(names_fit("", &catalog("tasks", None)).is_ok());
        assert!(names_fit("jobs", &catalog("v2_jobs", None)).is_ok());
        assert!(names_fit("", &catalog("V2_jobs", None)).is_err());
        assert!(names_fit("jobs", &catalog("jobs", None)).is_err());
    }

    #[test]
    fn one_table_of_two_owners_names_both() {
        let error = no_table_twice("jobs", &catalog("v2_a", None), "mail", &catalog("V2_A", None))
            .expect_err("the same table");
        assert!(error.message.contains("jobs") && error.message.contains("mail"));
        assert!(no_table_twice("jobs", &catalog("v2_a", None), "mail", &catalog("v2_b", None)).is_ok());
    }

    #[test]
    fn links_move_with_their_owner() {
        let all = together([catalog("a", None), catalog("v2_b", Some(0))].iter());
        assert_eq!(all.models[1].fields[0].refers.map(|link| link.model), Some(ModelId(1)));
    }
}
