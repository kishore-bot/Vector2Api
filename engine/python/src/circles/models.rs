//! Models that need each other. `Ref` fields that may all not be empty: no first
//! row can ever be added, so the start stops. A circle of `cascade` is a warning.
//!
//! The models are the subclasses of `vector2.db`'s `Model` that the import of the
//! app made. A model that is wrong in another way is left to the module `db`.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList};
use v2_circles::{Found, Graph, Kind, Sure};
use v2_studio_format::{Edit, Fix, Problem};

use super::{Classes, problem, refuse, silenced};
use crate::checking;
use crate::declare::{place_of, type_name};

pub(crate) struct Model<'py> {
    pub(crate) class: Bound<'py, PyAny>,
    pub(crate) spec: Bound<'py, PyAny>,
}

/// Stops on a circle of fields that may not be empty. `tell`: also say the
/// warnings, in `dev` and `vector2 check`.
pub(crate) fn models(py: Python<'_>, root: &Path, tell: bool) -> PyResult<()> {
    let models = read(py)?;
    if models.is_empty() {
        return Ok(());
    }
    let numbers: HashMap<usize, usize> = models
        .iter()
        .enumerate()
        .map(|(at, model)| (model.class.as_ptr() as usize, at))
        .collect();
    let (mut required, mut cascade) = (Graph::default(), Graph::default());
    // The class and field of each step, to find its line when it is in a circle.
    let mut fields = HashMap::new();
    for model in &models {
        let name = type_name(&model.class);
        required.add(&name);
        cascade.add(&name);
    }
    // Models whose key the app gives, so a first row can point at itself.
    let mut given = HashSet::new();
    for (from, model) in models.iter().enumerate() {
        let key: String = model.spec.getattr("key")?.extract()?;
        for field in model.spec.getattr("fields")?.try_iter()? {
            let field = field?;
            let name: String = field.getattr("name")?.extract()?;
            if name == key && field.getattr("kind")?.extract::<String>()? == "text" {
                given.insert(required.name(from).to_owned());
            }
            let target = field.getattr("refers")?;
            let Some(&to) = numbers.get(&(target.as_ptr() as usize)) else {
                continue;
            };
            let what = format!("{}.{name}", required.name(from));
            fields.entry(what.clone()).or_insert((from, name));
            if !field.getattr("nullable")?.is_truthy()? {
                required.edge(from, to, Sure::Always, what.clone());
            }
            // A tree that removes its own branches is what cascade is for.
            if from != to && field.getattr("on_delete")?.extract::<String>()? == "cascade" {
                cascade.edge(from, to, Sure::Always, what);
            }
        }
    }
    // Reading a file costs, so only the steps of a circle are looked up.
    let placed = |mut found: Vec<Found>| {
        for step in found.iter_mut().flat_map(|one| &mut one.steps) {
            if let Some((model, field)) = fields.get(&step.what) {
                step.at = field_line(&models[*model].class, field, root);
            }
        }
        found
    };
    let found = placed(required.found(Kind::Models));
    let hard = |one: &Found| one.steps.len() > 1 || !given.contains(&one.steps[0].from);
    let (stops, self_given): (Vec<Found>, Vec<Found>) = found.into_iter().partition(hard);
    let soft = placed(cascade.found(Kind::Cascade));
    checking::graph(Kind::Models, required);
    checking::graph(Kind::Cascade, cascade);
    if tell {
        let warnings = self_given.into_iter().chain(soft);
        let warnings = warnings.filter(|one| !silenced(one, root));
        super::warn(warnings.map(|one| warning(&one, root)).collect());
    }
    let classes: Classes<'_> = models
        .iter()
        .map(|model| (type_name(&model.class), model.class.clone()))
        .collect();
    refuse(stops, &classes, root)
}

/// A warning, with the one change that is safe to make for the developer: a
/// cascade turned into `restrict`.
fn warning(found: &Found, root: &Path) -> Problem {
    let mut one = problem(found, v2_studio_format::Level::Warning);
    if found.kind != Kind::Cascade {
        return one;
    }
    let edit = found.steps.last().and_then(|step| step.at.as_ref()).and_then(|(file, line)| {
        let text = std::fs::read_to_string(root.join(file)).ok()?;
        let text = text.lines().nth(*line as usize - 1)?;
        let start = text.find("\"cascade\"")?;
        let column = text[..start].chars().count() as u32 + 1;
        Some(Edit {
            file: file.clone(),
            line: *line,
            column,
            end_line: *line,
            end_column: column + "\"cascade\"".len() as u32,
            new_text: "\"restrict\"".into(),
        })
    });
    if let (Some(edit), Some(first)) = (edit, one.ideas.first_mut()) {
        first.edits.push(edit);
        let first: &Fix = first;
        one.fix = Some(first.clone());
    }
    one
}

/// Every model class that exists, in the order they were made.
pub(crate) fn read(py: Python<'_>) -> PyResult<Vec<Model<'_>>> {
    let modules = py.import("sys")?.getattr("modules")?;
    let modules = modules.cast::<PyDict>()?;
    // An app without models pays nothing.
    let Some(module) = modules.get_item("vector2.db.model")? else {
        return Ok(Vec::new());
    };
    let spec_of = py.import("vector2.db.schema")?.getattr("spec_of")?;
    let mut next = vec![module.getattr("Model")?];
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    let mut at = 0;
    while at < next.len() {
        let below = next[at].call_method0("__subclasses__")?;
        at += 1;
        for class in below.cast::<PyList>()? {
            if !seen.insert(class.as_ptr() as usize) {
                continue;
            }
            if held(modules, &class)? && let Ok(spec) = spec_of.call1((&class,)) {
                found.push(Model { class: class.clone(), spec });
            }
            next.push(class);
        }
    }
    Ok(found)
}

/// Whether the class is still the one that its module holds under its name. A
/// class that is left over from a module that is gone is not of this app.
fn held(modules: &Bound<'_, PyDict>, class: &Bound<'_, PyAny>) -> PyResult<bool> {
    let Some(module) = modules.get_item(class.getattr("__module__")?)? else {
        return Ok(false);
    };
    let name: String = class.getattr("__name__")?.extract()?;
    Ok(module.getattr_opt(name.as_str())?.is_some_and(|one| one.is(class)))
}

/// The line of a field in the class that writes it.
pub(crate) fn field_line(class: &Bound<'_, PyAny>, field: &str, root: &Path) -> Option<(String, u32)> {
    let (file, start, _) = place_of(class, root)?;
    let text = std::fs::read_to_string(root.join(&file)).ok()?;
    let written = |line: &str| {
        let rest = line.trim_start().strip_prefix(field);
        rest.is_some_and(|rest| rest.trim_start().starts_with(':'))
    };
    let below = text.lines().skip(start as usize - 1).position(written);
    Some((file, below.map_or(start, |below| start + below as u32)))
}
