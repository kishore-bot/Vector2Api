//! Describes the classes and functions of the application to the graph.

use std::collections::{HashMap, HashSet};

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyType};
use v2_config::Config;
use v2_core::StartupError as CoreError;
use v2_inject::{Kind, Offer, Provider, Role, Scope, SourceId, TypeId, TypeInfo, Want, World};

use super::feature::Features;
use super::givers::Contracts;
use super::marks::{PROVIDER, ROLE, UNIT};
use super::provided::Provided;
use super::tools::{Parameter, Tools, module_of, own, type_name};
use crate::errors::{stop, to_core};
use crate::flows::FlowTypes;
use crate::values::{Caller, is_class};

/// How a provider gives its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum How {
    /// It returns it.
    Returns = 0,
    /// It is an `async def`.
    Awaited = 1,
    /// It yields it, and closes it after that.
    Yields = 2,
    /// It is an `async def` that yields.
    YieldsLater = 3,
}

pub(crate) struct SourceInfo<'py> {
    pub object: Bound<'py, PyAny>,
    pub how: How,
}

pub(crate) struct PyWorld<'t, 'py> {
    pub tools: &'t Tools<'py>,
    pub config: Config,
    pub sources: Vec<SourceInfo<'py>>,
    by_source: HashMap<usize, SourceId>,
    pub types: Vec<Bound<'py, PyAny>>,
    by_type: HashMap<usize, TypeId>,
    /// What the modules in use provide.
    pub provided: Vec<Provided>,
    /// The objects of modules that stand for an entry: they take its name.
    pub with_entry: HashSet<SourceId>,
    /// The classes with `lazy=True`.
    pub lazy: HashSet<SourceId>,
    /// The features of the app, for what each class belongs to.
    pub features: Features<'py>,
    /// Who gives each contract.
    pub contracts: Contracts<'py>,
    /// The `Send[T]` and `Flow[T]` that the app asked for.
    pub flows: FlowTypes<'py>,
    pub flags: bool,
    /// The first error of Python that is not a mistake in the wiring.
    pub failed: Option<PyErr>,
    /// The circles that stop the start, told with their places afterwards.
    pub circles: Vec<v2_circles::Found>,
}

impl<'t, 'py> PyWorld<'t, 'py> {
    pub fn new(
        tools: &'t Tools<'py>,
        config: Config,
        provided: Vec<Provided>,
        features: Features<'py>,
    ) -> Self {
        Self {
            features,
            tools,
            config,
            sources: Vec::new(),
            by_source: HashMap::new(),
            types: Vec::new(),
            by_type: HashMap::new(),
            provided,
            with_entry: HashSet::new(),
            lazy: HashSet::new(),
            contracts: Contracts::default(),
            flows: FlowTypes::default(),
            flags: false,
            failed: None,
            circles: Vec::new(),
        }
    }

    pub fn type_id(&mut self, ty: &Bound<'py, PyAny>) -> TypeId {
        let next = self.types.len() as TypeId;
        *self.by_type.entry(ty.as_ptr() as usize).or_insert_with(|| {
            self.types.push(ty.clone());
            next
        })
    }

    pub(super) fn source_id(&mut self, object: &Bound<'py, PyAny>, how: How) -> SourceId {
        let next = self.sources.len() as SourceId;
        *self
            .by_source
            .entry(object.as_ptr() as usize)
            .or_insert_with(|| {
                let object = object.clone();
                self.sources.push(SourceInfo { object, how });
                next
            })
    }

    /// Reads a hint: `Pool`, `Annotated[Pool, Named("reports")]` or `list[Check]`.
    pub fn want(&mut self, name: &str, hint: &Bound<'py, PyAny>, place: &str) -> PyResult<Want> {
        let tools = self.tools;
        let mut hint = hint.clone();
        let mut label = None;
        if tools.is_origin(&hint, &tools.annotated)? {
            let mut extras = tools.args(&hint)?;
            hint = extras.remove(0);
            let named = tools.fields.getattr("Named")?;
            for extra in extras {
                if extra.is_instance(&named)? {
                    let name: String = extra.getattr("name")?.extract()?;
                    if label.replace(name).is_some() {
                        stop!("{place}: use one Named");
                    }
                }
            }
        }
        let many = tools.is_list(&hint)?;
        if many {
            hint = tools.args(&hint)?.remove(0);
        }
        if let Some(class) = self.flows.class_of(tools, &hint, place)? {
            hint = class;
        }
        if !hint.is_instance_of::<PyType>() {
            match many {
                true => stop!(
                    "{place} must be list[SomeClass], not list[{}]",
                    type_name(&hint)
                ),
                false => stop!("{place} must name a class, not {}", type_name(&hint)),
            }
        }
        Ok(Want {
            name: name.into(),
            ty: self.type_id(&hint),
            label: label.filter(|_| !many),
            many,
            optional: false,
            argument: false,
        })
    }

