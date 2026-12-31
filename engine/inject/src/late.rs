//! Objects with `lazy=True`: made empty at the start, and filled before the first
//! call that can reach them. Here is which ones can wait, and what a call reaches.

use std::collections::{BTreeMap, HashSet};

use crate::plan::{From, Step};
use crate::world::{Kind, Provider};

/// The lazy steps of a start.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Late {
    /// Those that wait, in the order in which they are filled.
    pub waits: Vec<usize>,
    /// Those that are made at the start all the same, and the step that uses them then.
    pub early: Vec<(usize, usize)>,
}

fn parts(places: &[(String, From)]) -> impl Iterator<Item = usize> {
    places.iter().filter_map(|(_, from)| match from {
        From::App(step) => Some(*step as usize),
        _ => None,
    })
}

/// These steps and all that they need, also behind a contract.
pub fn closure(start: &[Step], mut next: Vec<usize>) -> HashSet<usize> {
    let mut seen = HashSet::new();
    while let Some(step) = next.pop() {
        if seen.insert(step) {
            next.extend(parts(&start[step].arguments).chain(parts(&start[step].attributes)));
        }
    }
    seen
}

/// `users`: the steps whose object runs code at the start, or before a call waits
/// for its lazy objects: a start hook, a guard, an around, a rule.
pub fn late(start: &[Step], lazy: impl Fn(&Provider) -> bool, users: &HashSet<usize>) -> Late {
    let mut early: BTreeMap<usize, usize> = BTreeMap::new();
    loop {
        let before = early.len();
        for (at, step) in start.iter().enumerate() {
            let lazy_here = |step: usize| lazy(&start[step].provider);
            if lazy_here(at) && !early.contains_key(&at) {
                continue;
            }
            // What makes an object may use its arguments. A list and a contract only
            // hold them.
            let holds = matches!(step.provider.kind, Kind::List | Kind::Contract);
            let mut used: Vec<usize> = if holds { Vec::new() } else { parts(&step.arguments).collect() };
            if users.contains(&at) {
                used.extend(parts(&step.arguments).chain(parts(&step.attributes)));
            }
            for one in closure(start, used) {
                if lazy_here(one) {
                    early.entry(one).or_insert(at);
                }
            }
        }
        if early.len() == before {
            break;
        }
    }
    let waits = (0..start.len()).filter(|at| lazy(&start[*at].provider) && !early.contains_key(at)).collect();
    Late { waits, early: early.into_iter().collect() }
}
