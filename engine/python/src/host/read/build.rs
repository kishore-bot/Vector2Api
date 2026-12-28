//! From the described app to what its routes and modules run.

use pyo3::prelude::*;
use v2_inject::{Plan, Provider};

use crate::declare::{PyWorld, Tools};
use super::graph::{self, Wiring};
use super::routes::{self, Routes};
use super::work::{self, Work};
use super::world::Described;
use super::super::remote::Part;
use super::super::work::Runnable;

pub(super) struct Built<'t, 'py> {
    pub(super) world: PyWorld<'t, 'py>,
    pub(super) plan: Plan,
    pub(super) units: Vec<(Provider, Bound<'py, PyAny>)>,
    /// The feature of each unit.
    pub(super) unit_features: Vec<Option<u32>>,
    pub(super) routes: Routes,
    pub(super) work: Work,
    /// The `@on_success` methods.
    pub(super) afters: Vec<Runnable>,
}

pub(super) fn build<'t, 'py>(
    tools: &'t Tools<'py>,
    wiring: &Wiring<'_, 'py>,
    described: Described<'t, 'py>,
    replaced_some: bool,
    mut part: Option<&mut Part>,
) -> PyResult<Built<'t, 'py>> {
    let py = tools.py;
    let Wiring { flavor, access, folder, .. } = *wiring;
    let Described { mut world, providers, provide, replace, outer, wrappers, names_of, units } = described;
    let unit_features: Vec<_> = units.iter().map(|(unit, _)| unit.feature).collect();
    let inputs = graph::Inputs {
        providers,
        provide,
        replace,
        units: &units,
        outer: &outer,
        wrappers: &wrappers,
        names_of: &names_of,
    };
    let planned = graph::plan(tools, wiring, &mut world, inputs, part.as_deref_mut())?;
    let graph::Planned { plan, operations, collected, afters } = planned;
    let marks = (replaced_some, part.is_none());
    let mut routes = routes::routes(tools, &world, &plan, operations, &units, (folder, flavor), marks)?;
    // After the routes and the work: every rule must be asked by one of them.
    let made = work::Made { world: &world, plan: &plan, places: &routes.places };
    let at = (unit_features.as_slice(), folder);
    let work = work::works(py, &made, collected, access, part.as_deref(), &mut routes.compiled, at)?;
    let afters = work::afters(py, &made, afters, &units)?;
    Ok(Built { world, plan, units, unit_features, routes, work, afters })
}
