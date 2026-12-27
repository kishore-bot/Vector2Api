//! Builds the graph: every want finds the one provider for it.

use std::collections::{HashMap, HashSet};

use v2_core::{StartupError, refuse};

use crate::NodeId;
use crate::borders::{self, Ask};
use crate::circles;
use crate::plan::Plan;
use crate::roles;
use crate::world::{Found, Kind, Provider, Role, Scope, SourceId, TypeId, Want, World};

pub(crate) type Result<T> = std::result::Result<T, StartupError>;

/// The caller of the request is always the first node.
pub(crate) const CALLER: NodeId = 0;

pub(crate) struct Need {
    pub name: String,
    pub node: NodeId,
    pub argument: bool,
}

pub(crate) struct Node {
    pub provider: Provider,
    pub found: Found,
    pub needs: Vec<Need>,
    /// Places that asked for it, such as `Orders.store`.
    pub used_by: Vec<String>,
    /// A second name it answers to. `Some(None)`: a want without a name too.
    pub also: Option<Option<String>>,
}

impl Node {
    pub fn new(provider: Provider, found: Found) -> Self {
        Self {
            provider,
            found,
            needs: Vec::new(),
            used_by: Vec::new(),
            also: None,
        }
    }

    /// Whether a want with this name, or without one, may mean it.
    pub fn answers_to(&self, label: &Option<String>) -> bool {
        self.provider.label == *label || self.also.as_ref() == Some(label)
    }

    /// Its name, and where to look for it.
    pub fn title(&self) -> String {
        let Provider {
            name,
            label,
            origin,
            ..
        } = &self.provider;
        let mut text = name.clone();
        if let Some(label) = label {
            text += &format!(" named '{label}'");
        }
        match self.found {
            Found::Automatic => text += &format!(" at {origin}"),
            Found::Module => text += &format!(" of {origin}"),
            _ => {}
        }
        text
    }

    pub fn used_in(&self, flavor: &str) -> bool {
        let flavors = self.provider.flavors.as_ref();
        self.found == Found::Replaced
            || flavors.is_none_or(|names| names.iter().any(|name| name == flavor))
    }
}

pub struct Graph<'w, W> {
    pub(crate) world: &'w mut W,
    pub(crate) flavor: String,
    /// Every provider seen so far. Its number is its place here.
    pub(crate) nodes: Vec<Node>,
    /// The ones that belong to the application, in the order they joined.
    pub(crate) joined: Vec<NodeId>,
    /// The modules of the units, once each.
    pub(crate) unit_modules: Vec<String>,
    /// The marked providers of the modules that were read.
    pub(crate) modules: HashMap<String, Vec<NodeId>>,
    pub(crate) by_source: HashMap<SourceId, NodeId>,
    /// Listed or replaced, so not found a second time in a module.
    pub(crate) excluded: HashSet<SourceId>,
    /// The objects of the modules in use. One joins when something asks for it.
    pub(crate) offered: Vec<NodeId>,
    /// The node that stands for each contract that was asked for.
    pub(crate) contracts: HashMap<TypeId, NodeId>,
    /// What the handlers asked for. The nodes have their own list.
    asks: Vec<Ask>,
    /// A feature uses another one only through a contract.
    apart: bool,
}

