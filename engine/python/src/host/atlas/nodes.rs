//! The objects of the graph with their classes and what each one holds, and from
//! them the features, units and contracts of the answer.

use pyo3::prelude::*;
use v2_inject::{From, Kind, Role as Injected, Step};
use v2_studio_format::{Contract, Feature, Method, MethodKind, Param, In, Place, Role, Unit, Explain};

use super::Made;
use super::schema::schema;
use crate::circles;
use crate::declare::{place_of, type_name};

pub(super) struct Node<'py> {
    pub id: String,
    pub class: Option<Bound<'py, PyAny>>,
    /// The provider function, when one makes the value.
    written: Option<Bound<'py, PyAny>>,
    /// The attributes and constructor arguments that hold another node, with a
    /// contract followed to its service.
    pub uses: Vec<(String, usize)>,
    /// The same as written: a contract stays the contract.
    pub asks: Vec<usize>,
    /// What `Send[T]` or `Flow[T]` is: the event, and whether it sends.
    pub event: Option<(String, bool)>,
    pub contract: bool,
    pub feature: Option<String>,
    pub role: Option<Role>,
}

pub(super) struct Graph<'py> {
    /// The steps of the start, in their order; then those of requests.
    pub nodes: Vec<Node<'py>>,
    /// Contracts that a parameter of a handler or of work asks: the contract's
    /// node, and who asks.
    pub asked: Vec<(usize, String)>,
}

pub(super) fn feature_name(made: &Made<'_, '_, '_>, feature: Option<u32>) -> Option<String> {
    let found = made.world.features.list.get(feature? as usize)?;
    Some(found.get().name.clone())
}

pub(super) fn id(feature: Option<&str>, name: &str) -> String {
    match feature {
        Some(feature) => format!("{feature}.{name}"),
        None => name.to_owned(),
    }
}

/// Where something is written, when that is in the app's own folder.
pub(super) fn place(made: &Made<'_, '_, '_>, object: &Bound<'_, PyAny>) -> Option<Place> {
    let (file, line, column) = place_of(object, made.folder)?;
    let outside = std::path::Path::new(&file).is_absolute() || file.contains("site-packages");
    (!outside).then_some(Place { file, line, column, end_column: 0 })
}

fn node<'py>(made: &Made<'_, '_, 'py>, step: &Step) -> Node<'py> {
    let provider = &step.provider;
    let class = circles::class_of(made.world, provider);
    // All of a kind (`list[T]`) has no source of its own.
    let object = made.world.sources.get(provider.source as usize).map(|one| &one.object);
    let event = match (provider.kind, object) {
        (Kind::Object, Some(object)) => made.world.flows.event_of(object),
        _ => None,
    };
    // The name is what a developer reads, the id is what tells two events apart.
    let shown = event.as_ref().map(|(event, sends)| (event.name.clone(), *sends));
    let event = event.map(|(event, sends)| (super::events::id_of(made, &event), sends));
    let mut feature = feature_name(made, provider.feature);
    // What the developer wrote: a provider function, not the type that it gives.
    let written = object.filter(|_| matches!(provider.kind, Kind::Function)).cloned();
    let name = match (&class, &shown) {
        (_, Some((event, sends))) => format!("{}[{event}]", if *sends { "Send" } else { "Flow" }),
        _ if provider.kind == Kind::Contract => {
            let name = made.world.contract_spec(provider.source).name.clone();
            let given = made.world.contracts.values().find(|given| given.spec.name == name);
            feature = feature_name(made, given.and_then(|given| given.giver.feature));
            name
        }
        (Some(class), None) => type_name(written.as_ref().unwrap_or(class)),
        (None, None) => provider.name.clone(),
    };
    let role = match (provider.kind, provider.role) {
        (Kind::Unit, _) => Some(Role::Unit),
        (_, Injected::Service) => Some(Role::Service),
        (_, Injected::Repo) => Some(Role::Repo),
        (Kind::Class | Kind::Function, Injected::Plain) => Some(Role::Provider),
        _ => None,
    };
    Node {
        id: id(feature.as_deref(), &name),
        class,
        uses: Vec::new(),
        asks: Vec::new(),
        written,
        event,
        contract: provider.kind == Kind::Contract,
        feature,
        role,
    }
}

impl<'py> Graph<'py> {
    pub fn of(made: &Made<'_, '_, 'py>) -> PyResult<Self> {
        let nodes = made.start.iter().map(|step| node(made, step)).collect();
        let mut graph = Self { nodes, asked: Vec::new() };
        for (at, step) in made.start.iter().enumerate() {
            graph.nodes[at].uses = graph.parts(step, 0);
            graph.nodes[at].asks = asks(step, 0);
        }
        Ok(graph)
    }

    /// What a step holds. A contract is followed to the service behind it.
    fn parts(&self, step: &Step, request: usize) -> Vec<(String, usize)> {
        let parts = step.arguments.iter().chain(&step.attributes);
        parts
            .filter_map(|(name, from)| Some((name.clone(), self.behind(*from, request)?)))
            .collect()
    }

