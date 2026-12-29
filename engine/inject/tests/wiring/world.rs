//! A made-up application, in place of the one that Python describes.

use std::collections::HashMap;

use v2_core::StartupError;
use v2_inject::{
    From, Graph, Kind, NodeId, Offer, Plan, Provider, Request, Role, Scope,
    SourceId, Step, TypeId,
    TypeInfo, Want, World,
};

/// The caller of a request is always a type of the framework.
pub const CALLER: TypeId = 0;

#[derive(Default)]
pub struct App {
    types: Vec<(TypeInfo, Vec<TypeId>)>,
    sources: Vec<(Provider, Vec<Want>)>,
    marked: HashMap<String, Vec<SourceId>>,
    settings: HashMap<TypeId, SourceId>,
    /// What stands for each contract.
    contracts: HashMap<TypeId, SourceId>,
    /// The objects that modules offer, and whether each is the only one of its type.
    offers: Vec<(SourceId, bool)>,
    /// The modules that were read, and the providers that were asked.
    pub asked: Vec<String>,
    pub flavor: String,
}

pub fn app() -> App {
    let mut app = App {
        flavor: "dev".into(),
        ..App::default()
    };
    app.types
        .push((info("Caller", "vector2.core", true), vec![0]));
    app
}

fn info(name: &str, module: &str, caller: bool) -> TypeInfo {
    TypeInfo {
        name: name.into(),
        module: module.into(),
        protocol: false,
        caller,
    }
}

pub fn want(name: &str, ty: TypeId) -> Want {
    Want {
        name: name.into(),
        ty,
        label: None,
        many: false,
        optional: false,
        argument: false,
    }
}

pub fn named(name: &str, ty: TypeId, label: &str) -> Want {
    Want {
        label: Some(label.into()),
        ..want(name, ty)
    }
}

pub fn argument(name: &str, ty: TypeId) -> Want {
    Want {
        argument: true,
        ..want(name, ty)
    }
}

pub fn every(name: &str, ty: TypeId) -> Want {
    Want {
        many: true,
        ..want(name, ty)
    }
}

impl App {
    /// A class in the module `app`.
    pub fn ty(&mut self, name: &str, extends: &[TypeId]) -> TypeId {
        self.ty_in("app", name, extends)
    }

    pub fn ty_in(&mut self, module: &str, name: &str, extends: &[TypeId]) -> TypeId {
        let id = self.types.len() as TypeId;
        let mut above = vec![id];
        for parent in extends {
            above.extend(self.types[*parent as usize].1.clone());
        }
        self.types.push((info(name, module, false), above));
        id
    }

    pub fn protocol(&mut self, name: &str) -> TypeId {
        let id = self.ty(name, &[]);
        self.types[id as usize].0.protocol = true;
        id
    }

    /// Something that provides `gives`, defined in `app`. Not yet listed or marked.
    pub fn source(&mut self, name: &str, kind: Kind, gives: TypeId, wants: &[Want]) -> SourceId {
        let source = self.sources.len() as SourceId;
        let provider = Provider {
            source,
            name: name.into(),
            kind,
            gives,
            scope: Scope::App,
            label: None,
            flavors: None,
            module: "app".into(),
            origin: format!("app:{source}"),
            waits: false,
            role: Role::Plain,
            feature: None,
        };
        self.sources.push((provider, wants.to_vec()));
        source
    }

    pub fn unit(&mut self, name: &str, wants: &[Want]) -> SourceId {
        let ty = self.ty(name, &[]);
        self.source(name, Kind::Unit, ty, wants)
    }

    /// A class with `@provider` in the module `app`, and its own type.
    pub fn class(&mut self, name: &str, extends: &[TypeId], wants: &[Want]) -> (TypeId, SourceId) {
        let ty = self.ty(name, extends);
        let source = self.source(name, Kind::Class, ty, wants);
        self.mark("app", source);
        (ty, source)
    }

    /// A function with `@provider` in the module `app`.
    pub fn function(&mut self, name: &str, gives: TypeId, wants: &[Want]) -> SourceId {
        let source = self.source(name, Kind::Function, gives, wants);
        self.mark("app", source);
        source
    }

    pub fn mark(&mut self, module: &str, source: SourceId) {
        self.marked.entry(module.into()).or_default().push(source);
    }

    /// An object of a module, with its entry name as the name.
    pub fn offer(&mut self, ty: TypeId, entry: &str, alone: bool) -> SourceId {
        let source = self.source(&format!("Module{entry}"), Kind::Module, ty, &[]);
        if !entry.is_empty() {
            self.label(source, entry);
        }
        self.offers.push((source, alone));
        source
    }

    /// A contract of `feature`, given by the service with this type.
    pub fn contract(&mut self, name: &str, feature: u32, service: TypeId) -> TypeId {
        let ty = self.protocol(name);
        let wants = [argument("service", service)];
        let source = self.source(name, Kind::Contract, ty, &wants);
        self.set(source, |provider| {
            provider.role = Role::Service;
            provider.feature = Some(feature);
        });
        self.contracts.insert(ty, source);
        ty
    }

    pub fn feature(&mut self, source: SourceId, feature: u32) {
        self.set(source, |provider| provider.feature = Some(feature));
    }

    pub fn section(&mut self, ty: TypeId, source: SourceId) {
        self.settings.insert(ty, source);
    }

    pub fn set(&mut self, source: SourceId, change: impl FnOnce(&mut Provider)) {
        change(&mut self.sources[source as usize].0);
    }

    pub fn flavors(&mut self, source: SourceId, flavors: &[&str]) {
        let flavors = flavors.iter().map(|name| (*name).into()).collect();
        self.set(source, |provider| provider.flavors = Some(flavors));
    }

