//! What is read before the application: its flavor, settings, modules and
//! who its callers are.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;

use pyo3::prelude::*;
use pyo3::types::PyDict;
use v2_config::{Config, FLAVOR_VARIABLE};

use crate::declare::caller_globals;
use crate::errors::{from_core, stop};
use crate::values::Caller;
use super::super::app::SEALED;
use super::super::modules;

pub(super) struct Setup {
    pub(super) flavor: String,
    pub(super) config: Config,
    pub(super) modules: Option<modules::Plan>,
    pub(super) tokens: Vec<(String, Caller)>,
    pub(super) has_callers: bool,
}

pub(super) fn setup(py: Python<'_>, config: Option<&str>, tokens: Option<&Bound<'_, PyDict>>) -> PyResult<Setup> {
    let flavor = std::env::var(FLAVOR_VARIABLE).unwrap_or_else(|_| "dev".into());
    let config = match config {
        Some(text) => Config::of_text(text, &flavor),
        None => Config::open(&folder_of_caller(py)?, &flavor, SEALED.load(Relaxed)),
    };
    let mut config = config.map_err(from_core)?;
    // Before the graph: the modules add their objects to it.
    let modules = modules::Plan::read(py, &mut config)?;
    let tokens = read_tokens(tokens, &flavor)?;
    let auth_module = modules.as_ref().and_then(|plan| plan.auth().first());
    if let Some((module, _)) = auth_module
        && !tokens.is_empty()
    {
        stop!(
            "tokens= and the module {module} both say who a caller is. Remove tokens=, or remove \
             {module} from [modules] use."
        );
    }
    let has_callers = !tokens.is_empty() || auth_module.is_some();
    Ok(Setup { flavor, config, modules, tokens, has_callers })
}

fn read_tokens(
    tokens: Option<&Bound<'_, PyDict>>,
    flavor: &str,
) -> PyResult<Vec<(String, Caller)>> {
    let mut known = Vec::new();
    for (token, caller) in tokens.into_iter().flatten() {
        known.push((token.extract()?, caller.cast::<Caller>()?.get().clone()));
    }
    if !known.is_empty() && flavor != "dev" {
        stop!("Remove the fixed tokens. They are for dev only.");
    }
    Ok(known)
}

/// The folder of the file that creates the app, wherever that is run from.
pub(super) fn folder_of_caller(py: Python<'_>) -> PyResult<PathBuf> {
    let file = caller_globals(py)?.get_item("__file__")?;
    let file: Option<PathBuf> = file.map(|file| file.extract()).transpose()?.flatten();
    let folder = file
        .as_deref()
        .and_then(Path::parent)
        .map(Path::to_path_buf);
    Ok(folder.unwrap_or_default())
}
