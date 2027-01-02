//! What `App` looks at beside the graph: the borders as text, and the guards and
//! arounds of the features.

use std::path::Path;

use pyo3::prelude::*;
use v2_studio_format::Level;

use crate::checking;
use crate::circles;
use crate::declare::{Chain, Contracts, Feature, Features, Tools, borders};
use crate::errors::stop;
use super::app::App;

/// The borders as text. It reads every file of the features, so only `dev` and
/// `vector2 check` look. The check collects what it finds and goes on.
pub(super) fn check_borders(
    py: Python<'_>,
    features: &Features<'_>,
    // The folder of the app.
    root: &Path,
    flavor: &str,
    apart: bool,
) -> PyResult<()> {
    if features.list.is_empty() || flavor != "dev" && !checking::active() {
        return Ok(());
    }
    let found = borders(py, features, root, apart)?;
    if checking::active() {
        found.into_iter().for_each(checking::report);
        return Ok(());
    }
    // A warning never stops.
    let (errors, warnings): (Vec<_>, Vec<_>) = found.into_iter().partition(|one| one.level == Level::Error);
    circles::warn(warnings);
    if errors.is_empty() {
        return Ok(());
    }
    let lines: Vec<String> = errors.iter().map(checking::line_of).collect();
    stop!(
        "the borders between features are broken:\n{}",
        lines.join("\n")
    );
}

pub(super) fn feature_chains<'py>(
    tools: &Tools<'py>,
    features: &Features<'py>,
) -> PyResult<Vec<Chain<'py>>> {
    let chain = |feature: &Bound<'py, Feature>| {
        let feature = feature.get();
        let py = tools.py;
        let guards = feature.guards.as_ref().map(|one| one.bind(py));
        let around = feature.around.as_ref().map(|one| one.bind(py));
        Chain::read(tools, &format!("the feature {}", feature.name), guards, around)
    };
    features.list.iter().map(chain).collect()
}

/// Guards and arounds belong to routes. A feature that others call by contract
/// would be open to them past its guards, so that is refused.
pub(super) fn refuse_hooked_contracts(
    contracts: &Contracts<'_>,
    features: &Features<'_>,
    chains: &[Chain<'_>],
) -> PyResult<()> {
    for given in contracts.values() {
        let Some(feature) = given.giver.feature else {
            continue;
        };
        if !chains[feature as usize].is_empty() {
            stop!(
                "the feature {} has guards= or around= and gives the contract {}. A contract call \
                 is not a route and would pass them by. Put guards= and around= on its units: \
                 @unit(guards=(...)), and check in the service what every caller must keep.",
                features.list[feature as usize].get().name,
                given.spec.name
            );
        }
    }
    Ok(())
}

impl App {
    /// Whether a start hook may not run beside another version of the app.
    pub(crate) fn starts_alone(&self) -> bool {
        self.hooks.iter().any(|hook| hook.starts && hook.alone)
    }

    /// `(number of the unit, method, name)` of each route that is open to
    /// everybody and has no `rate=`, for `vector2 check`.
    pub(crate) fn open_without_rate(&self) -> Vec<(usize, &str, &str)> {
        let routes = self.operations.iter().map(|(one, _)| &**one);
        let open = routes.filter(|one| one.public && one.rate.is_none());
        open.map(|one| (one.unit, one.function.as_str(), one.name.as_str())).collect()
    }
}

/// Logs what the rules of the flavor warn of, for `serve`: it has nobody before it, as
/// `run` has the command line. Gives the Python module that serves.
pub(super) fn said(py: Python<'_>, warnings: Vec<String>) -> PyResult<Bound<'_, PyModule>> {
    let serve = py.import("vector2._loop")?;
    let log = serve.getattr("log")?;
    for warning in warnings {
        log.call_method1("warning", (warning,))?;
    }
    Ok(serve)
}

/// One set of modules for each process: a second one would take the place of the
/// first, and the stop of one app would close the modules of the other.
pub(super) fn alone(open: bool) -> PyResult<()> {
    if open {
        stop!("another app with modules runs in this process. Stop it first, or start this one in a process of its own");
    }
    Ok(())
}
