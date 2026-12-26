//! Describes the classes and functions of the application to the graph.

use std::collections::HashMap;

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyType};
use v2_config::{Config, SectionType, free_section};
use v2_core::StartupError as CoreError;
use v2_inject::{Kind, Offer, Provider, Scope, SourceId, TypeId, TypeInfo, Want, World};
use v2_schema::Type;

use super::build::Builder;
use super::marks::{Flavors, PROVIDER, ProviderMark, SECTION, UNIT};
use super::provided::Provided;
use super::tools::{Parameter, Tools, module_of, own, type_name};
use crate::errors::{stop, to_core};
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
    /// The first error of Python that is not a mistake in the wiring.
    pub failed: Option<PyErr>,
}

impl<'t, 'py> PyWorld<'t, 'py> {
    pub fn new(tools: &'t Tools<'py>, config: Config, provided: Vec<Provided>) -> Self {
        Self {
            tools,
            config,
            sources: Vec::new(),
            by_source: HashMap::new(),
            types: Vec::new(),
            by_type: HashMap::new(),
            provided,
            failed: None,
        }
    }

    pub fn type_id(&mut self, ty: &Bound<'py, PyAny>) -> TypeId {
        let next = self.types.len() as TypeId;
        *self.by_type.entry(ty.as_ptr() as usize).or_insert_with(|| {
            self.types.push(ty.clone());
            next
        })
    }

