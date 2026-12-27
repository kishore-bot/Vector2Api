//! What a method may reach, read from its source: `self.m` leads to its own
//! method, `self.x.m` to `m` of what is injected as `x` and `p.m` to the
//! parameter `p`, also through a contract. What a local name hides is not
//! followed.
//!
//! `.later`, `.batch`, `then=` and `.start` on a job only add it: it is noted
//! and its body is not followed, because it does not run here.

use std::collections::{HashMap, HashSet};

use pyo3::prelude::*;
use v2_inject::{From, Kind, Provider, Step};

use crate::declare::PyWorld;

/// Whether the step is in those of the start, and its number.
pub(super) type At = (bool, usize);

/// A job method by the class that has it (its address) and its name. The classes
/// live as long as the app is read.
pub(super) type Jobs = HashMap<(usize, String), Job>;

pub(super) struct Job {
    /// `Class.method`, and `Class` for the steps and undos of a saga: its steps
    /// run one after the other.
    pub(super) node: String,
    pub(super) step: bool,
}

/// What a method uses: `self.x` and `self.x.m` as (None, x) and (x, m), `p` and
/// `p.m` of a parameter as ("@p", ""/m).
pub(crate) struct Used {
    pub(crate) base: Option<String>,
    pub(crate) name: String,
    /// Whether it is called right there.
    pub(super) called: bool,
}

/// `target.later(..)` and the like: the target may be a job.
pub(crate) struct Queued {
    target: (Option<String>, String),
    /// Whether it was `.start`, which only a step of a saga has.
    start: bool,
    /// What it is when the target is no job: an ordinary use.
    pub(crate) other: (Option<String>, String),
}

#[derive(Default)]
pub(crate) struct Uses {
    pub(crate) plain: Vec<Used>,
    pub(crate) queued: Vec<Queued>,
}

pub(super) struct Reach<'a, 'w, 't, 'py> {
    pub(super) world: &'a PyWorld<'t, 'py>,
    pub(super) start: &'w [Step],
    pub(super) request: &'w [Step],
    pub(super) jobs: &'a Jobs,
    /// The methods that were looked at.
    pub(super) seen: HashSet<(At, String)>,
    pub(super) sends: Vec<String>,
    /// The nodes of the jobs that may be added.
    pub(super) adds: Vec<String>,
}

pub(super) fn at_of(from: &From) -> Option<At> {
    match from {
        From::App(step) => Some((true, *step as usize)),
        From::Request(step) => Some((false, *step as usize)),
        From::Caller => None,
    }
}

