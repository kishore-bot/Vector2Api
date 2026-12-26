//! The order in which modules open: every module after the ones it needs. A need
//! is a module name, or a service that some module in use gives. A module without
//! a library is never opened, so it is not in the order; a need that names it is met.
//! The modules that give the services of `uses` come first too.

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
        if module.module.is_none() {
            continue;
        }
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
                let names = libraries
                    .iter()
                    .copied()
                    .filter(|&at| !opened[at])
                    .map(|at| modules[at].manifest.name.clone())
                    .collect();
                return Err(LoadError::Cycle { names });
            }
        }
    }
    Ok(order)
}
