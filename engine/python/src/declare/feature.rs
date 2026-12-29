//! `Feature`: a part of an app, with its units, services and limits.

use std::collections::HashMap;

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyTuple, PyType};

use super::marks::{ROLE, RoleMark, UNIT};
use super::tools::{module_of, own, type_name};
use crate::errors::stop;

/// Units and services that belong together. Every class of the package that
/// makes it belongs to it too.
#[pyclass(frozen, module = "vector2")]
pub(crate) struct Feature {
    #[pyo3(get)]
    pub name: String,
    /// The package (or the single file) that makes it.
    pub package: String,
    pub members: Py<PyTuple>,
    /// Modules that must be in use.
    pub needs: Vec<String>,
    /// Requests at the same time, over all its units.
    pub max_inflight: Option<usize>,
    /// `guards=` and `around=`, as written. `App` checks them.
    pub guards: Option<Py<PyAny>>,
    pub around: Option<Py<PyAny>>,
    /// `answer=`, as written.
    pub answer: Option<Py<PyAny>>,
    pub json_names: Option<String>,
}

#[pymethods]
impl Feature {
    #[new]
    #[pyo3(signature = (*members, needs = None, max_inflight = None, name = None, guards = None, around = None, answer = None, json_names = None))]
    #[allow(clippy::too_many_arguments)] // The keywords of `Feature`.
    fn new(
        members: &Bound<'_, PyTuple>,
        needs: Option<&Bound<'_, PyAny>>,
        max_inflight: Option<i64>,
        name: Option<String>,
        guards: Option<Py<PyAny>>,
        around: Option<Py<PyAny>>,
        answer: Option<Py<PyAny>>,
        json_names: Option<String>,
    ) -> PyResult<Self> {
        let globals = caller_globals(members.py())?;
        let module: String = match globals.get_item("__name__")? {
            Some(module) => module.extract()?,
            None => String::new(),
        };
        let package = module
            .strip_suffix(".feature")
            .unwrap_or(&module)
            .to_owned();
        let name = match name {
            Some(name) => name,
            // A script has no name of its own, so its file gives one.
            None if package == "__main__" => stem(&globals)?,
            None => package.rsplit('.').next().unwrap_or_default().to_owned(),
        };
        let word = |c: char| c.is_alphanumeric() || c == '_' || c == '-';
        if name.is_empty() || !name.chars().all(word) {
            stop!("Feature(name={name:?}): use letters, digits, _ or -");
        }
        if members.is_empty() {
            stop!("the feature {name} is empty. Give it its units: Feature(OrdersApi)");
        }
        for member in members.iter() {
            check_member(&name, &member)?;
        }
        let max_inflight = match max_inflight {
            Some(most) if most < 1 => stop!("the feature {name}: max_inflight must be 1 or more"),
            most => most.map(|most| most as usize),
        };
        Ok(Self {
            needs: names(&name, needs)?,
            members: members.clone().unbind(),
            max_inflight,
            name,
            package,
            guards,
            around,
            answer,
            json_names,
        })
    }

    fn __repr__(&self, py: Python<'_>) -> String {
        format!(
            "Feature({}, {} members)",
            self.name,
            self.members.bind(py).len()
        )
    }
}

/// A member is a `@unit` class or a `@service` class.
fn check_member(feature: &str, member: &Bound<'_, PyAny>) -> PyResult<()> {
    if !member.is_instance_of::<PyType>() {
        stop!(
            "the feature {feature}: {} is not a class. List @unit and @service classes.",
            member.repr()?
        );
    }
    let role: Option<RoleMark> = own(member, ROLE)?.map(|mark| mark.extract()).transpose()?;
    if own(member, UNIT)?.is_some() || role.is_some_and(|mark| mark.role == "service") {
        return Ok(());
    }
    stop!(
        "the feature {feature}: {} is not a @unit or a @service. A @repo or a @provider is not \
         listed: whoever asks for it brings it.",
        type_name(member)
    );
}

fn names(feature: &str, needs: Option<&Bound<'_, PyAny>>) -> PyResult<Vec<String>> {
    let Some(needs) = needs else {
        return Ok(Vec::new());
    };
    if !needs.is_instance_of::<PyTuple>() && !needs.is_instance_of::<PyList>() {
        stop!("the feature {feature}: needs takes a tuple, such as needs=(\"postgres\",)");
    }
    let mut found = Vec::new();
    for need in needs.try_iter()? {
        let Ok(need) = need?.extract::<String>() else {
            stop!("the feature {feature}: needs lists names of modules, such as \"postgres\"");
        };
        found.push(need);
    }
    Ok(found)
}

fn stem(globals: &Bound<'_, PyDict>) -> PyResult<String> {
    let file: Option<std::path::PathBuf> = match globals.get_item("__file__")? {
        Some(file) => file.extract()?,
        None => None,
    };
    let stem = file.as_deref().and_then(|file| file.file_stem());
    Ok(stem.map_or_else(|| "app".into(), |stem| stem.to_string_lossy().into_owned()))
}