impl<'w, W: World> Graph<'w, W> {
    /// Wires the units with what is listed and what their modules mark.
    /// Each one of `replace` takes the place of the provider it stands for.
    pub fn new(
        world: &'w mut W,
        flavor: &str,
        units: Vec<Provider>,
        provide: Vec<Provider>,
        replace: Vec<Provider>,
    ) -> Result<Self> {
        let mut graph = Self {
            world,
            flavor: flavor.into(),
            nodes: vec![Node::new(caller(), Found::Built)],
            joined: Vec::new(),
            unit_modules: Vec::new(),
            modules: HashMap::new(),
            by_source: HashMap::new(),
            excluded: HashSet::new(),
            offered: Vec::new(),
            contracts: HashMap::new(),
            asks: Vec::new(),
            apart: true,
        };
        let mut listed = HashSet::new();
        for unit in &units {
            if unit.kind != Kind::Unit {
                refuse!("{} is not a unit. Add @unit above the class.", unit.name);
            }
            if !listed.insert(unit.source) {
                refuse!("a unit is listed more than once: {}", unit.name);
            }
            if !graph.unit_modules.contains(&unit.module) {
                graph.unit_modules.push(unit.module.clone());
            }
        }
        for provider in provide {
            refuse_unit(&provider)?;
            graph.excluded.insert(provider.source);
            graph.join(Node::new(provider, Found::Listed));
        }
        for unit in units {
            graph.join(Node::new(unit, Found::Listed));
        }
        for offer in graph.world.offered()? {
            let mut node = Node::new(offer.provider, Found::Module);
            node.also = offer.alone.then_some(None);
            graph.offered.push(graph.nodes.len());
            graph.nodes.push(node);
        }
        for provider in replace {
            refuse_unit(&provider)?;
            graph.replace(provider)?;
        }
        graph.refuse_other_flavors()?;
        graph.refuse_twins()?;
        // A copy, because more join when something asks for them.
        for node in graph.joined.clone() {
            graph.wire(node)?;
        }
        Ok(graph)
    }

    /// What a parameter of a handler gets. `place` is for messages, such as
    /// `Orders.get(store)`, `home` the module of the unit and `feature` its
    /// feature.
    pub fn ask(
        &mut self,
        want: &Want,
        place: &str,
        home: &str,
        feature: Option<u32>,
    ) -> Result<NodeId> {
        let node = match self.answer(want, place, Scope::Request, home)? {
            Some(node) => node,
            None => self.join_list(want.ty, Vec::new(), Scope::Request, home),
        };
        self.asks.push(Ask {
            feature,
            node,
            place: place.into(),
        });
        Ok(node)
    }

    /// `[shape] kind = "monolith"`: a feature may ask any class of another one.
    pub fn allow_direct(&mut self) {
        self.apart = false;
    }

    /// The name of a provider of this type, in any flavor. A client must never
    /// send such a value, so a request body may not have it. For a list, a
    /// provider of a type below it counts too.
    pub fn provider_of(&mut self, ty: TypeId, many: bool) -> Result<Option<&str>> {
        for node in self.pool(ty, None, true)? {
            let gives = self.nodes[node].provider.gives;
            if gives == ty || many && self.accepts(node, ty, "a request body")? {
                return Ok(Some(&self.nodes[node].provider.name));
            }
        }
        Ok(None)
    }

    /// The providers that are part of the application so far, in the order they
    /// joined. More join when something asks for them.
    pub fn joined(&self) -> impl Iterator<Item = &Provider> {
        self.joined.iter().map(|&node| &self.nodes[node].provider)
    }

    /// The application behind the graph.
    pub fn world(&mut self) -> &mut W {
        self.world
    }

    /// Checks the roles, the features and the order in which everything starts.
    pub fn finish(self) -> Result<Plan> {
        // First, or these mistakes would be told as a circle of objects.
        roles::check(&self.nodes, &self.joined)?;
        borders::check(self.world, &self.nodes, &self.joined, &self.asks, self.apart)?;
        let found = circles::objects(&self.nodes, &self.joined);
        if let Some(first) = found.first() {
            let path = first.path();
            found.into_iter().for_each(|one| self.world.circle(one));
            refuse!("these need each other in a circle: {path}. Move the shared part into a third one.");
        }
        Ok(Plan::new(self.nodes, &self.joined))
    }

    pub(crate) fn join(&mut self, node: Node) -> NodeId {
        self.nodes.push(node);
        self.joined.push(self.nodes.len() - 1);
        self.nodes.len() - 1
    }

