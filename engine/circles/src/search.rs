//! The search. It knows only numbers.

use std::collections::{HashSet, VecDeque};

/// The shortest circle through each edge that no circle found before has used.
/// At most `most`. Each circle starts at its lowest node.
pub(crate) fn circles(nodes: usize, edges: &[(usize, usize)], most: usize) -> Vec<Vec<usize>> {
    let mut out = vec![Vec::new(); nodes];
    for (number, &(from, _)) in edges.iter().enumerate() {
        out[from].push(number);
    }
    let part = parts(&out, edges);
    let mut covered = HashSet::new();
    let mut found = Vec::new();
    // `came[node]`: the edge that the walk reached the node by.
    let mut came = vec![usize::MAX; nodes];
    let mut touched = Vec::new();
    for (number, &(from, to)) in edges.iter().enumerate() {
        if found.len() == most {
            break;
        }
        if part[from] != part[to] || covered.contains(&(from, to)) {
            continue;
        }
        let Some(mut circle) = back(&out, edges, &part, to, from, &mut came, &mut touched) else {
            continue;
        };
        circle.insert(0, number);
        let first = (0..circle.len()).min_by_key(|&at| edges[circle[at]].0).unwrap_or(0);
        circle.rotate_left(first);
        covered.extend(circle.iter().map(|&edge| edges[edge]));
        found.push(circle);
    }
    found.sort_by_key(|circle| (circle.len(), edges[circle[0]].0));
    found
}

/// The shortest way from `start` to `goal` inside their part, as edges. Empty
/// when they are one node.
fn back(
    out: &[Vec<usize>],
    edges: &[(usize, usize)],
    part: &[usize],
    start: usize,
    goal: usize,
    came: &mut [usize],
    touched: &mut Vec<usize>,
) -> Option<Vec<usize>> {
    if start == goal {
        return Some(Vec::new());
    }
    for node in touched.drain(..) {
        came[node] = usize::MAX;
    }
    let mut next = VecDeque::from([start]);
    while let Some(node) = next.pop_front() {
        for &edge in &out[node] {
            let to = edges[edge].1;
            if part[to] != part[start] || to == start || came[to] != usize::MAX {
                continue;
            }
            came[to] = edge;
            touched.push(to);
            if to == goal {
                let mut path = Vec::new();
                let mut at = goal;
                while at != start {
                    path.push(came[at]);
                    at = edges[came[at]].0;
                }
                path.reverse();
                return Some(path);
            }
            next.push_back(to);
        }
    }
    None
}

/// The strong part of each node (Tarjan, without recursion).
fn parts(out: &[Vec<usize>], edges: &[(usize, usize)]) -> Vec<usize> {
    const NEW: usize = usize::MAX;
    let nodes = out.len();
    let (mut index, mut low, mut part) = (vec![NEW; nodes], vec![0; nodes], vec![NEW; nodes]);
    let (mut stack, mut walk) = (Vec::new(), Vec::new());
    let (mut next, mut count) = (0, 0);
    for root in 0..nodes {
        if index[root] != NEW {
            continue;
        }
        walk.push((root, 0));
        while let Some(&mut (node, ref mut done)) = walk.last_mut() {
            if *done == 0 && index[node] == NEW {
                index[node] = next;
                low[node] = next;
                next += 1;
                stack.push(node);
            }
            if let Some(&edge) = out[node].get(*done) {
                *done += 1;
                let to = edges[edge].1;
                if index[to] == NEW {
                    walk.push((to, 0));
                } else if part[to] == NEW {
                    low[node] = low[node].min(index[to]);
                }
                continue;
            }
            walk.pop();
            if let Some(&(above, _)) = walk.last() {
                low[above] = low[above].min(low[node]);
            }
            if low[node] == index[node] {
                while let Some(member) = stack.pop() {
                    part[member] = count;
                    if member == node {
                        break;
                    }
                }
                count += 1;
            }
        }
    }
    part
}

#[cfg(test)]
mod tests {
    use super::circles;

    fn find(nodes: usize, edges: &[(usize, usize)]) -> Vec<Vec<usize>> {
        circles(nodes, edges, 20)
    }

    #[test]
    fn a_circle_starts_at_its_first_node() {
        assert_eq!(find(3, &[(2, 0), (0, 1), (1, 2)]), [vec![1, 2, 0]]);
    }

    #[test]
    fn a_circle_of_one() {
        assert_eq!(find(2, &[(0, 1), (1, 1)]), [vec![1]]);
    }

    #[test]
    fn a_diamond_has_no_circle() {
        assert!(find(4, &[(0, 1), (0, 2), (1, 3), (2, 3)]).is_empty());
    }

    #[test]
    fn two_circles_that_share_a_step() {
        // 0 -> 1 is in both.
        let found = find(4, &[(0, 1), (1, 2), (2, 0), (1, 3), (3, 0)]);
        assert_eq!(found, [vec![0, 1, 2], vec![0, 3, 4]]);
    }

    #[test]
    fn the_shortest_comes_first_and_once() {
        let edges = [(0, 1), (1, 2), (2, 0), (1, 0), (0, 1)];
        assert_eq!(find(3, &edges), [vec![0, 3], vec![0, 1, 2]]);
    }

    #[test]
    fn the_same_graph_gives_the_same_paths() {
        let edges = [(0, 1), (1, 2), (2, 0), (2, 1), (0, 0)];
        assert_eq!(find(3, &edges), find(3, &edges));
    }

    #[test]
    fn a_thousand_nodes_in_a_row() {
        let edges: Vec<_> = (0..1000).map(|at| (at, (at + 1) % 1000)).collect();
        assert_eq!(find(1000, &edges)[0].len(), 1000);
    }
}
