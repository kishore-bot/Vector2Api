//! The `@db` functions and the models, read as the module `db` reads them at a
//! start: each function is traced with stand-ins, so no database is asked.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PySet, PyType, PyTuple};
use v2_studio_format::{Explain, Function, Place, Table};

use super::Made;
use super::nodes::{Graph, id, place};
use crate::checking;
use crate::declare::{module_of, type_name};
use crate::errors::StartupError;

/// A model with a rule of `only`, and the permissions that the rule is for.
pub(super) struct Ruled {
    pub model: String,
    pub table: String,
    pub permissions: Vec<String>,
}

pub(super) struct Db {
    pub id: String,
    pub at: Place,
    pub tables: Vec<String>,
    pub writes: bool,
    /// It uses a model that belongs to a tenant.
    pub tenant: bool,
    /// The error classes of the app that its checks raise.
    pub checks: Py<PyTuple>,
    pub ruled: Vec<Ruled>,
}

pub(super) struct Data<'py> {
    /// The app imports `vector2.db`; else there is nothing to read.
    used: bool,
    /// The permissions of each model with a rule, by the address of the model.
    rules: HashMap<usize, BTreeSet<String>>,
    /// By the address of the `Declared` object.
    read: HashMap<usize, Rc<Db>>,
    /// The first function that could not be traced.
    pub failed: Option<PyErr>,
    /// `vector2.db` words, when it is used.
    words: Option<Words<'py>>,
}

struct Words<'py> {
    declared_of: Bound<'py, PyAny>,
    trace: Bound<'py, PyAny>,
    encode: Bound<'py, PyModule>,
}

impl<'py> Data<'py> {
    pub fn read(made: &Made<'_, '_, 'py>, graph: &Graph<'py>) -> PyResult<Self> {
        let py = made.world.tools.py;
        let modules = py.import("sys")?.getattr("modules")?;
        let used = !modules.call_method1("get", ("vector2.db",))?.is_none();
        let mut data = Self { used, rules: HashMap::new(), read: HashMap::new(), failed: None, words: None };
        if !used {
            return Ok(data);
        }
        data.words = Some(Words {
            declared_of: py.import("vector2.db.load")?.getattr("_declared_of")?,
            trace: py.import("vector2.db.trace")?.getattr("trace")?,
            encode: py.import("vector2.db.encode")?,
        });
        if let Some(access) = made.access {
            data.rules_of(py, access)?;
        }
        // Every function of the app, also the ones that no way in reaches.
        for node in &graph.nodes {
            if let Some(class) = &node.class {
                for declared in data.declared(class)? {
                    data.function(made, class, node.feature.as_deref(), &declared)?;
                }
            }
        }
        Ok(data)
    }

    /// What was read of a `Declared` object. None: it could not be read.
    pub fn known(&self, declared: &Bound<'py, PyAny>) -> Option<Rc<Db>> {
        let found = self.read.get(&(declared.as_ptr() as usize))?;
        self.failed.is_none().then(|| found.clone())
    }

    /// The rules of `only`, read without loading them into the database module.
    fn rules_of(&mut self, py: Python<'py>, access: &Bound<'py, PyAny>) -> PyResult<()> {
        let found = py.import("vector2.roles._plan")?.call_method1("_row_rules", (access,))?;
        let read = py.import("vector2.db.rules")?.getattr("read")?;
        for (permission, classes) in found.cast_into::<PyDict>().map_err(PyErr::from)?.iter() {
            let permission: String = permission.extract()?;
            for class in classes.cast_into::<PyList>().map_err(PyErr::from)?.iter() {
                let model = read.call1((class,))?.getattr("model")?;
                self.rules.entry(model.as_ptr() as usize).or_default().insert(permission.clone());
            }
        }
        Ok(())
    }

