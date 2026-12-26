//! The finished graph: what is made, in which order, and from what.

use v2_core::refuse;

use crate::NodeId;
use crate::graph::{CALLER, Node, Result};
use crate::world::{Found, Kind, Provider, Scope};

/// Where a value comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum From {
    /// The value that this step of the start made.
    App(u32),
    /// The value that this step of the same request made.
    Request(u32),
    /// The caller of the request.
    Caller,
}

/// Makes one value. Everything it needs exists by then.
#[derive(Debug, Clone)]
pub struct Step {
    pub provider: Provider,
    /// Passed when it is made. A list has no names.
    pub arguments: Vec<(String, From)>,
    /// Set on the value after it is made.
    pub attributes: Vec<(String, From)>,
}

/// What one handler needs from the graph.
#[derive(Debug, Clone, Default)]
pub struct Request {
    /// Made for each request, in this order. Closed in reverse.
    pub steps: Vec<Step>,
    /// One for each thing that was asked for.
    pub values: Vec<From>,
    /// A step has to be awaited, or closes something at the end.
    pub waits: bool,
}

pub struct Plan {
    /// Made once, in this order, before the application serves. Closed in reverse.
    pub start: Vec<Step>,
    nodes: Vec<Node>,
    /// The place of a node in `start`.
    places: Vec<Option<u32>>,
}

impl Plan {
    pub(crate) fn new(nodes: Vec<Node>, joined: &[NodeId]) -> Result<Self> {
        let mut plan = Self {
            start: Vec::new(),
            places: vec![None; nodes.len()],
            nodes,
        };
        for node in in_order(&plan.nodes, joined)? {
            if plan.nodes[node].provider.scope == Scope::App {
                let step = plan.step(node, &[]);
                plan.places[node] = Some(plan.start.len() as u32);
                plan.start.push(step);
            }
        }
        Ok(plan)
    }

    /// The steps for a handler that asked for these.
    pub fn request(&self, asked: &[NodeId]) -> Request {
        let order = in_order(&self.nodes, asked).expect("checked for circles at the start");
        let made: Vec<NodeId> = order
            .into_iter()
            .filter(|node| *node != CALLER && self.places[*node].is_none())
            .collect();
        let steps: Vec<Step> = made.iter().map(|node| self.step(*node, &made)).collect();
        Request {
            values: asked.iter().map(|node| self.from(*node, &made)).collect(),
            waits: steps.iter().any(|step| step.provider.waits),
            steps,
        }
    }

    /// The places that use a step of the start, for messages.
    pub fn used_by(&self, step: usize) -> &[String] {
        self.at(step).map_or(&[], |node| &node.used_by)
    }

    /// How a step of the start came into the application.
    pub fn found(&self, step: usize) -> Option<Found> {
        self.at(step).map(|node| node.found)
    }

    fn at(&self, step: usize) -> Option<&Node> {
        let node = self
            .places
            .iter()
            .position(|place| *place == Some(step as u32))?;
        self.nodes.get(node)
    }

    fn step(&self, node: NodeId, made: &[NodeId]) -> Step {
        let node = &self.nodes[node];
        let part = |argument: bool| {
            let needs = node.needs.iter().filter(|need| need.argument == argument);
            needs
                .map(|need| (need.name.clone(), self.from(need.node, made)))
                .collect()
        };
        Step {
            provider: node.provider.clone(),
            arguments: part(true),
            attributes: part(false),
        }
    }

    fn from(&self, node: NodeId, made: &[NodeId]) -> From {
        if node == CALLER {
            return From::Caller;
        }
        if let Some(place) = self.places[node] {
            return From::App(place);
        }
        let place = made.iter().position(|one| *one == node);
        From::Request(place.expect("in order, so already made") as u32)
    }
}

/// Everything that these need, then themselves. Refuses circles.
pub(crate) fn in_order(nodes: &[Node], wanted: &[NodeId]) -> Result<Vec<NodeId>> {
    fn visit(
        nodes: &[Node],
        node: NodeId,
        path: &mut Vec<NodeId>,
        done: &mut [bool],
        order: &mut Vec<NodeId>,
    ) -> Result<()> {
        if done[node] {
            return Ok(());
        }
        if let Some(start) = path.iter().position(|one| *one == node) {
            // A list is only a step in between. Its name says nothing.
            let circle = path[start..].iter().chain([&node]);
            let names: Vec<&str> = circle
                .map(|one| &nodes[*one].provider)
                .filter(|provider| provider.kind != Kind::List)
                .map(|provider| &*provider.name)
                .collect();
            refuse!(
                "these need each other in a circle: {}. Move the shared part into a third one.",
                names.join(" -> ")
            );
        }
        path.push(node);
        for need in &nodes[node].needs {
            visit(nodes, need.node, path, done, order)?;
        }
        path.pop();
        done[node] = true;
        order.push(node);
        Ok(())
    }

    let mut order = Vec::new();
    let mut done = vec![false; nodes.len()];
    for node in wanted {
        visit(nodes, *node, &mut Vec::new(), &mut done, &mut order)?;
    }
    Ok(order)
}