    fn source_id(&mut self, object: &Bound<'py, PyAny>, how: How) -> SourceId {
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

    /// A class, a function or a ready object as a provider.
    pub fn describe(&mut self, source: &Bound<'py, PyAny>) -> PyResult<Provider> {
        let tools = self.tools;
        let class = source.is_instance_of::<PyType>();
        let function = !class && tools.is_callable_source(source)?;
        let mark = match (class, function) {
            (true, _) => own(source, PROVIDER)?,
            (_, true) => source.getattr_opt(PROVIDER)?,
            _ => None,
        };
        let mark: Option<ProviderMark<'py>> = mark.map(|mark| mark.extract()).transpose()?;
        let named = match class || function {
            true => source.clone(),
            false => source.get_type().into_any(),
        };
        let name: String = named.getattr("__name__")?.extract()?;
        let mut scope = Scope::App;
        let (mut label, mut flavors, mut gives) = (None, None, None);
        if let Some(mark) = mark {
            scope = match &*mark.scope {
                "app" => Scope::App,
                "request" => Scope::Request,
                other => stop!("{name}: scope is 'app' or 'request', not '{other}'"),
            };
            if mark
                .name
                .as_ref()
                .is_some_and(|name| name.trim().is_empty())
            {
                stop!("{name}: the name of a provider is a text, not empty");
            }
            label = mark.name;
            flavors = mark.flavor.map(|flavors| match flavors {
                Flavors::One(name) => vec![name],
                Flavors::Many(names) => names,
            });
            gives = mark.gives;
        }
        if let Some(names) = &flavors
            && (names.is_empty()
                || names
                    .iter()
                    .any(|one| !v2_config::FLAVORS.contains(&&**one)))
        {
            stop!(
                "{name}: flavor is one of {}, or a tuple of them",
                v2_config::FLAVORS.join(", ")
            );
        }
        if let Some(gives) = &gives {
            match class {
                true => self.check_gives(source, gives)?,
                false => stop!(
                    "{name}: gives= goes on a class. A function says what it gives in its return \
                     type."
                ),
            }
        }
        let (kind, how, gives) = if class {
            let kind = match own(source, UNIT)? {
                Some(_) => Kind::Unit,
                None => Kind::Class,
            };
            (kind, How::Returns, gives.unwrap_or_else(|| source.clone()))
        } else if function {
            let how = if tools.is_coroutine(source)? {
                How::Awaited
            } else if tools.is_async_generator(source)? {
                How::YieldsLater
            } else if tools.is_generator(source)? {
                How::Yields
            } else {
                How::Returns
            };
            (Kind::Function, how, self.returned(source, &name, how)?)
        } else {
            (Kind::Object, How::Returns, named.clone())
        };
        let module = module_of(&named);
        let line = match class {
            true => source.getattr("__firstlineno__").ok(),
            false => named
                .getattr("__code__")
                .and_then(|code| code.getattr("co_firstlineno"))
                .ok(),
        };
        let line = line.map_or_else(|| "?".into(), |line| line.to_string());
        Ok(Provider {
            source: self.source_id(source, how),
            name,
            kind,
            gives: self.type_id(&gives),
            scope,
            label,
            flavors,
            origin: format!("{module}:{line}"),
            module,
            waits: how != How::Returns,
        })
    }

    /// A class that says it gives an interface must have its members. Nothing
    /// is guessed.
    fn check_gives(&self, class: &Bound<'py, PyAny>, gives: &Bound<'py, PyAny>) -> PyResult<()> {
        let (name, wanted) = (type_name(class), type_name(gives));
        if !gives.is_instance_of::<PyType>() {
            stop!("{name}: gives is a class or a Protocol");
        }
        if self.tools.is_protocol(gives) {
            let mut missing = self.tools.members_of(gives)?;
            let hints = self.tools.hints(class, &name)?;
            missing.retain(|member| {
                !class.hasattr(&**member).unwrap_or(false)
                    && !hints.contains(&**member).unwrap_or(false)
            });
            if !missing.is_empty() {
                stop!(
                    "{name} says it gives {wanted}, but has no {}. Add them, or fix gives=.",
                    missing.join(", ")
                );
            }
        } else if !self.tools.is_subclass(class, gives)? {
            stop!("{name} says it gives {wanted}, but does not extend it.");
        }
        Ok(())
    }

    /// What a provider function returns, or yields.
    fn returned(
        &self,
        function: &Bound<'py, PyAny>,
        name: &str,
        how: How,
    ) -> PyResult<Bound<'py, PyAny>> {
        let tools = self.tools;
        let (wrappers, example): (&[&str], _) = match how {
            How::Yields => (&["Iterator", "Generator"], "Iterator[Db]"),
            How::YieldsLater => (&["AsyncIterator", "AsyncGenerator"], "AsyncIterator[Db]"),
            _ => (&[], "Db"),
        };
        let mut hint = tools.hints(function, name)?.get_item("return")?;
        if !wrappers.is_empty()
            && let Some(whole) = hint.take()
        {
            for wrapper in wrappers {
                if tools.is_origin(&whole, &tools.abc.getattr(*wrapper)?)? {
                    hint = tools.args(&whole)?.into_iter().next();
                }
            }
        }
        let class = hint.filter(|hint| {
            hint.is_instance_of::<PyType>() && !is_class::<pyo3::types::PyNone>(hint)
        });
        let Some(class) = class else {
            stop!("{name} must say what it provides, such as `-> {example}`");
        };
        if is_class::<Caller>(&class) {
            stop!("{name} cannot provide a Caller. It comes from the login.");
        }
        Ok(class)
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

    fn wants_of(&mut self, provider: &Provider) -> PyResult<Vec<Want>> {
        let source = self.sources[provider.source as usize].object.clone();
        let name = &provider.name;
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

    fn read_section(&mut self, ty: TypeId) -> PyResult<Option<Provider>> {
        let class = self.types[ty as usize].clone();
        let Some(section) = own(&class, SECTION)? else {
            return Ok(None);
        };
        let (py, name) = (self.tools.py, type_name(&class));
        let section: String = section.extract()?;
        if !free_section(&section) {
            stop!("{name}: '{section}' cannot be the name of a section for settings");
        }
        let shape = self.tools.shape(&class, &name)?;
        let secrets = match (&shape.ty, &shape.builder) {
            (Type::Object(fields), Builder::Object(_, builders)) => {
                let fields = fields.iter().zip(builders);
                let secret = fields.filter(|(_, (_, build))| matches!(build, Builder::Secret));
                secret.map(|(field, _)| field.name.clone()).collect()
            }
            _ => stop!("{name}: @settings goes on a class with typed fields"),
        };
        let read = self.config.read(
            &section,
            &SectionType {
                class: name.clone(),
                ty: shape.ty,
                secrets,
            },
        );
        let data = read.map_err(crate::errors::from_core)?;
        let made = match shape.builder.data(py, &data) {
            Ok(made) => made,
            // The class checks itself.
            Err(error) => stop!("vector.toml [{section}]: {}", error.value(py)),
        };
        Ok(Some(Provider {
            source: self.source_id(&made, How::Returns),
            name,
            kind: Kind::Settings,
            gives: ty,
            scope: Scope::App,
            label: None,
            flavors: None,
            module: module_of(&class),
            origin: format!("vector.toml [{section}]"),
            waits: false,
        }))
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
                true => own(&value, UNIT)?.is_none() && own(&value, PROVIDER)?.is_some(),
                false => self.tools.is_function(&value)? && value.hasattr(PROVIDER)?,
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
        let read = self.read_section(ty);
        self.keep(read)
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