    /// Finds what the node asks for.
    fn wire(&mut self, node: NodeId) -> Result<()> {
        let provider = self.nodes[node].provider.clone();
        if matches!(provider.kind, Kind::Object | Kind::Settings | Kind::Module) {
            return Ok(());
        }
        for want in self.world.wants(&provider)? {
            let place = format!("{}.{}", provider.name, want.name);
            let found = self.answer(&want, &place, provider.scope, &provider.module)?;
            if let Some(found) = found {
                self.nodes[node].needs.push(Need {
                    name: want.name,
                    node: found,
                    argument: want.argument || provider.kind == Kind::Function,
                });
            }
        }
        Ok(())
    }

    fn answer(
        &mut self,
        want: &Want,
        place: &str,
        scope: Scope,
        home: &str,
    ) -> Result<Option<NodeId>> {
        if want.many {
            self.collect(want, place, scope, home)
        } else {
            self.find(want, place, scope, home).map(Some)
        }
    }

    /// The one provider of a type, and of its label if one is given.
    fn find(&mut self, want: &Want, place: &str, scope: Scope, home: &str) -> Result<NodeId> {
        let info = self.world.type_info(want.ty);
        let mut need = format!("{place} needs {}", info.name);
        if let Some(label) = &want.label {
            need += &format!(" named '{label}'");
        }
        let contract = self
            .contract(want.ty)
            .map_err(|error| error.note(&need))?;
        if contract.is_some() && want.label.is_some() {
            refuse!(
                "{need}, but a contract has no names: one service gives it. Write {}.",
                info.name
            );
        }
        let mut found = match (info.caller, contract) {
            (true, _) => vec![CALLER],
            (_, Some(node)) => vec![node],
            _ => self.choose(want, home, &need)?,
        };
        if found.is_empty() && want.label.is_none() {
            let read = self.world.settings(want.ty);
            if let Some(settings) = read.map_err(|error| error.note(&need))? {
                found.push(self.join(Node::new(settings, Found::Built)));
            }
        }
        let node = match found[..] {
            [node] => node,
            [] => return Err(self.missing(want, &info, home, &need)?),
            _ => {
                let names: Vec<_> = found.iter().map(|node| self.nodes[*node].title()).collect();
                let mut text = format!("{need}, but there is more than one: {}.", names.join(", "));
                let automatic = |node: &NodeId| self.nodes[*node].found == Found::Automatic;
                if found.iter().any(automatic) {
                    text += &format!(
                        " Give them names with @provider(name=...), and ask with Annotated[{}, \
                         Named(...)].",
                        info.name
                    );
                }
                return Err(StartupError::new(text));
            }
        };
        roles::not_a_unit(&self.nodes[node], &need, place)?;
        if scope == Scope::App && self.nodes[node].provider.scope == Scope::Request {
            refuse!(
                "{need}, which exists only during one request, but {} is shared by all requests. \
                 Take it as a handler parameter instead.",
                owner(place)
            );
        }
        self.adopt(node, place)?;
        Ok(node)
    }

    /// Every provider of a type or of one below it, as a list. None: there are
    /// none, and the default counts.
    fn collect(
        &mut self,
        want: &Want,
        place: &str,
        scope: Scope,
        home: &str,
    ) -> Result<Option<NodeId>> {
        let name = self.world.type_info(want.ty).name;
        let need = format!("{place} needs every {name}");
        if self.world.contract(want.ty)?.is_some() {
            refuse!("{need}, but one service gives a contract. Write {name}, not list[{name}].");
        }
        let mut members = Vec::new();
        for node in self.pool(want.ty, Some(home), false)? {
            if self.accepts(node, want.ty, &need)? {
                members.push(node);
            }
        }
        // The object of a module stands back for one of the app with its type and name.
        let app: Vec<(TypeId, Option<String>)> = members
            .iter()
            .map(|node| &self.nodes[*node])
            .filter(|node| node.found != Found::Module)
            .map(|node| (node.provider.gives, node.provider.label.clone()))
            .collect();
        members.retain(|node| {
            let node = &self.nodes[*node];
            let twin = |(gives, label): &(TypeId, Option<String>)| {
                *gives == node.provider.gives && node.answers_to(label)
            };
            node.found != Found::Module || !app.iter().any(twin)
        });
        if members.is_empty() {
            if want.optional {
                return Ok(None);
            }
            refuse!(
                "{need}, but nothing provides it. Mark a class or function with @provider, or \
                 pass provide=[...]. To allow none, give the parameter a default, such as = []"
            );
        }
        for member in &members {
            let member = &self.nodes[*member];
            roles::not_a_unit(member, &need, place)?;
            if scope == Scope::App && member.provider.scope == Scope::Request {
                refuse!(
                    "{need}: {} exists only during one request, but {} is shared by all requests.",
                    member.title(),
                    owner(place)
                );
            }
        }
        for member in &members {
            self.adopt(*member, place)?;
        }
        Ok(Some(self.join_list(want.ty, members, scope, home)))
    }