/// The globals of the Python code that called into Rust. A function of Rust has
/// no frame, so the first one is the caller.
pub(crate) fn caller_globals(py: Python<'_>) -> PyResult<Bound<'_, PyDict>> {
    let frame = py.import("sys")?.call_method1("_getframe", (0,))?;
    Ok(frame.getattr("f_globals")?.cast_into::<PyDict>()?)
}

/// The features, the units and the services that features list.
type Read<'py> = (
    Features<'py>,
    Vec<Bound<'py, PyAny>>,
    Vec<Bound<'py, PyAny>>,
);

/// The features of one app, and which classes are theirs.
#[derive(Default)]
pub(crate) struct Features<'py> {
    pub list: Vec<Bound<'py, Feature>>,
    /// The classes that a feature lists, by address.
    members: HashMap<usize, u32>,
}

impl<'py> Features<'py> {
    /// Takes the arguments of `App` apart: the units in the order they are
    /// written, and the services that features list.
    pub fn read(arguments: &Bound<'py, PyTuple>) -> PyResult<Read<'py>> {
        let mut features = Self::default();
        for argument in arguments.iter() {
            let Ok(feature) = argument.cast_into::<Feature>() else {
                continue;
            };
            let new = feature.get();
            if let Some(other) = features.list.iter().find(|one| one.get().name == new.name) {
                stop!(
                    "two features are named {}: the one of {} and the one of {}. Give one of them \
                     name=.",
                    new.name,
                    other.get().package,
                    new.package
                );
            }
            features.list.push(feature);
        }
        let (mut units, mut services) = (Vec::new(), Vec::new());
        let mut at = 0;
        for argument in arguments.iter() {
            if !argument.is_instance_of::<Feature>() {
                // A @service beside the units is part of the app, as in a feature.
                // Anything else goes with the units, which says what is wrong with it.
                let role: Option<RoleMark> = match argument.is_instance_of::<PyType>() {
                    true => own(&argument, ROLE)?.map(|mark| mark.extract()).transpose()?,
                    false => None,
                };
                match role.is_some() && own(&argument, UNIT)?.is_none() {
                    true => services.push(argument),
                    false => units.push(argument),
                }
                continue;
            }
            let feature = features.list[at].clone();
            for member in feature.get().members.bind(arguments.py()).iter() {
                features.claim(at as u32, &member)?;
                match own(&member, UNIT)? {
                    Some(_) => units.push(member),
                    None => services.push(member),
                }
            }
            at += 1;
        }
        Ok((features, units, services))
    }

    fn claim(&mut self, feature: u32, member: &Bound<'py, PyAny>) -> PyResult<()> {
        let name = |at: u32| self.list[at as usize].get().name.as_str();
        if let Some(other) = self.by_package(&module_of(member))
            && other != feature
        {
            stop!(
                "the feature {} lists {}, which lies in the package of the feature {}. List it \
                 there.",
                name(feature),
                type_name(member),
                name(other)
            );
        }
        if let Some(other) = self.members.insert(member.as_ptr() as usize, feature) {
            let (first, second) = (
                self.list[other as usize].get(),
                self.list[feature as usize].get(),
            );
            stop!(
                "{} is listed more than once: by the feature {} and by the feature {}. Keep one.",
                type_name(member),
                first.name,
                second.name
            );
        }
        Ok(())
    }

    /// The feature that lists a class.
    pub fn listing(&self, class: &Bound<'py, PyAny>) -> Option<u32> {
        self.members.get(&(class.as_ptr() as usize)).copied()
    }

    /// The feature of a class: the one that lists it, else the one whose package
    /// holds its module.
    pub fn of(&self, class: &Bound<'py, PyAny>, module: &str) -> Option<u32> {
        self.listing(class).or_else(|| self.by_package(module))
    }

    /// Whether the module lies in the package of a feature.
    pub fn holds(&self, module: &str) -> bool {
        self.list.iter().any(|feature| {
            let package = &feature.get().package;
            let rest = module.strip_prefix(package.as_str());
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
        })
    }

    /// The longest package that holds the module. Two features made in one file
    /// own only what they list.
    fn by_package(&self, module: &str) -> Option<u32> {
        let mut best: Option<(usize, u32)> = None;
        let mut tied = false;
        for (at, feature) in self.list.iter().enumerate() {
            let package = &feature.get().package;
            let holds = module
                .strip_prefix(package.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'));
            if !holds {
                continue;
            }
            match best {
                Some((length, _)) if length > package.len() => {}
                Some((length, _)) if length == package.len() => tied = true,
                _ => {
                    best = Some((package.len(), at as u32));
                    tied = false;
                }
            }
        }
        best.filter(|_| !tied).map(|(_, at)| at)
    }
}