    /// The node of a value; `request` is where the steps of the request begin.
    pub fn behind(&self, from: From, request: usize) -> Option<usize> {
        let mut at = index(from, request)?;
        // A contract holds one thing: the service that gives it.
        for _ in 0..8 {
            let node = self.nodes.get(at)?;
            match node.contract.then(|| node.uses.first()).flatten() {
                Some((_, next)) => at = *next,
                None => break,
            }
        }
        Some(at)
    }

    /// Adds the steps of one request and gives where they begin.
    pub fn request(&mut self, made: &Made<'_, '_, 'py>, steps: &[Step]) -> usize {
        let begin = self.nodes.len();
        for step in steps {
            let mut new = node(made, step);
            new.uses = self.parts(step, begin);
            new.asks = asks(step, begin);
            self.nodes.push(new);
        }
        begin
    }

    /// Notes a parameter that asks a contract.
    pub fn parameter(&mut self, from: From, request: usize, who: &str) {
        if let Some(at) = index(from, request)
            && self.nodes.get(at).is_some_and(|node| node.contract)
        {
            self.asked.push((at, who.to_owned()));
        }
    }

    /// The ids of the units and contracts that a node asks for.
    fn held(&self, at: usize) -> Vec<String> {
        let asked = self.nodes[at].asks.iter().map(|to| &self.nodes[*to]);
        let named = asked.filter(|node| node.contract || node.role.is_some());
        let mut ids: Vec<String> = named.map(|node| node.id.clone()).collect();
        ids.sort();
        ids.dedup();
        ids
    }
}

/// The node of a value as written; `request` is where the steps of the request
/// begin.
fn index(from: From, request: usize) -> Option<usize> {
    match from {
        From::App(step) => Some(step as usize),
        From::Request(step) => Some(request + step as usize),
        From::Caller => None,
    }
}

fn asks(step: &Step, request: usize) -> Vec<usize> {
    let parts = step.arguments.iter().chain(&step.attributes);
    parts.filter_map(|(_, from)| index(*from, request)).collect()
}

/// Features, units and contracts. Called after the routes and the work, so that
/// what is made for each request is there too.
pub(super) fn declared(made: &Made<'_, '_, '_>, graph: &Graph<'_>, explain: &mut Explain) -> PyResult<()> {
    explain.features = made
        .world
        .features
        .list
        .iter()
        .map(|one| Feature { name: one.get().name.clone(), needs: one.get().needs.clone(), at: None })
        .collect();
    for (at, node) in graph.nodes.iter().enumerate() {
        let (Some(role), Some(class)) = (node.role, &node.class) else {
            continue;
        };
        explain.units.push(Unit {
            id: node.id.clone(),
            role,
            feature: node.feature.clone(),
            at: place(made, node.written.as_ref().unwrap_or(class)).unwrap_or_default(),
            uses: graph.held(at),
        });
    }
    for given in made.world.contracts.values() {
        let feature = feature_name(made, given.giver.feature);
        let name = id(feature.as_deref(), &given.spec.name);
        let step = made.start.iter().position(|step| {
            step.provider.kind == Kind::Contract
                && made.world.contract_spec(step.provider.source).name == given.spec.name
        });
        // A contract that nobody asks has no object: its giver shows where it is.
        let class = match step {
            Some(step) => made.world.sources[made.start[step].provider.source as usize].object.clone(),
            None => given.giver.class.clone(),
        };
        let service = id(feature.as_deref(), &type_name(&given.giver.class));
        let mine = |at: usize| graph.nodes[at].contract && graph.nodes[at].id == name;
        let mut used_by: Vec<String> = graph
            .nodes
            .iter()
            .filter(|node| node.role.is_some() && node.asks.iter().any(|to| mine(*to)))
            .map(|node| node.id.clone())
            .chain(graph.asked.iter().filter(|(at, _)| mine(*at)).map(|(_, who)| who.clone()))
            .collect();
        used_by.sort();
        used_by.dedup();
        let at = place(made, &class).unwrap_or_default();
        let methods = given
            .spec
            .signatures()
            .map(|method| {
                let function = class.getattr(method.name).ok();
                Method {
                    name: method.name.to_owned(),
                    kind: if method.writes { MethodKind::Command } else { MethodKind::Query },
                    at: function.and_then(|one| place(made, &one)).unwrap_or_else(|| at.clone()),
                    input: method
                        .values
                        .iter()
                        .map(|(name, ty, required)| Param {
                            name: (*name).to_owned(),
                            place: In::Body,
                            schema: schema(ty),
                            required: *required,
                        })
                        .collect(),
                    output: method.answer.map(schema),
                }
            })
            .collect();
        explain.contracts.push(Contract {
            id: name,
            feature,
            at,
            service: Some(service),
            used_by,
            methods,
        });
    }
    explain.units.sort_by(|a, b| a.id.cmp(&b.id));
    explain.units.dedup_by(|a, b| a.id == b.id);
    explain.contracts.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(())
}