    pub fn label(&mut self, source: SourceId, label: &str) {
        self.set(source, |provider| provider.label = Some(label.into()));
    }

    pub fn role(&mut self, source: SourceId, role: Role) {
        self.set(source, |provider| provider.role = role);
    }

    pub fn per_request(&mut self, source: SourceId) {
        self.set(source, |provider| provider.scope = Scope::Request);
    }

    fn all(&self, sources: &[SourceId]) -> Vec<Provider> {
        let get = |source: &SourceId| self.sources[*source as usize].0.clone();
        sources.iter().map(get).collect()
    }

    pub fn graph(
        &mut self,
        units: &[SourceId],
        provide: &[SourceId],
        replace: &[SourceId],
    ) -> Result<Graph<'_, Self>, StartupError> {
        let (units, provide) = (self.all(units), self.all(provide));
        let (replace, flavor) = (self.all(replace), self.flavor.clone());
        Graph::new(self, &flavor, units, provide, replace)
    }

    /// The start of an application that lists only these units.
    pub fn start(&mut self, units: &[SourceId]) -> Vec<String> {
        self.start_with(units, &[], &[])
    }

    pub fn start_with(
        &mut self,
        units: &[SourceId],
        provide: &[SourceId],
        replace: &[SourceId],
    ) -> Vec<String> {
        let graph = self.graph(units, provide, replace);
        let plan = graph.and_then(Graph::finish).unwrap();
        lines(&plan, &plan.start)
    }

    pub fn error(&mut self, units: &[SourceId]) -> String {
        self.error_with(units, &[], &[])
    }

    pub fn error_with(
        &mut self,
        units: &[SourceId],
        provide: &[SourceId],
        replace: &[SourceId],
    ) -> String {
        match self.graph(units, provide, replace).and_then(Graph::finish) {
            Ok(plan) => panic!("no error: {:?}", lines(&plan, &plan.start)),
            Err(error) => error.to_string(),
        }
    }

    /// What a handler of these units gets for its parameters.
    pub fn handler(&mut self, units: &[SourceId], wants: &[Want]) -> (Vec<String>, Request) {
        let mut graph = self.graph(units, &[], &[]).unwrap();
        let ask = |want| graph.ask(want, "Shop.get(x)", "app", None).unwrap();
        let nodes: Vec<NodeId> = wants.iter().map(ask).collect();
        let plan = graph.finish().unwrap();
        let request = plan.request(&nodes);
        (lines(&plan, &request.steps), request)
    }
}

/// Each step as `Name(argument=from) attribute=from`.
fn lines(plan: &Plan, steps: &[Step]) -> Vec<String> {
    let from = |from: &From| match from {
        From::App(step) => plan.start[*step as usize].provider.name.clone(),
        From::Request(step) => format!("own {}", steps[*step as usize].provider.name),
        From::Caller => "Caller".into(),
    };
    let write = |(name, value): &(String, From)| match name.is_empty() {
        true => from(value),
        false => format!("{name}={}", from(value)),
    };
    let line = |step: &Step| {
        let mut line = step.provider.name.clone();
        if !step.arguments.is_empty() {
            let arguments: Vec<_> = step.arguments.iter().map(write).collect();
            line += &format!("({})", arguments.join(", "));
        }
        for attribute in &step.attributes {
            line += &format!(" {}", write(attribute));
        }
        line
    };
    steps.iter().map(line).collect()
}

impl World for App {
    fn type_info(&mut self, ty: TypeId) -> TypeInfo {
        self.types[ty as usize].0.clone()
    }

    fn ancestors(&mut self, ty: TypeId) -> Vec<TypeId> {
        self.types[ty as usize].1.clone()
    }

    fn is_a(&mut self, provided: TypeId, wanted: TypeId) -> Result<bool, String> {
        if self.types[wanted as usize].0.name == "Odd" {
            return Err("it is odd".into());
        }
        Ok(self.types[provided as usize].1.contains(&wanted))
    }

    fn marked(&mut self, module: &str) -> Result<Vec<Provider>, StartupError> {
        self.asked.push(module.into());
        let sources = self.marked.get(module).cloned().unwrap_or_default();
        Ok(self.all(&sources))
    }

    fn wants(&mut self, provider: &Provider) -> Result<Vec<Want>, StartupError> {
        self.asked.push(provider.name.clone());
        Ok(self.sources[provider.source as usize].1.clone())
    }

    fn settings(&mut self, ty: TypeId) -> Result<Option<Provider>, StartupError> {
        if self.types[ty as usize].0.name == "BadSettings" {
            return Err(StartupError::new("vector.toml [bad]: page: is required"));
        }
        let source = self.settings.get(&ty).copied();
        Ok(source.map(|source| self.sources[source as usize].0.clone()))
    }

    fn contract(&mut self, ty: TypeId) -> Result<Option<Provider>, StartupError> {
        let source = self.contracts.get(&ty).copied();
        Ok(source.map(|source| self.sources[source as usize].0.clone()))
    }

    fn offered(&mut self) -> Result<Vec<Offer>, StartupError> {
        let offer = |(source, alone): &(SourceId, bool)| Offer {
            provider: self.sources[*source as usize].0.clone(),
            alone: *alone,
        };
        Ok(self.offers.iter().map(offer).collect())
    }

    fn unseen(&mut self, ty: TypeId) -> Option<String> {
        let mut all = self.marked.values().flatten();
        let source = all.find(|source| self.sources[**source as usize].0.gives == ty)?;
        let provider = &self.sources[*source as usize].0;
        Some(format!("{} at {}", provider.name, provider.origin))
    }
}
