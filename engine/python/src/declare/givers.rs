//! Who gives each contract: the services of the features, found without loading
//! anything.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyType};

use super::contract::{ContractSpec, check_service, contracts_in, is_contract};
use super::feature::Features;
use super::marks::{Flavors, PROVIDER, ROLE, RoleMark, UNIT};
use super::tools::{Tools, module_of, own, type_name};
use crate::checking;
use crate::errors::stop;

pub(crate) struct Giver<'py> {
    pub class: Bound<'py, PyAny>,
    pub feature: Option<u32>,
}

pub(crate) struct Given<'py> {
    pub spec: Arc<ContractSpec>,
    pub giver: Giver<'py>,
    /// The service that has it, when it is not this one.
    pub remote: Option<String>,
}

/// By the address of the contract class, which the graph keeps alive.
pub(crate) type Contracts<'py> = HashMap<usize, Given<'py>>;

struct Search<'a, 't, 'py> {
    tools: &'t Tools<'py>,
    features: &'a Features<'py>,
    flavor: &'a str,
    seen: HashSet<usize>,
    found: Vec<Bound<'py, PyAny>>,
    /// The modules where the units stand: an app without features has only these.
    beside: HashSet<String>,
}

impl<'py> Search<'_, '_, 'py> {
    /// Keeps a class that names a contract and may give it in this flavor.
    /// `listed`: the app passed it in, so it needs no `@service`.
    fn add(&mut self, class: &Bound<'py, PyAny>, listed: bool) -> PyResult<()> {
        if contracts_in(class)?.is_empty()
            || is_contract(class)?
            || !self.seen.insert(class.as_ptr() as usize)
        {
            return Ok(());
        }
        refuse_marks(class)?;
        let role: Option<RoleMark> = own(class, ROLE)?.map(|mark| mark.extract()).transpose()?;
        let used = match role {
            Some(role) => role.flavor.is_none_or(|flavors| match flavors {
                Flavors::One(name) => name == self.flavor,
                Flavors::Many(names) => names.iter().any(|name| name == self.flavor),
            }),
            None => listed,
        };
        if used {
            self.found.push(class.clone());
        }
        Ok(())
    }

    /// The services in the loaded modules of the packages of the features, and
    /// beside the units.
    fn loaded(&mut self) -> PyResult<()> {
        if self.features.list.is_empty() && self.beside.is_empty() {
            return Ok(());
        }
        let modules = self.tools.py.import("sys")?.getattr("modules")?;
        // A copy, because reading a module may add one.
        for (name, module) in modules.cast::<PyDict>()?.copy()?.iter() {
            let Ok(name) = name.extract::<String>() else {
                continue;
            };
            if !self.features.holds(&name) && !self.beside.contains(&name) {
                continue;
            }
            let Ok(names) = module.getattr("__dict__") else {
                continue;
            };
            for value in names.cast::<PyDict>()?.values() {
                if value.is_instance_of::<PyType>() && module_of(&value) == name {
                    self.add(&value, false)?;
                }
            }
        }
        Ok(())
    }

    fn feature_of(&self, class: &Bound<'py, PyAny>) -> Option<u32> {
        self.features.of(class, &module_of(class))
    }
}

/// Only a `@service` gives a contract.
pub(crate) fn refuse_marks(class: &Bound<'_, PyAny>) -> PyResult<()> {
    let role: Option<RoleMark> = own(class, ROLE)?.map(|mark| mark.extract()).transpose()?;
    let other = own(class, UNIT)?.is_some()
        || own(class, PROVIDER)?.is_some()
        || role.is_some_and(|role| role.role != "service");
    if other && !contracts_in(class)?.is_empty() {
        stop!(
            "{} names a contract as its base class, but only a @service gives one. Mark it \
             @service, or take the base class away.",
            type_name(class)
        );
    }
    Ok(())
}

/// The class of a source of `provide=` or `replace=`.
fn class_of<'py>(source: &Bound<'py, PyAny>) -> Bound<'py, PyAny> {
    match source.is_instance_of::<PyType>() {
        true => source.clone(),
        false => source.get_type().into_any(),
    }
}

