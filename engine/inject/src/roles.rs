//! Who may ask whom. The order is unit -> service -> repo.

use v2_core::refuse;

use crate::NodeId;
use crate::graph::{Node, Result};
use crate::world::{Kind, Role};

/// Nothing asks for a unit, whoever it is.
pub(crate) fn not_a_unit(found: &Node, need: &str, place: &str) -> Result<()> {
    if found.provider.kind == Kind::Unit {
        refuse!(
            "{need}, but {} is a unit. A unit answers requests and nothing asks for one. Move \
             what you need from it into a @service class, and ask for that class at {place}.",
            found.title()
        );
    }
    Ok(())
}

/// A repo must not reach a service, not even through a `@provider` or a list:
/// that would be a hidden way around the order.
pub(crate) fn check(nodes: &[Node], joined: &[NodeId]) -> Result<()> {
    for &repo in joined {
        if nodes[repo].provider.role == Role::Repo {
            let mut seen = vec![false; nodes.len()];
            walk(nodes, repo, &mut vec![repo], &mut seen)?;
        }
    }
    Ok(())
}

/// `path` starts at the repo and ends at `node`.
fn walk(nodes: &[Node], node: NodeId, path: &mut Vec<NodeId>, seen: &mut [bool]) -> Result<()> {
    for need in &nodes[node].needs {
        let next = need.node;
        match nodes[next].provider.role {
            Role::Service => return refused(nodes, path, next),
            // Every repo is checked from its own start.
            Role::Repo => {}
            Role::Plain if !seen[next] => {
                seen[next] = true;
                path.push(next);
                walk(nodes, next, path, seen)?;
                path.pop();
            }
            Role::Plain => {}
        }
    }
    Ok(())
}

fn refused(nodes: &[Node], path: &[NodeId], service: NodeId) -> Result<()> {
    let repo = &nodes[path[0]].provider;
    let service = &nodes[service].provider.name;
    // A list is only a step in between. Its name says nothing.
    let through: Vec<&str> = path[1..]
        .iter()
        .map(|node| &nodes[*node].provider)
        .filter(|provider| provider.kind != Kind::List)
        .map(|provider| &*provider.name)
        .collect();
    let through = match through.is_empty() {
        true => String::new(),
        false => format!(" through {}", through.join(", ")),
    };
    let repo_name = &repo.name;
    refuse!(
        "{repo_name} at {origin} is a @repo, but it asks for the service {service}{through}. The \
         order is unit -> service -> repo: a repo only reads and writes data. Take that out of \
         {repo_name}, and write it in a service: `repo: {repo_name}` next to the call of {service}.",
        origin = repo.origin
    );
}