impl<'w> Reach<'_, 'w, '_, '_> {
    pub(super) fn step(&self, (app, number): At) -> &'w Step {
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
    fn member(&mut self, at: At, name: &str, called: bool) -> PyResult<()> {
        let Some(at) = self.service(at) else {
            return Ok(());
        };
        if let Some(part) = self.part(at, name) {
            self.sent(part);
            return Ok(());
        }
        let Some(class) = class_of(self.world, &self.step(at).provider) else {
            return Ok(());
        };
        // A job that is only named may be added later, not run here.
        if !called && self.jobs.contains_key(&(class.as_ptr() as usize, name.to_owned())) {
            return Ok(());
        }
        if !self.seen.insert((at, name.to_owned())) {
            return Ok(());
        }
        let Some(uses) = uses(&class, name, &[])? else {
            return Ok(());
        };
        self.follow(at, &HashMap::new(), &uses)
    }

    /// The job that a queued use adds, when that is sure from the types.
    fn job(&self, at: At, given: &HashMap<String, At>, queued: &Queued) -> Option<&Job> {
        let (base, name) = &queued.target;
        let holder = match base {
            None => at,
            Some(base) => match base.strip_prefix('@') {
                Some(parameter) => *given.get(parameter)?,
                None => self.part(at, base)?,
            },
        };
        // A contract has no `.later`.
        if self.step(holder).provider.kind == Kind::Contract {
            return None;
        }
        let class = class_of(self.world, &self.step(holder).provider)?;
        let job = self.jobs.get(&(class.as_ptr() as usize, name.clone()))?;
        (job.step == queued.start).then_some(job)
    }

    /// What a method of the value at `at` uses. `given` is what is injected into
    /// its parameters.
    pub(super) fn follow(&mut self, at: At, given: &HashMap<String, At>, uses: &Uses) -> PyResult<()> {
        for queued in &uses.queued {
            match self.job(at, given, queued).map(|job| job.node.clone()) {
                Some(node) => {
                    if !self.adds.contains(&node) {
                        self.adds.push(node);
                    }
                }
                None => {
                    let (base, name) = &queued.other;
                    self.one(at, given, base.as_deref(), name, false)?;
                }
            }
        }
        for used in &uses.plain {
            self.one(at, given, used.base.as_deref(), &used.name, used.called)?;
        }
        Ok(())
    }

    fn one(
        &mut self,
        at: At,
        given: &HashMap<String, At>,
        base: Option<&str>,
        name: &str,
        called: bool,
    ) -> PyResult<()> {
        let Some(base) = base else {
            return self.member(at, name, called);
        };
        let part = match base.strip_prefix('@') {
            Some(parameter) => given.get(parameter).copied(),
            None => self.part(at, base),
        };
        if let Some(part) = part
            && !self.sent(part)
            && !name.is_empty()
        {
            self.member(part, name, called)?;
        }
        Ok(())
    }
}

/// The names that the reading of one method needs.
struct Source<'a, 'py> {
    own: String,
    parameters: &'a [String],
    attribute: Bound<'py, PyAny>,
    plain: Bound<'py, PyAny>,
    call: Bound<'py, PyAny>,
}

impl<'py> Source<'_, 'py> {
    fn id(&self, node: &Bound<'py, PyAny>) -> PyResult<Option<String>> {
        match node.is_instance(&self.plain)? {
            true => node.getattr("id")?.extract().map(Some),
            false => Ok(None),
        }
    }

    /// `self.m`, `self.x.m` or `p.m` as (base, member).
    fn path(&self, node: &Bound<'py, PyAny>) -> PyResult<Option<(Option<String>, String)>> {
        if !node.is_instance(&self.attribute)? {
            return Ok(None);
        }
        let value = node.getattr("value")?;
        let member: String = node.getattr("attr")?.extract()?;
        Ok(match self.id(&value)? {
            Some(base) if base == self.own => Some((None, member)),
            Some(base) if self.parameters.contains(&base) => Some((Some(format!("@{base}")), member)),
            Some(_) => None,
            None if value.is_instance(&self.attribute)?
                && self.id(&value.getattr("value")?)?.as_deref() == Some(&self.own) =>
            {
                Some((Some(value.getattr("attr")?.extract()?), member))
            }
            None => None,
        })
    }

    /// Takes a node and what it is made of out of the plain uses.
    fn skip(&self, node: &Bound<'py, PyAny>, skipped: &mut HashSet<usize>) -> PyResult<()> {
        let mut node = node.clone();
        while skipped.insert(node.as_ptr() as usize) && node.is_instance(&self.attribute)? {
            node = node.getattr("value")?;
        }
        Ok(())
    }

    /// The jobs that a call adds: `x.later`, `x.batch(.., then=y)`, `x.start`,
    /// each also after `x.options(..)`.
    fn queued(&self, call: &Bound<'py, PyAny>, skipped: &mut HashSet<usize>, out: &mut Vec<Queued>) -> PyResult<()> {
        let function = call.getattr("func")?;
        if !function.is_instance(&self.attribute)? {
            return Ok(());
        }
        let verb: String = function.getattr("attr")?.extract()?;
        if !["later", "batch", "start"].contains(&verb.as_str()) {
            return Ok(());
        }
        let mut target = function.getattr("value")?;
        let mut options = None;
        if target.is_instance(&self.call)? {
            let inner = target.getattr("func")?;
            if !inner.is_instance(&self.attribute)? || inner.getattr("attr")?.extract::<String>()? != "options" {
                return Ok(());
            }
            target = inner.getattr("value")?;
            options = Some(inner);
        }
        let Some(path) = self.path(&target)? else {
            return Ok(());
        };
        // `self.x.later(..)`: `x` may be injected and `later` its own method.
        let other = match &path {
            (None, member) => (Some(member.clone()), verb.clone()),
            _ => path.clone(),
        };
        skipped.insert(function.as_ptr() as usize);
        if let Some(inner) = &options {
            skipped.insert(inner.as_ptr() as usize);
        }
        self.skip(&target, skipped)?;
        out.push(Queued { target: path, start: verb == "start", other });
        if verb != "batch" {
            return Ok(());
        }
        for keyword in call.getattr("keywords")?.try_iter()? {
            let keyword = keyword?;
            if keyword.getattr("arg")?.extract::<Option<String>>()?.as_deref() != Some("then") {
                continue;
            }
            let value = keyword.getattr("value")?;
            if let Some(path) = self.path(&value)? {
                self.skip(&value, skipped)?;
                out.push(Queued { target: path.clone(), start: false, other: path });
            }
        }
        Ok(())
    }
}

