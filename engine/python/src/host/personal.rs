//! `vector2 check` of an app with `userdata`: the fields that are named like a
//! person and have no mark. The module `db` says the same at the start, by the
//! same names (`v2-personal`) and rules; a check opens no module.

use std::path::Path;

use pyo3::prelude::*;
use v2_personal::looks_personal;
use v2_studio_format::{Fix, Level};

use crate::checking;
use crate::circles::{field_line, read_models};

/// Reports one warning for each such field of the models in the app's folder.
pub(crate) fn unmarked(py: Python<'_>, root: &Path) -> PyResult<()> {
    for model in read_models(py)? {
        let tenant: Option<String> = model.spec.getattr("tenant")?.extract()?;
        // How the model is erased, by its first `Person` field, and the fields
        // that have no mark.
        let mut erase: Option<String> = None;
        let mut open = Vec::new();
        for field in model.spec.getattr("fields")?.try_iter()? {
            let field = field?;
            let marks: Vec<(String, String, String)> = field.getattr("marks")?.extract()?;
            if let Some((_, how, _)) = marks.iter().find(|(word, _, _)| word == "person") {
                erase.get_or_insert_with(|| how.clone());
            }
            let name: String = field.getattr("name")?.extract()?;
            if marks.is_empty() && tenant.as_deref() != Some(&*name) && looks_personal(&name) {
                open.push(name);
            }
        }
        // A row that is deleted or kept as a whole leaves no field behind.
        if erase.as_deref().is_some_and(|how| how != "blank") {
            continue;
        }
        let table: String = model.spec.getattr("name")?.extract()?;
        for name in open {
            // A model of a package is not the developer's to change.
            let place = field_line(&model.class, &name, root)
                .filter(|(file, _)| Path::new(file).is_relative() && !file.contains("site-packages"));
            let Some((file, line)) = place else {
                continue;
            };
            report(&table, &name, erase.is_some(), file, line);
        }
    }
    Ok(())
}

/// `blanked`: the model has a `Person` mark that empties only the marked fields.
fn report(model: &str, field: &str, blanked: bool, file: String, line: u32) {
    let (text, why, first) = match blanked {
        true => (
            format!("{model}.{field} looks personal and an erase leaves it"),
            "\"blank\" empties only the Person field and the Personal() fields, so this value stays.",
            format!("Mark it: {field}: Annotated[TYPE | None, Personal()]"),
        ),
        false => (
            format!("{model}.{field} looks personal and {model} has no Person() mark"),
            "userdata finds the rows of a person by Person(), so this table is in no export and no erase.",
            format!("Mark the field of {model} that holds the user with Person(erase=...)"),
        ),
    };
    let second = format!("If {field} is nothing of a person, mark it with NotPersonal()");
    let mut one = checking::at(checking::problem("personal.unmarked", text), file, line, 1);
    one.level = Level::Warning;
    one.why = Some(why.to_owned());
    one.ideas = [first, second].map(|text| Fix { text, edits: Vec::new() }).into();
    one.fix = one.ideas.first().cloned();
    checking::report(one);
}
