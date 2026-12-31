//! The order in which modules open: every module after the ones it needs. A need
//! is a module name, or a service that some module in use gives. A module without
//! a library is never opened, so it is not in the order; a need that names it is met.
//! The modules that give the services of `uses` come first too.

use v2_circles::{Graph, Kind, Sure};

use crate::error::LoadError;
use crate::library::Loaded;

/// Indexes of the modules that open, in the order to open them. `uses` names for
/// each module the modules that give what it uses.
///
/// # Errors
/// A need that no module gives, a name listed twice, or a circle of needs.
pub(crate) fn open_order(modules: &[Loaded], uses: &[Vec<usize>]) -> Result<Vec<usize>, LoadError> {
    for (at, module) in modules.iter().enumerate() {
        if modules[..at]
            .iter()
            .any(|other| other.manifest.name == module.manifest.name)
        {
            return Err(LoadError::Twice {
                name: module.manifest.name.clone(),
            });
        }
    }
    let mut needs_of: Vec<Vec<usize>> = vec![Vec::new(); modules.len()];
    for (at, module) in modules.iter().enumerate() {
        // A module without a library is not opened, but what it needs must be in use.
        let mut found = uses.get(at).cloned().unwrap_or_default();
        for need in &module.manifest.needs {
            // The engine's own services need no module to give them.
            if crate::doors::number_of(need).is_some() {
                continue;
            }
            if need.contains('/') {
                let providers: Vec<usize> = (0..modules.len())
                    .filter(|&other| modules[other].services.contains(need))
                    .collect();
                if providers.is_empty() {
                    return Err(LoadError::Needs {
                        name: module.manifest.name.clone(),
                        need: need.clone(),
                    });
                }
                found.extend(providers);
            } else {
                let named = modules
                    .iter()
                    .position(|other| other.manifest.name == *need)
                    .ok_or_else(|| LoadError::Needs {
                        name: module.manifest.name.clone(),
                        need: need.clone(),
                    })?;
                // A module without a library is met by its name, and is not opened.
                if modules[named].module.is_some() {
                    found.push(named);
                }
            }
        }
        // Only the modules that open count for the order.
        found.retain(|&need| modules[need].module.is_some() && need != at);
        needs_of[at] = found;
    }
    // Kahn's algorithm, taking the lowest index first so the order is stable.
    let libraries: Vec<usize> = (0..modules.len())
        .filter(|&at| modules[at].module.is_some())
        .collect();
    let mut opened = vec![false; modules.len()];
    let mut order = Vec::with_capacity(libraries.len());
    while order.len() < libraries.len() {
        let next = libraries
            .iter()
            .copied()
            .find(|&at| !opened[at] && needs_of[at].iter().all(|&need| opened[need]));
        match next {
            Some(at) => {
                opened[at] = true;
                order.push(at);
            }
            None => {
                let names: Vec<&str> = modules.iter().map(|one| &*one.manifest.name).collect();
                return Err(LoadError::Cycle { names: circle(&names, &needs_of) });
            }
        }
    }
    Ok(order)
}

/// The shortest circle among the needs, as the names of the path: the first one
/// stands at the end again.
fn circle(names: &[&str], needs_of: &[Vec<usize>]) -> Vec<String> {
    let mut graph = Graph::default();
    for name in names {
        graph.add(name);
    }
    for (from, needs) in needs_of.iter().enumerate() {
        for &to in needs {
            graph.edge(from, to, Sure::Always, format!("{} needs {}", names[from], names[to]));
        }
    }
    let found = graph.found(Kind::Modules);
    let steps = found.first().map(|one| &one.steps[..]).unwrap_or_default();
    let mut path: Vec<String> = steps.iter().map(|step| step.from.clone()).collect();
    path.extend(path.first().cloned());
    path
}

#[cfg(test)]
mod tests {
    use super::{circle, open_order};
    use crate::error::LoadError;
    use crate::library::Loaded;
    use crate::manifest;

    #[test]
    fn a_module_without_a_library_says_what_it_needs() {
        let manifest = manifest::parse("[module]\nname = \"views\"\nabout = \"x\"\nstate = \"trial\"\nneeds = [\"db\"]\n", "test").unwrap();
        let only = Loaded { manifest, module: None, services: Vec::new(), flows: Vec::new() };
        let refused = open_order(&[only], &[Vec::new()]).unwrap_err();
        assert!(matches!(refused, LoadError::Needs { name, need } if name == "views" && need == "db"));
    }

    #[test]
    fn the_needs_of_a_circle_show_its_path() {
        let needs = [vec![1], vec![2], vec![1], vec![]];
        assert_eq!(circle(&["a", "b", "c", "d"], &needs), ["b", "c", "b"]);
    }
}