/// Finds the one giver of each contract, and checks it. A replacement that
/// extends no service gives its contracts itself, so it moves to `provide`.
/// Also gives the services that such a replacement stands for: they are never
/// made just because their feature lists them.
pub(crate) fn find<'py>(
    tools: &Tools<'py>,
    features: &Features<'py>,
    flavor: &str,
    services: &[Bound<'py, PyAny>],
    units: &[Bound<'py, PyAny>],
    provide: &mut Vec<Bound<'py, PyAny>>,
    replace: &mut Vec<Bound<'py, PyAny>>,
) -> PyResult<(Contracts<'py>, Vec<Bound<'py, PyAny>>)> {
    let mut search = Search {
        tools,
        features,
        flavor,
        // A replacement is not a second giver of what it replaces.
        seen: replace
            .iter()
            .map(|one| class_of(one).as_ptr() as usize)
            .collect(),
        found: Vec::new(),
        beside: units.iter().map(module_of).collect(),
    };
    for service in services {
        search.add(service, false)?;
    }
    for source in provide.iter() {
        search.add(&class_of(source), true)?;
    }
    search.loaded()?;

    let mut givers: HashMap<usize, (Bound<'py, PyAny>, Vec<Giver<'py>>)> = HashMap::new();
    let mut give = |contract: Bound<'py, PyAny>, class: &Bound<'py, PyAny>, feature| {
        let entry = givers.entry(contract.as_ptr() as usize);
        let entry = entry.or_insert_with(|| (contract, Vec::new()));
        entry.1.push(Giver {
            class: class.clone(),
            feature,
        });
    };
    for class in &search.found {
        for contract in contracts_in(class)? {
            give(contract, class, search.feature_of(class));
        }
    }

    let mut kept = Vec::new();
    let mut replaced = Vec::new();
    for source in replace.drain(..) {
        let class = class_of(&source);
        let contracts = contracts_in(&class)?;
        let mut extends = false;
        for service in &search.found {
            extends |= class.cast::<PyType>()?.is_subclass(service)?;
        }
        for contract in &contracts {
            check_service(tools, contract, &class)?;
        }
        if extends || contracts.is_empty() {
            kept.push(source);
            continue;
        }
        refuse_marks(&class)?;
        for contract in contracts {
            let old = givers.remove(&(contract.as_ptr() as usize));
            let old = old.and_then(|(_, list)| list.into_iter().next());
            replaced.extend(old.as_ref().map(|old| old.class.clone()));
            let feature = old.map_or_else(|| search.feature_of(&class), |old| old.feature);
            let giver = Giver {
                class: class.clone(),
                feature,
            };
            givers.insert(contract.as_ptr() as usize, (contract, vec![giver]));
        }
        provide.push(source);
    }
    *replace = kept;
    // One that still gives another contract stays.
    replaced.retain(|class| {
        let mut givers = givers.values().flat_map(|(_, list)| list);
        !givers.any(|giver| giver.class.is(class))
    });
    provide.retain(|source| !replaced.iter().any(|class| class.is(source)));

    let mut found = Contracts::new();
    // `vector2 check` says what is wrong with every contract.
    let mut failed = false;
    for (key, (contract, list)) in givers {
        // The service is the line to change.
        let written = list.first().map_or_else(|| contract.clone(), |one| one.class.clone());
        match given(tools, contract, list) {
            Ok(given) => {
                found.insert(key, given);
            }
            Err(error) => checking::keep(&mut failed, error, &written)?,
        }
    }
    checking::stop_if(failed)?;
    Ok((found, replaced))
}

/// The one giver of one contract, checked.
fn given<'py>(
    tools: &Tools<'py>,
    contract: Bound<'py, PyAny>,
    mut list: Vec<Giver<'py>>,
) -> PyResult<Given<'py>> {
    if let [first, second, ..] = &list[..] {
        stop!(
            "two services give the contract {}: {} of {} and {} of {}. Keep one, or give \
             each its own flavor=.",
            type_name(&contract),
            type_name(&first.class),
            module_of(&first.class),
            type_name(&second.class),
            module_of(&second.class)
        );
    }
    let giver = list.pop().expect("one was added");
    check_service(tools, &contract, &giver.class)?;
    let spec = Arc::new(ContractSpec::read(tools, &contract)?);
    Ok(Given {
        spec,
        giver,
        remote: None,
    })
}
