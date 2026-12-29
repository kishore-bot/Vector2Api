//! What a way into the app reaches: from the source of its method, the methods
//! that it calls on what is injected, down to the `@db` functions and the events
//! that are sent. Where the source does not say which method is meant, every
//! function of the object counts: a read that is missed is worse than one that
//! is listed.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::rc::Rc;

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyType};

use super::Made;
use super::database::{Data, Db};
use super::nodes::Graph;
use crate::circles::{self, Uses};

#[derive(Default)]
pub(super) struct Reached {
    /// By id.
    pub functions: BTreeMap<String, Rc<Db>>,
    /// Names of the events that are sent.
    pub events: BTreeSet<String>,
}

impl Reached {
    pub fn tables(&self) -> Vec<String> {
        let all: BTreeSet<&String> = self.functions.values().flat_map(|db| &db.tables).collect();
        all.into_iter().cloned().collect()
    }
}

/// A method to look into: of which node, and what its parameters hold.
pub(super) struct Root {
    pub node: usize,
    pub method: String,
    pub given: Vec<(String, usize)>,
}

pub(super) struct Walk<'a, 'm, 't, 'py> {
    made: &'a Made<'m, 't, 'py>,
    pub data: &'a mut Data<'py>,
}

struct Going<'g, 'py> {
    graph: &'g Graph<'py>,
    next: Vec<Root>,
    seen: HashSet<(usize, String)>,
    found: Reached,
}

impl<'a, 'm, 't, 'py> Walk<'a, 'm, 't, 'py> {
    pub fn new(made: &'a Made<'m, 't, 'py>, data: &'a mut Data<'py>) -> Self {
        Self { made, data }
    }

    pub fn follow(&mut self, graph: &Graph<'py>, roots: Vec<Root>) -> PyResult<Reached> {
        let mut going = Going { graph, next: Vec::new(), seen: HashSet::new(), found: Reached::default() };
        for root in roots {
            going.seen.insert((root.node, root.method.clone()));
            going.next.push(root);
        }
        while let Some(root) = going.next.pop() {
            self.method(&mut going, &root)?;
        }
        Ok(going.found)
    }

    fn method(&mut self, going: &mut Going<'_, 'py>, root: &Root) -> PyResult<()> {
        let graph = going.graph;
        let node = &graph.nodes[root.node];
        let Some(class) = &node.class else {
            return Ok(());
        };
        if let Some(declared) = declared(class, &root.method)? {
            // A `@db` function calls nothing else that is injected.
            return self.hit(going, root.node, &declared);
        }
        let names: Vec<String> = root.given.iter().map(|(name, _)| name.clone()).collect();
        let held = |name: &str| node.uses.iter().find(|(one, _)| one == name).map(|(_, to)| *to);
        let given = |name: &str| root.given.iter().find(|(one, _)| one == name).map(|(_, to)| *to);
        let Some(Uses { plain, queued }) = circles::uses(class, &root.method, &names)? else {
            // No source to read, such as a method that was made at run time.
            for to in node.uses.iter().chain(&root.given).map(|(_, to)| *to) {
                self.touch(going, to)?;
            }
            return Ok(());
        };
        // `x.later(..)` and `x.batch(..)` add a job when `x` is one; else they
        // are methods of `x` like any other.
        let used = plain.into_iter().map(|used| (used.base, used.name));
        for (base, name) in used.chain(queued.into_iter().map(|one| one.other)) {
            match base.as_deref() {
                None => match held(&name) {
                    Some(to) => self.touch(going, to)?,
                    None => self.member(going, root.node, &name)?,
                },
                Some(base) => match base.strip_prefix('@') {
                    Some(parameter) => match given(parameter) {
                        Some(to) if name.is_empty() => self.touch(going, to)?,
                        Some(to) => self.member(going, to, &name)?,
                        None => {}
                    },
                    None => match held(base) {
                        Some(to) => self.member(going, to, &name)?,
                        // Kept under another name by its own `__init__`.
                        None => {
                            for (_, to) in &node.uses {
                                self.member(going, *to, &name)?;
                            }
                        }
                    },
                },
            }
        }
        Ok(())
    }

    /// `x.name` of the node `x`.
    fn member(&mut self, going: &mut Going<'_, 'py>, at: usize, name: &str) -> PyResult<()> {
        let graph = going.graph;
        let node = &graph.nodes[at];
        if let Some((event, true)) = &node.event {
            going.found.events.insert(event.clone());
            return Ok(());
        }
        if let Some((_, to)) = node.uses.iter().find(|(one, _)| one == name) {
            return self.touch(going, *to);
        }
        let Some(class) = &node.class else {
            // A list of providers: each of them may be meant.
            for (_, to) in &node.uses {
                self.member(going, *to, name)?;
            }
            return Ok(());
        };
        if let Some(declared) = declared(class, name)? {
            return self.hit(going, at, &declared);
        }
        if written(class, name)? && going.seen.insert((at, name.to_owned())) {
            going.next.push(Root { node: at, method: name.to_owned(), given: Vec::new() });
        }
        Ok(())
    }

    /// The object itself is used, not one of its methods: it may be handed to a
    /// function that calls any of them.
    fn touch(&mut self, going: &mut Going<'_, 'py>, at: usize) -> PyResult<()> {
        let graph = going.graph;
        let node = &graph.nodes[at];
        if let Some((event, sends)) = &node.event {
            if *sends {
                going.found.events.insert(event.clone());
            }
            return Ok(());
        }
        let Some(class) = &node.class else {
            for (_, to) in &node.uses {
                self.touch(going, *to)?;
            }
            return Ok(());
        };
        let Ok(class) = class.cast::<PyType>() else {
            return Ok(());
        };
        for one in class.mro() {
            let names = one.getattr("__dict__")?.call_method0("copy")?;
            for name in names.cast_into::<PyDict>().map_err(PyErr::from)?.keys() {
                let name: String = name.extract()?;
                if !name.starts_with("__") {
                    self.member(going, at, &name)?;
                }
            }
        }
        Ok(())
    }

    fn hit(&mut self, going: &mut Going<'_, 'py>, at: usize, declared: &Bound<'py, PyAny>) -> PyResult<()> {
        let graph = going.graph;
        let node = &graph.nodes[at];
        let Some(class) = &node.class else {
            return Ok(());
        };
        if let Some(db) = self.data.function(self.made, class, node.feature.as_deref(), declared)? {
            going.found.functions.insert(db.id.clone(), db);
        }
        Ok(())
    }
}

/// The attribute as the class holds it, without running any code of it.
fn held<'py>(class: &Bound<'py, PyAny>, name: &str) -> PyResult<Option<Bound<'py, PyAny>>> {
    let inspect = class.py().import("inspect")?;
    let found = inspect.call_method1("getattr_static", (class, name, class.py().None()))?;
    Ok((!found.is_none()).then_some(found))
}

fn declared<'py>(class: &Bound<'py, PyAny>, name: &str) -> PyResult<Option<Bound<'py, PyAny>>> {
    match held(class, name)? {
        Some(found) => found.getattr_opt("__vector_declared__"),
        None => Ok(None),
    }
}

/// Whether the class holds a plain method of this name.
fn written(class: &Bound<'_, PyAny>, name: &str) -> PyResult<bool> {
    let Some(found) = held(class, name)? else {
        return Ok(false);
    };
    found.hasattr("__code__")
}
