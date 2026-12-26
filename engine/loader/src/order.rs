//! The order in which modules open: every module after the ones it needs. A need
//! is a module name, or a service that some module in use gives.

use crate::error::LoadError;
use crate::library::Loaded;

/// Indexes of `modules`, in the order to open them.
///
/// # Errors
/// A need that no module gives, a name listed twice, or a circle of needs.
pub(crate) fn open_order(modules: &[Loaded]) -> Result<Vec<usize>, LoadError> {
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
    let mut needs_of: Vec<Vec<usize>> = Vec::with_capacity(modules.len());
    for module in modules {
        let mut found = Vec::new();
        for need in &module.manifest.needs {
            let providers: Vec<usize> = if need.contains('/') {
                (0..modules.len())
                    .filter(|&other| modules[other].services.contains(need))
                    .collect()
            } else {
                modules
                    .iter()
                    .position(|other| other.manifest.name == *need)
                    .into_iter()
                    .collect()
            };
            if providers.is_empty() {
                return Err(LoadError::Needs {
                    name: module.manifest.name.clone(),
                    need: need.clone(),
                });
            }
            found.extend(providers);
        }
        needs_of.push(found);
    }
    // Kahn's algorithm, taking the lowest index first so the order is stable.
    let mut opened = vec![false; modules.len()];
    let mut order = Vec::with_capacity(modules.len());
    while order.len() < modules.len() {
        let next = (0..modules.len())
            .find(|&at| !opened[at] && needs_of[at].iter().all(|&need| need == at || opened[need]));
        match next {
            Some(at) => {
                opened[at] = true;
                order.push(at);
            }
            None => {
                let names = (0..modules.len())
                    .filter(|&at| !opened[at])
                    .map(|at| modules[at].manifest.name.clone())
                    .collect();
                return Err(LoadError::Cycle { names });
            }
        }
    }
    Ok(order)
}
