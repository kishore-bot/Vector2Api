//! A class, a function or a ready object, described as a provider.

use pyo3::prelude::*;
use pyo3::types::PyType;
use v2_inject::{Kind, Provider, Role, Scope};

use super::contract::is_contract;
use super::givers::refuse_marks;
use super::hooks::{keep_made, refuse_per_request};
use super::marks::{Flavors, PROVIDER, ProviderMark, ROLE, RoleMark, UNIT};
use super::tools::{module_of, own, type_name};
use super::world::{How, PyWorld};
use crate::errors::stop;
use crate::values::{Caller, is_class};

impl Flavors {
    fn names(self) -> Vec<String> {
        match self {
            Self::One(name) => vec![name],
            Self::Many(names) => names,
        }
    }
}

impl<'py> PyWorld<'_, 'py> {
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
        // A ready object has the part of its class.
        let part = match function {
            true => source.getattr_opt(ROLE)?,
            false => own(&named, ROLE)?,
        };
        let part: Option<RoleMark> = part.map(|mark| mark.extract()).transpose()?;
        if part.is_some() {
            if function {
                stop!("{name}: @service and @repo go on a class");
            }
            if mark.is_some() || own(&named, UNIT)?.is_some() {
                stop!("{name}: use only one of @unit, @service, @repo and @provider");
            }
        }
        let mut lazy = false;
        let mut role = Role::Plain;
        let mut scope = Scope::App;
        let (mut label, mut flavors, mut gives) = (None, None, None);
        if let Some(part) = part {
            role = match &*part.role {
                "repo" => Role::Repo,
                _ => Role::Service,
            };
            lazy = part.lazy;
            // A ready object is used where it is listed.
            flavors = part.flavor.filter(|_| class).map(Flavors::names);
        }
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
            lazy = mark.lazy;
            if lazy {
                can_wait(&name, function, scope)?;
            }
            label = mark.name;
            flavors = mark.flavor.map(Flavors::names);
            gives = mark.gives;
        }
        known_flavors(&name, flavors.as_deref())?;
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
        if class {
            refuse_marks(source)?;
        }
        if kind != Kind::Object && is_contract(&gives)? && !gives.is(source) {
            stop!(
                "{name} gives the contract {}, but only a @service gives one: write class \
                 TheService({}), marked @service.",
                type_name(&gives),
                type_name(&gives)
            );
        }
        // The class itself, and for a function what it says that it gives.
        let made_class = if class { source } else { &gives };
        if scope == Scope::Request {
            refuse_per_request(made_class)?;
        }
        let flavor = &self.config.flavor;
        if flavors.as_ref().is_some_and(|names| !names.contains(flavor)) {
            keep_made(made_class)?;
        }
        let module = module_of(&named);
        let line = match class {
            true => source.getattr("__firstlineno__").ok(),
            false => named
                .getattr("__code__")
                .and_then(|code| code.getattr("co_firstlineno"))
                .ok(),
        };
        // As a number of Rust: `to_string()` would call `str()` in Python, which takes a
        // pending Ctrl+C and prints it as "Exception ignored in".
        let line = line.and_then(|line| line.extract::<u32>().ok());
        let line = line.map_or_else(|| "?".into(), |line| line.to_string());
        let feature = match class || function {
            true => self.features.of(source, &module),
            false => self.features.of(named.as_any(), &module),
        };
        let source = self.source_id(source, how);
        // An object that the app gives is made already.
        if lazy && class {
            self.lazy.insert(source);
        }
        Ok(Provider {
            role,
            feature,
            source,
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
}

/// `lazy=True` needs a class: only then there is an empty object to fill later.
fn can_wait(name: &str, function: bool, scope: Scope) -> PyResult<()> {
    if function {
        stop!(
            "{name}: lazy=True goes on a class. What a function gives is not known before it runs. Write a class, \
             and load in its __init__ or @on_start."
        );
    }
    if scope == Scope::Request {
        stop!("{name}: lazy=True does not go with scope='request': it is made for each request already");
    }
    Ok(())
}

fn known_flavors(name: &str, flavors: Option<&[String]>) -> PyResult<()> {
    let Some(names) = flavors else { return Ok(()) };
    if names.is_empty() || names.iter().any(|one| !v2_config::FLAVORS.contains(&&**one)) {
        stop!("{name}: flavor is one of {}, or a tuple of them", v2_config::FLAVORS.join(", "));
    }
    Ok(())
}
