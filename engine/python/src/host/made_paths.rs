//! Paths that a module makes at the start (`paths = "NAME.paths/1"`), such as one
//! for each service of an app. The service gets no arguments, answers at once, and
//! gives a list of `[method, path, service, [[key, value]...]]`. They are read and
//! checked as `[[routes]]` of module.toml are.

use std::sync::Arc;

use pyo3::prelude::*;
use v2_abi::{Cell, Value, shape};
use v2_loader::{Set, WebRoute, made_routes};

use super::app::App;
use super::doors::check_web;
use super::modules::Plan;
use crate::errors::{StartupError, stop};

/// The routes of the module.toml files and the made ones, checked together.
pub(super) fn all(app_of: &App, plan: &Plan, set: &Arc<Set>) -> PyResult<Vec<WebRoute>> {
    let mut routes = plan.web_routes().to_vec();
    let fixed = routes.len();
    for (module, service, gives) in plan.path_services() {
        routes.extend(made(set, module, service, gives)?);
    }
    if routes.len() > fixed {
        let paths: Vec<_> = app_of
            .operations
            .iter()
            .map(|(one, _)| (&one.method, one.path.as_str(), one.name.as_str()))
            .collect();
        check_web(&routes, &paths, app_of.tokens.is_empty() && plan.auth().is_empty())?;
    }
    Ok(routes)
}

fn made(set: &Arc<Set>, module: &str, service: &str, gives: &[String]) -> PyResult<Vec<WebRoute>> {
    let failed = |why: String| StartupError::new_err(format!("the paths of {module}: {why}"));
    let target = set.target_of(module, service).map_err(|error| failed(error.to_string()))?;
    let none = Cell::list(&[]).unwrap_or(Cell::NULL);
    let answer = set.call_now(target, &none).map_err(|error| failed(error.to_string()))?;
    let odd = || failed(format!("{service} answered in an unknown form"));
    if answer.shape != shape::CELL {
        return Err(odd());
    }
    let Value::List(rows) = answer.cell() else { return Err(odd()) };
    let mut tables = Vec::with_capacity(rows.len());
    for row in rows {
        let Value::List([method, path, service, options]) = row.get() else { return Err(odd()) };
        let mut table = toml::Table::new();
        for (key, value) in [("method", method), ("path", path), ("service", service)] {
            table.insert(key.into(), toml_of(value.get()).ok_or_else(odd)?);
        }
        let Value::List(options) = options.get() else { return Err(odd()) };
        for pair in options {
            let Value::List([key, value]) = pair.get() else { return Err(odd()) };
            let Value::Text(key) = key.get() else { return Err(odd()) };
            table.insert(key.into(), toml_of(value.get()).ok_or_else(odd)?);
        }
        tables.push(toml::Value::Table(table));
    }
    let mut routes = made_routes(tables, module, gives).map_err(|error| failed(error.to_string()))?;
    for route in &mut routes {
        // The workers agree on shared counters before the first one asks.
        if route.rate.is_some() || route.mount.is_some() {
            stop!("the paths of {module}: a made path has no rate and no mount. Put it in module.toml.");
        }
        route.module = module.to_owned();
    }
    Ok(routes)
}

fn toml_of(value: Value<'_>) -> Option<toml::Value> {
    Some(match value {
        Value::Bool(value) => toml::Value::Boolean(value),
        Value::Int(value) => toml::Value::Integer(value),
        Value::Text(value) => toml::Value::String(value.to_owned()),
        Value::List(items) => {
            toml::Value::Array(items.iter().map(|item| toml_of(item.get())).collect::<Option<_>>()?)
        }
        _ => return None,
    })
}
