//! Services of a split app that need each other: by `needs` of their features.
//! It is a warning: the calls go round only when a method calls back, and the
//! limit while the app runs stays.

use std::path::Path;

use pyo3::prelude::*;
use v2_circles::{Graph, Kind, Sure};
use v2_config::ServiceSettings;

use super::{Classes, warnings};
use crate::checking;
use crate::declare::Features;

pub(crate) fn services(features: &Features<'_>, services: &[ServiceSettings], root: &Path) -> PyResult<()> {
    let settings = std::fs::read_to_string(root.join("vector.toml")).unwrap_or_default();
    let line_of = |name: &str| {
        let header = format!("[services.{name}]");
        let at = settings.lines().position(|line| line.trim_start().starts_with(&header))?;
        Some(("vector.toml".to_owned(), at as u32 + 1))
    };
    let service_of = |feature: &str| {
        let holds = |one: &&ServiceSettings| one.features.iter().any(|name| name == feature);
        services.iter().find(holds).map(|one| &*one.name)
    };
    let mut graph = Graph::default();
    for service in services {
        graph.node(&service.name);
    }
    for feature in &features.list {
        let feature = feature.get();
        let Some(from) = service_of(&feature.name) else {
            continue;
        };
        for need in &feature.needs {
            let Some(to) = service_of(need).filter(|to| *to != from) else {
                continue;
            };
            let what = format!("{from} -> {to}: the feature {} needs {need}", feature.name);
            let (a, b) = (graph.node(from), graph.node(to));
            graph.edge_at(a, b, Sure::May, what, line_of(from));
        }
    }
    let found = graph.found(Kind::Services);
    checking::graph(Kind::Services, graph);
    super::warn(warnings(found, &Classes::new(), root));
    Ok(())
}