    /// The provider of a `Send[T]` or `Flow[T]`: an object that exists already.
    fn flow_provider(&mut self, ty: TypeId) -> Option<Provider> {
        let class = self.types[ty as usize].clone();
        let value = self.flows.value(&class)?;
        Some(Provider {
            source: self.source_id(&value, How::Returns),
            name: type_name(&class),
            kind: Kind::Object,
            gives: ty,
            scope: Scope::App,
            label: None,
            flavors: None,
            module: module_of(&class),
            origin: "the engine".into(),
            waits: false,
            role: Role::Plain,
            feature: None,
        })
    }

    fn wants_of(&mut self, provider: &Provider) -> PyResult<Vec<Want>> {
        let source = self.sources[provider.source as usize].object.clone();
        let name = &provider.name;
        if provider.kind == Kind::Contract {
            // Another service gives it: nothing of it is made here.
            if self.remote_contract(provider.source).is_some() {
                return Ok(Vec::new());
            }
            return Ok(vec![self.contract_want(provider)]);
        }
        if provider.kind == Kind::Function {
            let hints = self.tools.hints(&source, name)?;
            let parameters = self.tools.parameters(&source)?;
            return self.arguments(name, &parameters, &hints);
        }
        let mut wants = Vec::new();
        for (field, hint) in self.tools.hints(&source, name)? {
            let field: String = field.extract()?;
            if hint.is(&self.tools.class_var)
                || self.tools.is_origin(&hint, &self.tools.class_var)?
            {
                continue;
            }
            let optional = self.has_default(&source, &field)?;
            if optional && !self.tools.is_list(&hint)? {
                continue;
            }
            let mut want = self.want(&field, &hint, &format!("{name}.{field}"))?;
            want.optional = optional;
            wants.push(want);
        }
        if provider.kind == Kind::Unit {
            if let Err(error) = self.tools.takes_nothing(&source) {
                let why = error.value(self.tools.py);
                stop!("cannot create {name}: units take no arguments ({why})");
            }
            return Ok(wants);
        }
        let object = self.tools.py.get_type::<PyAny>();
        let init = source.getattr("__init__")?;
        if init.is(&object.getattr("__init__")?) {
            return Ok(wants);
        }
        let Ok(mut parameters) = self.tools.parameters(&source) else {
            return Ok(wants);
        };
        parameters.retain(|parameter| parameter.default.is_none() && !parameter.collects());
        let hints = self.tools.hints(&init, &format!("{name}.__init__"))?;
        for want in self.arguments(name, &parameters, &hints)? {
            // A field that the constructor takes is filled by the constructor.
            wants.retain(|other| other.name != want.name);
            wants.push(want);
        }
        Ok(wants)
    }