/// The uses of the method `name` of a class; None when its source cannot be read.
/// `parameters`: the names whose uses are wanted too.
pub(crate) fn uses(class: &Bound<'_, PyAny>, name: &str, parameters: &[String]) -> PyResult<Option<Uses>> {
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
    let function = tree.getattr("body")?.get_item(0)?.getattr("body")?.get_item(0)?;
    if !function.is_instance(&functions.0)? && !function.is_instance(&functions.1)? {
        return Ok(None);
    }
    let first = function.getattr("args")?.getattr("args")?;
    let own: String = match first.len()? {
        0 => return Ok(None),
        _ => first.get_item(0)?.getattr("arg")?.extract()?,
    };
    let source = Source {
        own,
        parameters,
        attribute: ast.getattr("Attribute")?,
        plain: ast.getattr("Name")?,
        call: ast.getattr("Call")?,
    };
    let mut body = Vec::new();
    for statement in function.getattr("body")?.try_iter()? {
        for node in ast.call_method1("walk", (statement?,))?.try_iter()? {
            body.push(node?);
        }
    }
    let mut uses = Uses::default();
    let (mut skipped, mut called) = (HashSet::new(), HashSet::new());
    for node in &body {
        if node.is_instance(&source.call)? {
            called.insert(node.getattr("func")?.as_ptr() as usize);
            source.queued(node, &mut skipped, &mut uses.queued)?;
        }
    }
    for node in &body {
        if skipped.contains(&(node.as_ptr() as usize)) {
            continue;
        }
        let called = called.contains(&(node.as_ptr() as usize));
        if let Some((base, name)) = source.path(node)? {
            uses.plain.push(Used { base, name, called });
        } else if let Some(used) = source.id(node)?
            && parameters.contains(&used)
        {
            // The parameter itself, such as a `Send` that is called.
            uses.plain.push(Used { base: Some(format!("@{used}")), name: String::new(), called });
        }
    }
    // `self.x.m` holds `self.x` in it: only the longer use counts, or `m` of
    // another class would be followed too.
    let longer: HashSet<String> = uses.plain.iter().filter_map(|one| one.base.clone()).collect();
    uses.plain.retain(|one| one.base.is_some() || !longer.contains(&one.name));
    Ok(Some(uses))
}

/// The class whose methods the value of a step has.
pub(crate) fn class_of<'py>(world: &PyWorld<'_, 'py>, provider: &Provider) -> Option<Bound<'py, PyAny>> {
    let source = || world.sources[provider.source as usize].object.clone();
    match provider.kind {
        Kind::Unit | Kind::Class => Some(source()),
        Kind::Function => Some(world.types[provider.gives as usize].clone()),
        Kind::Object => Some(source().get_type().into_any()),
        _ => None,
    }
}
