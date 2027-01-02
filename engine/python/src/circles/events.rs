//! Events that may send each other and jobs that may start each other, in one
//! graph: `@listen(A)` in a method that may reach a `Send[B]` gives A -> B, and
//! a job, step or schedule that may add another job gives an edge to it. Both
//! only MAY happen, so these are warnings.
//!
//! What a method may reach is read in `reading.rs`. A job that adds itself, or a
//! saga that starts itself, is how one asks for the next page: it is not told.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use pyo3::prelude::*;
use v2_circles::{Graph, Kind as Circle, Sure};
use v2_inject::Step;
use v2_loader::Owned;

use super::reading::{At, Job, Jobs, Reach, at_of, class_of, uses};
use super::{Classes, warnings};
use crate::checking;
use crate::declare::{PyWorld, WorkArg, WorkMethod, place_of};

fn option<'m>(method: &'m WorkMethod, name: &str) -> Option<&'m str> {
    let found = method.info.options.iter().find(|(key, _)| key == name);
    found.and_then(|(_, value)| match value {
        Owned::Text(text) => Some(&**text),
        _ => None,
    })
}

/// The class that was injected into a method: two may have one name.
fn holder<'py>(world: &PyWorld<'_, 'py>, start: &[Step], method: &WorkMethod) -> Option<(At, Bound<'py, PyAny>)> {
    let at = at_of(&method.this)?;
    let step = match at {
        (true, number) => &start[number],
        (false, number) => &method.needs.steps[number],
    };
    Some((at, class_of(world, &step.provider)?))
}

fn jobs(world: &PyWorld<'_, '_>, start: &[Step], works: &[&WorkMethod]) -> Jobs {
    let mut jobs = Jobs::new();
    for method in works.iter().filter(|one| one.info.module == "jobs") {
        let Some((_, class)) = holder(world, start, method) else {
            continue;
        };
        let part = option(method, "part").unwrap_or_default();
        let name = &method.info.name;
        let node = match name.rsplit_once('.') {
            Some((saga, _)) if !part.is_empty() => saga,
            _ => name,
        };
        let key = (class.as_ptr() as usize, method.function.clone());
        jobs.insert(key, Job { node: node.to_owned(), step: part == "step" });
    }
    jobs
}

/// The nodes: events and jobs have names of their own, so two equal ones stay two.
#[derive(Default)]
struct Nodes {
    graph: Graph,
    jobs: HashMap<String, usize>,
    job_nodes: HashSet<usize>,
}

impl Nodes {
    fn job(&mut self, name: &str) -> usize {
        if let Some(&number) = self.jobs.get(name) {
            return number;
        }
        let number = self.graph.add(name);
        self.jobs.insert(name.to_owned(), number);
        self.job_nodes.insert(number);
        number
    }
}

/// `works`: the marked methods of the app; `classes` of the units and services.
pub(crate) fn events<'a, 'py>(
    world: &PyWorld<'_, 'py>,
    start: &[Step],
    works: impl Iterator<Item = &'a WorkMethod>,
    classes: &Classes<'py>,
    root: &Path,
) -> PyResult<()> {
    let works: Vec<&WorkMethod> = works.collect();
    let jobs = jobs(world, start, &works);
    let mut nodes = Nodes::default();
    for method in &works {
        // The event that starts a listener; None for a job.
        let event = match &*method.info.module {
            "events" => match option(method, "event") {
                Some(event) => Some(event),
                None => continue,
            },
            "jobs" => None,
            _ => continue,
        };
        let mut reach = Reach {
            world,
            start,
            request: &method.needs.steps,
            jobs: &jobs,
            seen: HashSet::new(),
            sends: Vec::new(),
            adds: Vec::new(),
        };
        let Some((this, class)) = holder(world, start, method) else {
            continue;
        };
        let mut given = HashMap::new();
        for one in &method.args {
            if let WorkArg::Injected(from) = &one.from
                && let Some(at) = at_of(from)
            {
                given.insert(one.name.bind(world.tools.py).to_string_lossy().into_owned(), at);
            }
        }
        let parameters: Vec<String> = given.keys().cloned().collect();
        let Some(used) = uses(&class, &method.function, &parameters)? else {
            continue;
        };
        reach.seen.insert((this, method.function.clone()));
        reach.follow(this, &given, &used)?;
        if reach.sends.is_empty() && reach.adds.is_empty() {
            continue;
        }
        let place = class.getattr(method.function.as_str()).ok().and_then(|member| {
            let (file, line, _) = place_of(&member, root)?;
            Some((file, line))
        });
        let name = &method.info.name;
        let own = jobs.get(&(class.as_ptr() as usize, method.function.clone()));
        let (from, start_of) = match (event, own) {
            (Some(event), _) => (nodes.graph.node(event), format!("{name} listens to {event} and")),
            (None, Some(job)) => (nodes.job(&job.node), name.clone()),
            (None, None) => continue,
        };
        for sent in &reach.sends {
            let to = nodes.graph.node(sent);
            nodes.graph.edge_at(from, to, Sure::May, format!("{start_of} may send {sent}"), place.clone());
        }
        for added in &reach.adds {
            let to = nodes.job(added);
            // Only a job can reach itself here.
            if from != to {
                nodes.graph.edge_at(from, to, Sure::May, format!("{start_of} may add {added}"), place.clone());
            }
        }
    }
    let Nodes { graph, job_nodes, .. } = nodes;
    let kind = |circle: &[usize]| match circle.iter().any(|node| job_nodes.contains(node)) {
        true => Circle::Jobs,
        false => Circle::Events,
    };
    let found = graph.found_each(kind);
    let drawn = match job_nodes.is_empty() {
        true => Circle::Events,
        false => Circle::Jobs,
    };
    checking::graph(drawn, graph);
    super::warn(warnings(found, classes, root));
    Ok(())
}
