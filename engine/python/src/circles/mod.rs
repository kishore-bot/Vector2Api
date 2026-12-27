//! Where the circles of an app go: their places, the comment that allows a
//! warning, and the start or `vector2 check` that they are told to.

mod events;
mod imports;
mod load;
mod models;
mod reading;
mod services;

use std::collections::HashMap;
use std::path::Path;

use pyo3::prelude::*;
use v2_circles::{Found, Graph, Kind, Sure, allowed};
use v2_inject::{From, Step};
use v2_studio_format::{Fix, Level, Problem};

use crate::checking;
use crate::declare::{place_of, type_name};
use crate::errors::stop;

pub(crate) use events::events;
pub(crate) use imports::{Imports, imports, running};
pub(crate) use load::import_circle;
pub(crate) use models::{field_line, models, read as read_models};
pub(crate) use reading::{Uses, class_of, uses};
pub(crate) use services::services;

/// What each value of the start takes, for `check --graph`.
pub(crate) fn objects(start: &[Step]) {
    if !checking::active() {
        return;
    }
    let mut graph = Graph::default();
    for step in start {
        graph.add(&step.provider.name);
    }
    for (number, step) in start.iter().enumerate() {
        for (_, from) in step.arguments.iter().chain(&step.attributes) {
            if let From::App(other) = from {
                graph.edge(number, *other as usize, Sure::Always, String::new());
            }
        }
    }
    checking::graph(Kind::Objects, graph);
}

/// The classes of the app by their name, to find where a step is written.
pub(crate) type Classes<'py> = HashMap<String, Bound<'py, PyAny>>;

pub(crate) fn classes<'a, 'py: 'a>(all: impl Iterator<Item = &'a Bound<'py, PyAny>>) -> Classes<'py> {
    // A provider may be a function, which has a name of its own.
    let name = |one: &Bound<'py, PyAny>| {
        let name = one.getattr("__name__").and_then(|name| name.extract::<String>());
        name.unwrap_or_else(|_| type_name(one))
    };
    all.map(|class| (name(class), class.clone())).collect()
}

/// Gives each step without a place the line of the class that its words start
/// with, such as `Orders` of `Orders.payments asks Payments`.
fn place(found: &mut Found, classes: &Classes<'_>, root: &Path) {
    for step in &mut found.steps {
        if step.at.is_some() {
            continue;
        }
        let name = step.what.split(['.', ' ']).next().unwrap_or_default();
        step.at = classes
            .get(name)
            .and_then(|class| place_of(class, root))
            .map(|(file, line, _)| (file, line));
    }
}

fn problem(found: &Found, level: Level) -> Problem {
    let mut one = checking::problem(found.kind.code(), found.text());
    if let Some((file, line)) = found.at() {
        one = checking::at(one, file.clone(), *line, 1);
    }
    one.level = level;
    one.why = Some(found.why().to_owned());
    let ideas = found.ideas().into_iter();
    one.ideas = ideas.map(|text| Fix { text, edits: Vec::new() }).collect();
    one.fix = one.ideas.first().cloned();
    one
}

/// Whether a comment on the line of a step, or on one of the three lines above
/// it, allows this circle and says why.
fn silenced(found: &Found, root: &Path) -> bool {
    let code = found.kind.code();
    found.steps.iter().filter_map(|step| step.at.as_ref()).any(|(file, line)| {
        let Ok(text) = std::fs::read_to_string(root.join(file)) else {
            return false;
        };
        let line = *line as usize;
        let first = line.saturating_sub(4);
        text.lines().skip(first).take(line - first).any(|one| allowed(one, code))
    })
}

/// Warnings. Only `dev` and `vector2 check` say them.
pub(crate) fn warn(found: Vec<Problem>) {
    for one in found {
        match checking::active() {
            true => checking::report(one),
            false => eprintln!("{}", checking::line_of(&one)),
        }
    }
}

/// The warnings that no comment allows.
fn warnings(found: Vec<Found>, classes: &Classes<'_>, root: &Path) -> Vec<Problem> {
    let placed = found.into_iter().map(|mut one| {
        place(&mut one, classes, root);
        one
    });
    placed
        .filter(|one| !silenced(one, root))
        .map(|one| problem(&one, Level::Warning))
        .collect()
}

/// Stops the start. No comment silences these.
pub(crate) fn refuse(mut found: Vec<Found>, classes: &Classes<'_>, root: &Path) -> PyResult<()> {
    if found.is_empty() {
        return Ok(());
    }
    for one in &mut found {
        place(one, classes, root);
        // For `check --graph`: what stops is not in the graph of a finished app.
        keep_circle(one);
    }
    let found: Vec<Problem> = found.iter().map(|one| problem(one, Level::Error)).collect();
    if checking::active() {
        found.into_iter().for_each(checking::report);
        stop!("{}", checking::REPORTED);
    }
    let lines: Vec<String> = found.iter().map(checking::line_of).collect();
    stop!("{}", lines.join("\n"));
}

fn keep_circle(found: &Found) {
    let mut graph = Graph::default();
    for step in &found.steps {
        let (from, to) = (graph.node(&step.from), graph.node(&step.to));
        graph.edge(from, to, Sure::Always, step.what.clone());
    }
    checking::graph(found.kind, graph);
}
