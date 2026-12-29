//! The graphs as Mermaid, for `vector2 check --graph`.

use std::collections::HashSet;

use crate::{Graph, Kind, Sure};

/// One flowchart with a block for each graph that has edges. A step of a circle
/// is drawn thick and marked, a step that only may happen is dotted.
pub fn mermaid(graphs: &[(Kind, Graph)]) -> String {
    let mut text = String::from("flowchart LR\n");
    for (number, (kind, graph)) in graphs.iter().enumerate() {
        if graph.edges().is_empty() {
            continue;
        }
        let in_circle: HashSet<usize> = graph.circles().into_iter().flatten().collect();
        let name = kind.code().trim_start_matches("circle.");
        text += &format!("  subgraph {name}\n");
        for (at, label) in graph.names().iter().enumerate() {
            let label = label.replace('"', "'");
            text += &format!("    n{number}_{at}[\"{label}\"]\n");
        }
        for (at, edge) in graph.edges().iter().enumerate() {
            let arrow = match (in_circle.contains(&at), edge.sure) {
                (true, _) => "== circle ==>",
                (false, Sure::May) => "-.->",
                (false, Sure::Always) => "-->",
            };
            text += &format!("    n{number}_{} {arrow} n{number}_{}\n", edge.from, edge.to);
        }
        text += "  end\n";
    }
    text
}

#[cfg(test)]
mod tests {
    use super::mermaid;
    use crate::{Graph, Kind, Sure};

    #[test]
    fn a_circle_is_marked() {
        let mut graph = Graph::default();
        let (a, b, c) = (graph.node("A"), graph.node("B"), graph.node("C"));
        graph.edge(a, b, Sure::Always, String::new());
        graph.edge(b, a, Sure::Always, String::new());
        graph.edge(b, c, Sure::May, String::new());
        let text = mermaid(&[(Kind::Objects, graph)]);
        assert!(text.contains("n0_0 == circle ==> n0_1"), "{text}");
        assert!(text.contains("n0_1 -.-> n0_2"), "{text}");
    }
}
