//! Objects that need each other in a circle. A list is only a step in between,
//! so the path goes straight to what is in it.

use std::collections::HashMap;

use v2_circles::{Found, Graph, Kind as Circle, Sure};

use crate::NodeId;
use crate::graph::Node;
use crate::world::Kind;

/// The circles among what the joined objects need, the shortest first. What a
/// module offers and nothing asks for is not looked at.
pub(crate) fn objects(nodes: &[Node], joined: &[NodeId]) -> Vec<Found> {
    let mut reached = vec![false; nodes.len()];
    let mut next = joined.to_vec();
    while let Some(node) = next.pop() {
        if !std::mem::replace(&mut reached[node], true) {
            next.extend(nodes[node].needs.iter().map(|need| need.node));
        }
    }
    let listed = |node: NodeId| nodes[node].provider.kind == Kind::List;
    // Added in the order of the nodes, so a path starts at the one that came first.
    let mut graph = Graph::default();
    let numbers: HashMap<NodeId, usize> = (0..nodes.len())
        .filter(|&node| reached[node] && !listed(node))
        .map(|node| (node, graph.add(&nodes[node].provider.name)))
        .collect();
    for (&node, &from) in (0..nodes.len()).filter_map(|node| numbers.get_key_value(&node)) {
        let name = &nodes[node].provider.name;
        let mut needs: Vec<(&str, NodeId)> = nodes[node]
            .needs
            .iter()
            .rev()
            .map(|need| (&*need.name, need.node))
            .collect();
        let mut lists = Vec::new();
        while let Some((asked, need)) = needs.pop() {
            if listed(need) {
                if !lists.contains(&need) {
                    lists.push(need);
                    needs.extend(nodes[need].needs.iter().rev().map(|one| (asked, one.node)));
                }
                continue;
            }
            let other = &nodes[need].provider.name;
            graph.edge(from, numbers[&need], Sure::Always, format!("{name}.{asked} asks {other}"));
        }
    }
    graph.found(Circle::Objects)
}
