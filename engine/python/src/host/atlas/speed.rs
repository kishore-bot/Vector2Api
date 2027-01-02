//! For each route of `explain`: answered without Python, or why not. The same
//! walk as at the start, over the graph, because `explain` makes no objects.

use pyo3::prelude::*;

use super::Made;
use super::database::Data;
use super::nodes::Graph;
use crate::declare::{Operation, inputs};
use crate::host::direct::{CAUGHT, NOT_INPUTS, barred, caught};
use crate::host::forward::{self, Behind, Owners, Step};
use crate::host::reach::Reach;

pub(super) fn note(
    made: &Made<'_, '_, '_>,
    graph: &Graph<'_>,
    data: &Data<'_>,
    operation: &Operation,
    unit: usize,
) -> PyResult<String> {
    Ok(match reason(made, graph, data, operation, unit)? {
        None => "without Python".into(),
        Some(why) => format!("through Python: {why}"),
    })
}

fn reason<'py>(
    made: &Made<'_, '_, 'py>,
    graph: &Graph<'py>,
    data: &Data<'_>,
    operation: &Operation,
    unit: usize,
) -> PyResult<Option<String>> {
    if made.modules.is_none() {
        return Ok(Some("the app uses no module".into()));
    }
    if let Some(why) = barred(operation) {
        return Ok(Some(why.into()));
    }
    // The same question as the start asks, over the same steps.
    let source = made.units[operation.unit].0.source;
    let step = made.start.iter().position(|step| step.provider.source == source);
    if Reach::of(made.world, made.start, step, &operation.needs)?.flags {
        return Ok(Some("feature flags are asked in Python".into()));
    }
    let mut owners = Nodes { made, graph, contract: None, crossed: false };
    let (unit, function) = match owners.method(unit, &operation.function)? {
        Ok(found) => found,
        Err(why) => return Ok(Some(why)),
    };
    let end = match forward::follow(&mut owners, unit, function)? {
        Ok(end) => end,
        Err(why) => return Ok(Some(why)),
    };
    // Unknown is never "without Python".
    let declared = end.function.getattr("__vector_declared__")?;
    let Some(db) = data.known(&declared) else {
        return Ok(Some("explain could not read the @db function".into()));
    };
    let py = made.world.tools.py;
    if !operation.caught.is_empty() && caught(py, &operation.caught, db.checks.bind(py))? {
        return Ok(Some(CAUGHT.into()));
    }
    if end.order.is_some() {
        let reads = matches!(operation.method.as_str(), "GET" | "QUERY") && !operation.streams;
        let behind = Behind {
            writes: db.writes,
            tenant: db.tenant,
            reads,
            public: operation.public,
            contract: owners.crossed,
        };
        if let Some(why) = behind.python() {
            return Ok(Some(why.into()));
        }
    }
    let found = inputs(made.world.tools, operation)?;
    let taken = found.and_then(|inputs| forward::arranged(inputs, end.order));
    Ok(taken.is_none().then(|| NOT_INPUTS.into()))
}

struct Nodes<'a, 'm, 't, 'py> {
    made: &'a Made<'m, 't, 'py>,
    graph: &'a Graph<'py>,
    /// The contract that the last step went through.
    contract: Option<String>,
    /// Any step went through a contract.
    crossed: bool,
}

impl<'py> Owners<'py> for Nodes<'_, '_, '_, 'py> {
    type Owner = usize;

    fn part(&mut self, &owner: &usize, attribute: &str) -> Step<usize> {
        let node = &self.graph.nodes[owner];
        let Some(&(_, to)) = node.uses.iter().find(|(one, _)| one == attribute) else {
            return Ok(Err(format!(
                "explain cannot see what self.{attribute} holds; the server looks at the object"
            )));
        };
        // `uses` is followed through contracts; `asks` still names them.
        let contract = node.asks.iter().map(|&at| &self.graph.nodes[at]).find(|one| {
            one.contract && one.uses.first().is_some_and(|(_, behind)| *behind == to)
        });
        self.contract = contract.map(|one| one.id.clone());
        if self.contract.is_some() && self.made.world.config.flavor == "dev" {
            return Ok(Err("in the flavor dev a contract copies and checks each value".into()));
        }
        Ok(Ok(to))
    }

    fn method(&mut self, owner: usize, name: &str) -> Step<(usize, Bound<'py, PyAny>)> {
        if let Some(id) = self.contract.take() {
            self.crossed = true;
            let last = id.rsplit('.').next().unwrap_or_default();
            let mut specs = self.made.world.contracts.values().map(|given| &given.spec);
            let method = specs
                .find(|spec| spec.name == last)
                .and_then(|spec| spec.methods.iter().find(|one| one.name == name));
            if method.is_none_or(|one| one.writes || one.flows) {
                return Ok(Err("the contract's method is a command or a flow".into()));
            }
        }
        let Some(class) = &self.graph.nodes[owner].class else {
            return Ok(Err(format!("what has {name} is made by a function or is a list")));
        };
        let forward = class.py().import("vector2._forward")?;
        let found = forward.call_method1("found_on", (class, name))?;
        Ok(match found.extract::<String>() {
            Ok(why) => Err(why),
            Err(_) => Ok((owner, found)),
        })
    }

    fn database(&self, function: &Bound<'py, PyAny>) -> PyResult<bool> {
        let Some(declared) = function.getattr_opt("__vector_declared__")? else {
            return Ok(false);
        };
        Ok(declared.getattr("wrapper")?.is(function))
    }
}
