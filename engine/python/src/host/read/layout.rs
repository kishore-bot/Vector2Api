//! The features of the app, its shape, and the borders between them.

use std::collections::HashSet;
use std::path::PathBuf;

use pyo3::prelude::*;
use pyo3::types::PyTuple;
use v2_config::{Config, Shape};

use crate::checking;
use crate::circles;
use crate::declare::Features;
use crate::errors::{from_core, stop};
use super::listed;
use super::setup::{Setup, folder_of_caller};
use super::super::checks::check_borders;
use super::super::personal;
use super::super::remote::{self, Part};

pub(super) struct Layout<'py> {
    pub(super) features: Features<'py>,
    pub(super) units: Vec<Bound<'py, PyAny>>,
    pub(super) services: Vec<Bound<'py, PyAny>>,
    /// The classes that are beside the features, or named in `provide=`.
    pub(super) direct: HashSet<usize>,
    pub(super) shape: Shape,
    pub(super) part: Option<Part>,
    pub(super) apart: bool,
    pub(super) folder: PathBuf,
    /// Warnings about circles are for the developer only.
    pub(super) looking: bool,
}

pub(super) fn layout<'py>(
    arguments: &Bound<'py, PyTuple>,
    provide: Option<&Bound<'py, PyAny>>,
    setup: &mut Setup,
) -> PyResult<Layout<'py>> {
    let py = arguments.py();
    let Setup { flavor, config, modules, .. } = setup;
    let flavor = flavor.as_str();
    let (features, units, services) = Features::read(arguments)?;
    let beside = services.iter().filter(|one| features.listing(one).is_none());
    let named = listed(provide)?;
    let direct: HashSet<usize> = beside.chain(&named).map(|one| one.as_ptr() as usize).collect();
    // Read before the graph, which keeps the rules between features.
    let shape = config.shape().map_err(from_core)?;
    let shape = shape.unwrap_or(match features.list.is_empty() {
        true => Shape::Monolith,
        false => Shape::Modular,
    });

    let part = remote::part(config, shape, &features)?;
    if part.is_some() && !modules.as_ref().is_some_and(|plan| plan.uses("remote")) {
        stop!("a split app needs the module remote. Run: vector2 install remote");
    }
    check_needs(&features, config, part.as_ref())?;
    let apart = shape != Shape::Monolith;
    let folder = folder_of_caller(py)?;
    let looking = flavor == "dev" || checking::active();
    if looking && shape == Shape::Services {
        circles::services(&features, &config.services().map_err(from_core)?, &folder)?;
    }
    check_borders(py, &features, &folder, flavor, apart)?;
    // Before the models can stop the start, so that both are told.
    if checking::active() && modules.as_ref().is_some_and(|plan| plan.uses("userdata")) {
        personal::unmarked(py, &folder)?;
    }
    circles::models(py, &folder, looking)?;
    Ok(Layout { features, units, services, direct, shape, part, apart, folder, looking })
}

/// Every module that a feature needs is in `[modules] use`. A feature may also
/// name a feature whose contract it asks, which a split app requires.
fn check_needs(features: &Features<'_>, config: &mut Config, part: Option<&Part>) -> PyResult<()> {
    let used = config.module_names().map_err(from_core)?;
    for feature in &features.list {
        let feature = feature.get();
        if part.is_some_and(|part| !part.has(&feature.name)) {
            continue;
        }
        let other = |need: &String| features.list.iter().any(|one| one.get().name == *need);
        if let Some(need) = feature.needs.iter().find(|need| !used.contains(need) && !other(need)) {
            stop!(
                "the feature {} needs the module {need}, which is not in use. Run: vector2 \
                 install {need}",
                feature.name
            );
        }
    }
    Ok(())
}