    /// The `Declared` objects of a class and of its bases.
    fn declared(&self, class: &Bound<'py, PyAny>) -> PyResult<Vec<Bound<'py, PyAny>>> {
        // A provider function may give a type that is no class.
        let Some(words) = self.words.as_ref().filter(|_| class.is_instance_of::<PyType>()) else {
            return Ok(Vec::new());
        };
        let found = words.declared_of.call1(((class,),))?;
        let mut all = Vec::new();
        for one in found.try_iter()? {
            let one = one?;
            // The row loaders of the rules are made by the engine.
            if !one.getattr("name")?.extract::<String>()?.starts_with("_vector_row_") {
                all.push(one);
            }
        }
        Ok(all)
    }

    /// One function of a class. None when the app uses no database.
    pub fn function(
        &mut self,
        made: &Made<'_, '_, 'py>,
        class: &Bound<'py, PyAny>,
        feature: Option<&str>,
        declared: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Rc<Db>>> {
        if !self.used {
            return Ok(None);
        }
        let key = declared.as_ptr() as usize;
        if let Some(found) = self.read.get(&key) {
            return Ok(Some(found.clone()));
        }
        let name: String = declared.getattr("name")?.extract()?;
        if name.starts_with("_vector_row_") {
            return Ok(None);
        }
        let function = declared.getattr("function")?;
        let mut db = Db {
            id: format!("{}.{name}", id(feature, &type_name(class))),
            at: place(made, &function).unwrap_or_default(),
            tables: Vec::new(),
            writes: false,
            tenant: false,
            ruled: Vec::new(),
            checks: PyTuple::empty(made.world.tools.py).unbind(),
        };
        if let Err(error) = self.traced(made.world.tools.py, class, declared, &mut db) {
            // The start stops on it too, so `check` says it as an error.
            let mut reported = false;
            if let Err(error) = checking::keep(&mut reported, error, &function) {
                self.failed.get_or_insert(error);
            } else {
                self.failed.get_or_insert_with(|| StartupError::new_err(checking::REPORTED));
            }
        }
        let db = Rc::new(db);
        self.read.insert(key, db.clone());
        Ok(Some(db))
    }

    fn traced(
        &self,
        py: Python<'py>,
        class: &Bound<'py, PyAny>,
        declared: &Bound<'py, PyAny>,
        db: &mut Db,
    ) -> PyResult<()> {
        let Some(words) = &self.words else {
            return Ok(());
        };
        let mut plan = declared.getattr("plan")?;
        if plan.is_none() {
            // The functions that this one may call: same class, same database.
            let owner: String = declared.getattr("owner")?.extract()?;
            let database: Option<String> = declared.getattr("database")?.extract()?;
            let same = PyDict::new(py);
            for other in self.declared(class)? {
                if other.getattr("owner")?.extract::<String>()? == owner
                    && other.getattr("database")?.extract::<Option<String>>()? == database
                {
                    same.set_item(other.getattr("name")?, other.getattr("function")?)?;
                }
            }
            plan = words.trace.call1((declared.getattr("function")?, same))?;
        }
        db.writes = plan.getattr("writes")?.is_truthy()?;
        let checks = py.import("vector2.db.lower")?.call_method1("own_checks", (&plan,))?;
        db.checks = checks.cast_into::<PyTuple>().map_err(PyErr::from)?.unbind();
        let ids = words.encode.call_method0("Ids")?;
        words.encode.call_method1("plan", (&plan, &ids))?;
        db.tenant = words.encode.call_method1("uses_tenant", (&ids,))?.is_truthy()?;
        let mut tables = BTreeSet::new();
        for model in ids.getattr("seen")?.cast_into::<PySet>().map_err(PyErr::from)?.iter() {
            tables.insert(table_of(&model)?);
        }
        // What the function reads or changes. `add` asks no rule, so a model
        // that is only added to is not one that is seen.
        let seen = words.encode.call_method0("Ids")?;
        let add = py.import("vector2.db.steps")?.getattr("Add")?;
        for step in plan.getattr("steps")?.try_iter()? {
            let step = step?;
            if !step.is_instance(&add)? {
                words.encode.call_method1("_step", (step, &seen))?;
            }
        }
        for model in seen.getattr("seen")?.cast_into::<PySet>().map_err(PyErr::from)?.iter() {
            if let Some(permissions) = self.rules.get(&(model.as_ptr() as usize)) {
                db.ruled.push(Ruled {
                    model: type_name(&model),
                    table: table_of(&model)?,
                    permissions: permissions.iter().cloned().collect(),
                });
            }
        }
        db.ruled.sort_by(|a, b| a.model.cmp(&b.model));
        db.tables = tables.into_iter().collect();
        Ok(())
    }

    /// The models of the app and the functions, for the answer.
    pub fn tables(&self, made: &Made<'_, '_, 'py>, explain: &mut Explain) {
        let mut used: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for db in self.read.values() {
            for table in &db.tables {
                used.entry(table).or_default().insert(&db.id);
            }
            explain.functions.push(Function {
                id: db.id.clone(),
                at: db.at.clone(),
                tables: db.tables.clone(),
                writes: db.writes,
            });
        }
        explain.functions.sort_by(|a, b| a.id.cmp(&b.id));
        let by = |name: &str| used.get(name).map(|ids| ids.iter().map(|id| (*id).to_owned()).collect());
        if let Ok(models) = models(made) {
            for (name, feature, at) in models {
                let used_by = by(&name).unwrap_or_default();
                explain.tables.push(Table { name, feature, at, used_by });
            }
        }
        explain.tables.sort_by(|a, b| a.name.cmp(&b.name));
    }
}

fn table_of(model: &Bound<'_, PyAny>) -> PyResult<String> {
    model.getattr("__vector_model__")?.getattr("table")?.extract()
}

/// `(table, feature, place)` of each model that is written in the app's folder.
#[allow(clippy::type_complexity)] // Read once, by `tables`.
fn models(made: &Made<'_, '_, '_>) -> PyResult<Vec<(String, Option<String>, Option<Place>)>> {
    let py = made.world.tools.py;
    let modules = py.import("sys")?.getattr("modules")?;
    if modules.call_method1("get", ("vector2.db.model",))?.is_none() {
        return Ok(Vec::new());
    }
    let base = py.import("vector2.db.model")?.getattr("Model")?;
    let mut found = Vec::new();
    for model in base.call_method0("__subclasses__")?.try_iter()? {
        let model = model?;
        let file: String = match py.import("inspect")?.call_method1("getfile", (&model,)) {
            Ok(file) => file.extract()?,
            Err(_) => continue,
        };
        let inside = std::path::Path::new(&file).starts_with(made.folder) && !file.contains("site-packages");
        if !inside {
            continue;
        }
        let table: String = model.getattr("__vector_model__")?.getattr("table")?.extract()?;
        let feature = made.world.features.of(&model, &module_of(&model));
        let feature = super::nodes::feature_name(made, feature);
        found.push((table, feature, place(made, &model)));
    }
    Ok(found)
}
