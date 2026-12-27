//! Events that may send each other: `@listen(A)` in a method that may reach a
//! `Send[B]` gives A -> B. It only MAY send, so this is a warning.
//!
//! "May reach" is read from the source of the listener: `self.m` leads to its own
//! method, `self.x.m` to `m` of what is injected as `x` and `p.m` to the parameter
//! `p`, also through a contract. A `Send` that only other methods use does not
//! count; what a local name hides is not followed.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use pyo3::prelude::*;
use v2_loader::Owned;
use v2_circles::{Graph, Kind as Circle, Sure};
use v2_inject::{From, Kind, Provider, Step};

use super::{Classes, warnings};
use crate::checking;
use crate::declare::{PyWorld, WorkArg, WorkMethod, place_of};

/// Whether the step is in those of the start, and its number.
type At = (bool, usize);

/// What a method uses: `self.x` and `self.x.m` as (None, x, m), `p` and `p.m`
/// of a parameter as (Some("@p"), ...). Nothing else is followed.
type Uses = Vec<(Option<String>, String)>;

struct Reach<'a, 'w, 't, 'py> {
    world: &'a PyWorld<'t, 'py>,
    start: &'w [Step],
    request: &'w [Step],
    /// The methods that were looked at.
    seen: HashSet<(At, String)>,
    sends: Vec<String>,
}

fn at_of(from: &From) -> Option<At> {
    match from {
        From::App(step) => Some((true, *step as usize)),
        From::Request(step) => Some((false, *step as usize)),
        From::Caller => None,
    }
}

impl<'w> Reach<'_, 'w, '_, '_> {
    fn step(&self, (app, number): At) -> &'w Step {
        match app {
            true => &self.start[number],
            false => &self.request[number],
        }
    }

    /// Notes the event when the value is a `Send`.
    fn sent(&mut self, at: At) -> bool {
        let provider = &self.step(at).provider;
        let sent = provider.name.strip_prefix("Send[").and_then(|one| one.strip_suffix(']'));
        let Some(event) = sent.filter(|_| provider.kind == Kind::Object) else {
            return false;
        };
        if !self.sends.iter().any(|one| one == event) {
            self.sends.push(event.to_owned());
        }
        true
    }

    /// What is injected into the step under this name, also as a constructor
    /// argument of an attribute `_name`.
    fn part(&self, at: At, name: &str) -> Option<At> {
        let step = self.step(at);
        let mut parts = step.arguments.iter().chain(&step.attributes);
        let found = parts.find(|(part, _)| part == name || name.strip_prefix('_') == Some(part));
        found.and_then(|(_, from)| at_of(from))
    }

    /// A contract is its service: the same method names.
    fn service(&self, at: At) -> Option<At> {
        let step = self.step(at);
        if step.provider.kind != Kind::Contract {
            return Some(at);
        }
        let mut parts = step.arguments.iter().chain(&step.attributes);
        parts.next().and_then(|(_, from)| at_of(from))
    }

    /// `value.name` of the value of a step: what is injected there, or a method.
    fn member(&mut self, at: At, name: &str) -> PyResult<()> {
        let Some(at) = self.service(at) else {
            return Ok(());
        };
        if let Some(part) = self.part(at, name) {
            self.sent(part);
            return Ok(());
        }
        if !self.seen.insert((at, name.to_owned())) {
            return Ok(());
        }
        let Some(class) = class_of(self.world, &self.step(at).provider) else {
            return Ok(());
        };
        let Some((uses, own)) = uses(&class, name, &[])? else {
            return Ok(());
        };
        self.follow(at, &own, &uses)
    }

    /// What a method of the value at `at` uses. `own` is its `self`.
    fn follow(&mut self, at: At, own: &str, uses: &Uses) -> PyResult<()> {
        for (base, name) in uses {
            match base {
                None => self.member(at, name)?,
                Some(dependency) if dependency != own => {
                    if let Some(part) = self.part(at, dependency)
                        && !self.sent(part)
                    {
                        self.member(part, name)?;
                    }
                }
                Some(_) => {}
            }
        }
        Ok(())
    }
}

