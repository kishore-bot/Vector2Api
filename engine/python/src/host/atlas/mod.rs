//! What the app is made of, for `vector2 explain` and `vector2 check`: built
//! once, from what the engine read, while the app is made, and only in those two
//! commands. No module is opened, so no database is.

mod database;
mod events;
mod nodes;
mod routes;
mod schema;
mod speed;
mod walk;
mod ways;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use pyo3::prelude::*;
use v2_config::Shape;
use v2_inject::{Provider, Step};
use v2_studio_format::{Explain, FORMAT};

use super::make::Maker;
use super::modules::Plan;
use super::work::Runnable;
use crate::declare::{Operation, PyWorld};

/// Set by `explain` and `check`, before the app is imported.
static WANTED: AtomicBool = AtomicBool::new(false);

pub(crate) fn want() {
    WANTED.store(true, Relaxed);
}

pub(super) fn wanted() -> bool {
    WANTED.load(Relaxed)
}

/// What `App` knows while it is made.
pub(super) struct Made<'a, 't, 'py> {
    pub world: &'a PyWorld<'t, 'py>,
    pub start: &'a [Step],
    pub units: &'a [(Provider, Bound<'py, PyAny>)],
    pub operations: &'a [(Arc<Operation>, Arc<[Maker]>)],
    pub works: &'a [Runnable],
    pub modules: Option<&'a Plan>,
    /// The `Access` of the app, when it has rules with `only`.
    pub access: Option<&'a Bound<'py, PyAny>>,
    pub shape: Shape,
    pub folder: &'a Path,
    /// The name of the app.
    pub name: String,
    /// The brokers that receive from others.
    pub receivers: Vec<String>,
}

/// The whole answer of `explain`. A part that cannot be read says why in
/// `error`, so that `check` goes on.
pub(super) fn build(made: &Made<'_, '_, '_>) -> Explain {
    let mut explain = Explain {
        format: FORMAT,
        app: made.name.clone(),
        shape: made.shape.name().into(),
        ..Explain::default()
    };
    if let Err(error) = fill(made, &mut explain) {
        let text = error.value(made.world.tools.py).to_string();
        explain.error = Some(v2_config::redact::redact(&text).into_owned());
    }
    explain
}

fn fill(made: &Made<'_, '_, '_>, explain: &mut Explain) -> PyResult<()> {
    let mut graph = nodes::Graph::of(made)?;
    events::declared(made, explain);
    let mut data = database::Data::read(made, &graph)?;
    let mut walk = walk::Walk::new(made, &mut data);
    routes::routes(made, &mut graph, &mut walk, explain)?;
    ways::ways(made, &mut graph, &mut walk, explain)?;
    nodes::declared(made, &graph, explain)?;
    events::units(&graph, explain);
    data.tables(made, explain);
    explain.events.sort_by(|a, b| a.id.cmp(&b.id));
    if let Some(error) = data.failed.take() {
        return Err(error);
    }
    explain.open_reads.sort_by(|a, b| (&a.entry, &a.model, &a.through).cmp(&(&b.entry, &b.model, &b.through)));
    explain.open_reads.dedup_by(|a, b| (&a.entry, &a.model, &a.through) == (&b.entry, &b.model, &b.through));
    Ok(())
}