    fn arguments(
        &mut self,
        name: &str,
        parameters: &[Parameter<'py>],
        hints: &Bound<'py, PyDict>,
    ) -> PyResult<Vec<Want>> {
        let mut wants = Vec::new();
        for parameter in parameters {
            let place = format!("{name}.{}", parameter.name);
            let hint = hints.get_item(&parameter.name)?;
            let optional = parameter.default.is_some();
            let list = match &hint {
                Some(hint) => self.tools.is_list(hint)?,
                None => false,
            };
            if optional && !list {
                continue;
            }
            if parameter.kind == 0 || parameter.collects() {
                stop!("{place}: use plain parameters, without *, ** or /");
            }
            let Some(hint) = hint else {
                stop!("{place} needs a type, such as {}: Settings", parameter.name);
            };
            let mut want = self.want(&parameter.name, &hint, &place)?;
            want.optional = optional;
            want.argument = true;
            wants.push(want);
        }
        Ok(wants)
    }

    fn has_default(&self, class: &Bound<'py, PyAny>, field: &str) -> PyResult<bool> {
        if self.tools.is_dataclass(class)?
            && let Ok(entry) = class.getattr("__dataclass_fields__")?.get_item(field)
        {
            let missing = &self.tools.missing;
            return Ok(!entry.getattr("default")?.is(missing)
                || !entry.getattr("default_factory")?.is(missing));
        }
        let Some(value) = class.getattr_opt(field)? else {
            return Ok(false);
        };
        // A slot is a place for a value, not a value.
        Ok(value.get_type().name()? != "member_descriptor")
    }

    fn marked_in(&mut self, module: &str) -> PyResult<Vec<Provider>> {
        let modules = self.tools.py.import("sys")?.getattr("modules")?;
        // Nothing is loaded here: a module is read when the application did it.
        let module = modules.call_method1("get", (module,))?;
        let Ok(names) = module.getattr("__dict__") else {
            return Ok(Vec::new());
        };
        let mut found: Vec<Bound<'py, PyAny>> = Vec::new();
        for value in names.cast::<PyDict>()?.values() {
            let marked = match value.is_instance_of::<PyType>() {
                true => {
                    own(&value, UNIT)?.is_none()
                        && (own(&value, PROVIDER)?.is_some() || own(&value, ROLE)?.is_some())
                }
                false => {
                    self.tools.is_function(&value)?
                        && (value.hasattr(PROVIDER)? || value.hasattr(ROLE)?)
                }
            };
            if marked && !found.iter().any(|other| other.is(&value)) {
                found.push(value);
            }
        }
        found.iter().map(|source| self.describe(source)).collect()
    }

    /// Keeps an error of Python, and gives its text to the graph.
    fn keep<T>(&mut self, result: PyResult<T>) -> Result<T, CoreError> {
        result.map_err(|error| {
            let py = self.tools.py;
            let text = to_core(py, &error);
            if !error.is_instance_of::<crate::errors::StartupError>(py) {
                self.failed.get_or_insert(error);
            }
            text
        })
    }
}

impl World for PyWorld<'_, '_> {
    fn type_info(&mut self, ty: TypeId) -> TypeInfo {
        let class = &self.types[ty as usize];
        TypeInfo {
            name: type_name(class),
            module: module_of(class),
            protocol: self.tools.is_protocol(class),
            caller: is_class::<Caller>(class),
        }
    }

    fn ancestors(&mut self, ty: TypeId) -> Vec<TypeId> {
        let class = self.types[ty as usize].clone();
        let Ok(class) = class.cast::<PyType>() else {
            return vec![ty];
        };
        let above = class.mro();
        // The last one is `object`, which says nothing.
        let count = above.len().saturating_sub(1);
        above
            .iter()
            .take(count)
            .map(|one| self.type_id(&one))
            .collect()
    }

    fn is_a(&mut self, provided: TypeId, wanted: TypeId) -> Result<bool, String> {
        let (provided, wanted) = (&self.types[provided as usize], &self.types[wanted as usize]);
        let below = self.tools.is_subclass(provided, wanted);
        below.map_err(|error| error.value(self.tools.py).to_string())
    }

    fn marked(&mut self, module: &str) -> Result<Vec<Provider>, CoreError> {
        let found = self.marked_in(module);
        self.keep(found)
    }

    fn wants(&mut self, provider: &Provider) -> Result<Vec<Want>, CoreError> {
        let wants = self.wants_of(provider);
        self.keep(wants)
    }

    fn settings(&mut self, ty: TypeId) -> Result<Option<Provider>, CoreError> {
        if let Some(provider) = self.flow_provider(ty) {
            return Ok(Some(provider));
        }
        let read = self.read_section(ty);
        self.keep(read)
    }

    fn contract(&mut self, ty: TypeId) -> Result<Option<Provider>, CoreError> {
        let found = self.contract_provider(ty);
        self.keep(found)
    }

    fn feature_name(&mut self, feature: u32) -> String {
        self.features.list[feature as usize].get().name.clone()
    }

    fn contracts_of(&mut self, provider: &Provider) -> Vec<String> {
        self.contract_names(provider)
    }

    fn circle(&mut self, found: v2_circles::Found) {
        self.circles.push(found);
    }

    fn offered(&mut self) -> Result<Vec<Offer>, CoreError> {
        let offers = self.offers();
        self.keep(offers)
    }

    fn hint(&mut self, ty: TypeId) -> Option<String> {
        // A hint that cannot be found leaves the plain message.
        self.why_not(ty).ok().flatten()
    }

    fn unseen(&mut self, ty: TypeId) -> Option<String> {
        let modules = self.tools.py.import("sys").ok()?.getattr("modules").ok()?;
        let names: Vec<String> = modules.cast::<PyDict>().ok()?.keys().extract().ok()?;
        for name in names {
            // A broken provider of another module is not this error.
            for provider in self.marked_in(&name).unwrap_or_default() {
                if self.is_a(provider.gives, ty).unwrap_or(false) {
                    return Some(format!("{} at {}", provider.name, provider.origin));
                }
            }
        }
        None
    }
}
