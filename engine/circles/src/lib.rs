//! One finder for every circle: a small graph, one search, one form of answer.
//!
//! The search is linear: it first splits the graph into its strong parts
//! (Tarjan), which is all it costs when there is no circle. Inside a part with a
//! circle it does one breadth-first walk for each circle that it reports, and it
//! reports a bounded number. So an app of 1,000 units takes a few milliseconds.

mod advice;
mod found;
mod mermaid;
mod search;

use std::collections::HashMap;

pub use found::{Found, Step, allowed};
pub use mermaid::mermaid;

/// The most circles of one graph that are told. The next run shows the rest.
pub const MOST: usize = 20;

/// What the nodes of a circle are, and so what breaks it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Objects,
    Features,
    Modules,
    Needs,
    Events,
    /// Jobs that may add each other, also by way of events.
    Jobs,
    Services,
    Imports,
    /// `Ref` fields that may not be empty.
    Models,
    /// `Ref` fields with `on_delete="cascade"`.
    Cascade,
}

impl Kind {
    /// The code of `vector2 check --json` and of `# vector2: allow`.
    pub fn code(self) -> &'static str {
        match self {
            Self::Objects => "circle.objects",
            Self::Features => "circle.features",
            Self::Modules => "circle.modules",
            Self::Needs => "circle.needs",
            Self::Events => "circle.events",
            Self::Jobs => "circle.jobs",
            Self::Services => "circle.services",
            Self::Imports => "circle.imports",
            Self::Models => "circle.models",
            Self::Cascade => "circle.cascade",
        }
    }
}

/// How sure an edge is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sure {
    Always,
    /// It may happen: a method that may send.
    May,
}

/// One step from a node to another.
#[derive(Debug, Clone)]
pub struct Edge {
    pub from: usize,
    pub to: usize,
    pub sure: Sure,
    /// What the step is, such as `Orders.payments asks Payments`.
    pub what: String,
    /// The file, from the folder of the app, and the line.
    pub at: Option<(String, u32)>,
}

/// A graph of one kind of thing.
#[derive(Debug, Clone, Default)]
pub struct Graph {
    names: Vec<String>,
    numbers: HashMap<String, usize>,
    edges: Vec<Edge>,
}

impl Graph {
    /// The number of the node with this name, made when it is new. Nodes made
    /// first come first in a path.
    pub fn node(&mut self, name: &str) -> usize {
        if let Some(&number) = self.numbers.get(name) {
            return number;
        }
        let number = self.add(name);
        self.numbers.insert(name.to_owned(), number);
        number
    }

    /// A new node, also when another one has this name.
    pub fn add(&mut self, name: &str) -> usize {
        self.names.push(name.to_owned());
        self.names.len() - 1
    }

    pub fn edge(&mut self, from: usize, to: usize, sure: Sure, what: String) {
        let at = None;
        self.edges.push(Edge { from, to, sure, what, at });
    }

    pub fn edge_at(&mut self, from: usize, to: usize, sure: Sure, what: String, at: Option<(String, u32)>) {
        self.edges.push(Edge { from, to, sure, what, at });
    }

    pub fn name(&self, node: usize) -> &str {
        &self.names[node]
    }

    pub fn names(&self) -> &[String] {
        &self.names
    }

    pub fn edges(&self) -> &[Edge] {
        &self.edges
    }

    /// The shortest circles, each once, the shortest first. A circle is the
    /// numbers of its edges, and starts at its node that was made first.
    pub fn circles(&self) -> Vec<Vec<usize>> {
        let ends: Vec<(usize, usize)> = self.edges.iter().map(|one| (one.from, one.to)).collect();
        search::circles(self.names.len(), &ends, MOST)
    }

    /// The circles as answers: the path, why it is bad and the ways out.
    pub fn found(&self, kind: Kind) -> Vec<Found> {
        let circles = self.circles();
        circles.iter().map(|circle| Found::of(self, kind, circle)).collect()
    }

    /// As `found`, for a graph of several kinds of things: `kind` is asked with
    /// the nodes of each circle.
    pub fn found_each(&self, kind: impl Fn(&[usize]) -> Kind) -> Vec<Found> {
        let told = self.circles().into_iter().map(|circle| {
            let nodes: Vec<usize> = circle.iter().map(|&edge| self.edges[edge].from).collect();
            Found::of(self, kind(&nodes), &circle)
        });
        told.collect()
    }
}