/// The uses of the method `name` of a class, and the name of its `self`.
/// `parameters`: the names whose uses are wanted too, as (Some(p), member).
fn uses(class: &Bound<'_, PyAny>, name: &str, parameters: &[String]) -> PyResult<Option<(Uses, String)>> {
    let py = class.py();
    let Ok(member) = class.getattr(name) else {
        return Ok(None);
    };
    let function = py.import("inspect")?.call_method1("unwrap", (member,));
    let source = function.and_then(|one| py.import("inspect")?.call_method1("getsource", (one,)));
    let Ok(source) = source.and_then(|one| one.extract::<String>()) else {
        return Ok(None);
    };
    let ast = py.import("ast")?;
    // A method is indented, so it is read as the body of an `if`.
    let Ok(tree) = ast.call_method1("parse", (format!("if True:\n{source}"),)) else {
        return Ok(None);
    };
    let functions = (ast.getattr("FunctionDef")?, ast.getattr("AsyncFunctionDef")?);
    let (attribute, plain) = (ast.getattr("Attribute")?, ast.getattr("Name")?);
    let function = tree.getattr("body")?.get_item(0)?.getattr("body")?.get_item(0)?;
    if !function.is_instance(&functions.0)? && !function.is_instance(&functions.1)? {
        return Ok(None);
    }
    let first = function.getattr("args")?.getattr("args")?;
    let own: String = match first.len()? {
        0 => return Ok(None),
        _ => first.get_item(0)?.getattr("arg")?.extract()?,
    };
    let id_of = |node: &Bound<'_, PyAny>| -> PyResult<Option<String>> {
        match node.is_instance(&plain)? {
            true => node.getattr("id")?.extract().map(Some),
            false => Ok(None),
        }
    };
    let mut uses = Vec::new();
    let mut body = Vec::new();
    for statement in function.getattr("body")?.try_iter()? {
        for node in ast.call_method1("walk", (statement?,))?.try_iter()? {
            body.push(node?);
        }
    }
    for node in body {
        if node.is_instance(&attribute)? {
            let value = node.getattr("value")?;
            let member: String = node.getattr("attr")?.extract()?;
            match id_of(&value)? {
                // `self.x`
                Some(base) if base == own => uses.push((None, member)),
                // `p.m`
                Some(base) if parameters.contains(&base) => uses.push((Some(format!("@{base}")), member)),
                Some(_) => {}
                // `self.x.m`
                None if value.is_instance(&attribute)? && id_of(&value.getattr("value")?)?.as_deref() == Some(&own) => {
                    uses.push((Some(value.getattr("attr")?.extract()?), member));
                }
                None => {}
            }
        } else if let Some(used) = id_of(&node)?
            && parameters.contains(&used)
        {
            // The parameter itself, such as a `Send` that is called.
            uses.push((Some(format!("@{used}")), String::new()));
        }
    }
    // `self.x.m` holds `self.x` in it: only the longer use counts, or `m` of
    // another class would be followed too.
    let longer: HashSet<String> = uses.iter().filter_map(|(base, _)| base.clone()).collect();
    uses.retain(|(base, name)| base.is_some() || !longer.contains(name));
    Ok(Some((uses, own)))
}

/// The class whose methods the value of a step has.
fn class_of<'py>(world: &PyWorld<'_, 'py>, provider: &Provider) -> Option<Bound<'py, PyAny>> {
    let source = || world.sources[provider.source as usize].object.clone();
    match provider.kind {
        Kind::Unit | Kind::Class => Some(source()),
        Kind::Function => Some(world.types[provider.gives as usize].clone()),
        Kind::Object => Some(source().get_type().into_any()),
        _ => None,
    }
}

/// `works`: the marked methods of the app; `classes` of the units and services.
pub(crate) fn events<'a, 'py>(
    world: &PyWorld<'_, 'py>,
    start: &[Step],
    works: impl Iterator<Item = &'a WorkMethod>,
    classes: &Classes<'py>,
    root: &Path,
) -> PyResult<()> {
    let mut graph = Graph::default();
    for method in works.filter(|one| one.info.module == "events") {
        let option = |name: &str| {
            let found = method.info.options.iter().find(|(key, _)| key == name);
            found.and_then(|(_, value)| match value {
                Owned::Text(text) => Some(&**text),
                _ => None,
            })
        };
        let Some(event) = option("event") else {
            continue;
        };
        let mut reach = Reach {
            world,
            start,
            request: &method.needs.steps,
            seen: HashSet::new(),
            sends: Vec::new(),
        };
        // The class is the one that was injected: two may have one name.
        let Some(this) = at_of(&method.this) else {
            continue;
        };
        let Some(class) = class_of(world, &reach.step(this).provider) else {
            continue;
        };
        let mut given = HashMap::new();
        for one in &method.args {
            if let WorkArg::Injected(from) = &one.from
                && let Some(at) = at_of(from)
            {
                given.insert(one.name.bind(world.tools.py).to_string(), at);
            }
        }
        let parameters: Vec<String> = given.keys().cloned().collect();
        let Some((used, own)) = uses(&class, &method.function, &parameters)? else {
            continue;
        };
        reach.seen.insert((this, method.function.clone()));
        for (base, name) in &used {
            match base.as_ref().and_then(|base| given.get(base.strip_prefix('@')?)) {
                Some(&at) => {
                    if !reach.sent(at) && !name.is_empty() {
                        reach.member(at, name)?;
                    }
                }
                None => reach.follow(this, &own, &vec![(base.clone(), name.clone())])?,
            }
        }
        if reach.sends.is_empty() {
            continue;
        }
        let place = class.getattr(method.function.as_str()).ok().and_then(|member| {
            let (file, line, _) = place_of(&member, root)?;
            Some((file, line))
        });
        for sent in reach.sends {
            let what = format!("{} listens to {event} and may send {sent}", method.info.name);
            let (from, to) = (graph.node(event), graph.node(&sent));
            graph.edge_at(from, to, Sure::May, what, place.clone());
        }
    }
    let found = graph.found(Circle::Events);
    checking::graph(Circle::Events, graph);
    super::warn(warnings(found, classes, root));
    Ok(())
}