    fn join_list(&mut self, ty: TypeId, members: Vec<NodeId>, scope: Scope, home: &str) -> NodeId {
        let name = format!("every {}", self.world.type_info(ty).name);
        let mut list = Node::new(
            Provider {
                name,
                kind: Kind::List,
                gives: ty,
                scope,
                module: home.into(),
                ..caller()
            },
            Found::Built,
        );
        let need = |node| Need {
            name: String::new(),
            node,
            argument: true,
        };
        list.needs = members.into_iter().map(need).collect();
        self.join(list)
    }

    /// The node of a contract, made when it is first asked for.
    fn contract(&mut self, ty: TypeId) -> Result<Option<NodeId>> {
        if let Some(node) = self.contracts.get(&ty) {
            return Ok(Some(*node));
        }
        let Some(provider) = self.world.contract(ty)? else {
            return Ok(None);
        };
        // Kept before it is wired, so two contracts that need each other end.
        self.nodes.push(Node::new(provider, Found::Built));
        self.contracts.insert(ty, self.nodes.len() - 1);
        Ok(Some(self.nodes.len() - 1))
    }

    /// Notes who uses it. An automatic provider joins the application the first
    /// time, with everything that it needs.
    fn adopt(&mut self, node: NodeId, place: &str) -> Result<()> {
        if node == CALLER {
            return Ok(());
        }
        self.nodes[node].used_by.push(place.into());
        if self.joined.contains(&node) {
            return Ok(());
        }
        self.joined.push(node);
        self.wire(node)
    }

    fn refuse_other_flavors(&self) -> Result<()> {
        for node in &self.joined {
            let node = &self.nodes[*node];
            if let Some(flavors) = &node.provider.flavors
                && !node.used_in(&self.flavor)
            {
                refuse!(
                    "{} is for the flavor {}, not '{}'. Remove it from provide=[...], or use \
                     replace=[...] in a test.",
                    node.provider.name,
                    flavors.join(", "),
                    self.flavor
                );
            }
        }
        Ok(())
    }

    fn refuse_twins(&mut self) -> Result<()> {
        let mut seen: HashMap<(TypeId, Option<&str>), &Node> = HashMap::new();
        for node in &self.joined {
            let node = &self.nodes[*node];
            let key = (node.provider.gives, node.provider.label.as_deref());
            if let Some(other) = seen.insert(key, node) {
                refuse!(
                    "{} is provided more than once: by {} and {}. Keep one, or give one of them \
                     its own name with @provider(name=...).",
                    self.world.type_info(key.0).name,
                    other.title(),
                    node.title()
                );
            }
        }
        Ok(())
    }
}

/// `Orders` of `Orders.store`.
fn owner(place: &str) -> &str {
    place.split('.').next().unwrap_or(place)
}

fn refuse_unit(provider: &Provider) -> Result<()> {
    if provider.kind == Kind::Unit {
        refuse!("{0} is a unit. List it as App({0}, ...).", provider.name);
    }
    Ok(())
}

fn caller() -> Provider {
    Provider {
        source: SourceId::MAX,
        name: "Caller".into(),
        kind: Kind::Caller,
        gives: TypeId::MAX,
        scope: Scope::Request,
        label: None,
        flavors: None,
        module: String::new(),
        origin: String::new(),
        waits: false,
        role: Role::Plain,
        feature: None,
    }
}
