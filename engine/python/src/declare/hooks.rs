//! `@on_start` and `@on_stop`. Every object that is made once for the app runs
//! them. A mark that can never run is refused here, for the start and for
//! `vector2 check`. Nothing of this is done for a request.

use std::path::{Path, PathBuf};

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyType};
use v2_inject::{Kind, Provider, Step};

use super::marks::{ALONE, Flavors, HOOK, HookMark, PROVIDER, ProviderMark, ROLE, RoleMark, UNIT};
use super::tools::{Tools, own, type_name};
use super::world::PyWorld;
use crate::errors::stop;

const MAX_TIMEOUT: f64 = 600.0;

pub(crate) struct Hook {
    /// The step of the start that makes the object.
    pub step: usize,
    pub method: String,
    /// `Orders.warm_up`
    pub name: String,
    pub starts: bool,
    pub timeout: f64,
    pub alone: bool,
}

/// The class of the object that a provider gives, if the app writes it.
fn class_of<'py>(world: &PyWorld<'_, 'py>, provider: &Provider) -> Option<Bound<'py, PyAny>> {
    let source = || world.sources[provider.source as usize].object.clone();
    match provider.kind {
        Kind::Unit | Kind::Class => Some(source()),
        Kind::Function => Some(world.types[provider.gives as usize].clone()),
        Kind::Object => Some(source().get_type().into_any()),
        // The service behind a contract is a step of its own.
        Kind::Settings | Kind::Caller | Kind::List | Kind::Module | Kind::Contract => None,
    }
}

/// The marked members of a class and its bases: the bases first, each in the
/// order it is written. A name that is defined again counts once, as Python
/// sees it.
fn marked<'py>(class: &Bound<'py, PyAny>) -> PyResult<Vec<(String, Bound<'py, PyAny>, HookMark)>> {
    let members = PyDict::new(class.py());
    let order: Vec<_> = class.cast::<PyType>()?.mro().iter().collect();
    for one in order.iter().rev() {
        members.call_method1("update", (one.getattr("__dict__")?,))?;
    }
    let mut found = Vec::new();
    for (name, member) in members.iter() {
        // Nothing else is looked into: no property of the app runs here.
        let kind = member.get_type().name()?.to_string_lossy().into_owned();
        let function = match &*kind {
            "function" => member.clone(),
            "staticmethod" | "classmethod" => member.getattr("__func__")?,
            _ => continue,
        };
        if let Some(mark) = function.getattr_opt(HOOK)? {
            found.push((name.extract()?, member, mark.extract()?));
        }
    }
    Ok(found)
}

/// The hooks of every object that is made at the start, in the order of the
/// steps: what an object needs comes before it.
pub(crate) fn hooks_of_start<'py>(
    tools: &Tools<'py>,
    world: &PyWorld<'_, 'py>,
    start: &[Step],
) -> PyResult<Vec<Hook>> {
    let mut hooks = Vec::new();
    for (step, one) in start.iter().enumerate() {
        let Some(class) = class_of(world, &one.provider) else {
            continue;
        };
        if !class.is_instance_of::<PyType>() {
            continue;
        }
        keep_made(&class)?;
        for (method, member, HookMark { when, timeout, alone }) in marked(&class)? {
            let name = format!("{}.{method}", type_name(&class));
            if !tools.is_function(&member)? || !tools.is_coroutine(&member)? {
                stop!("{name}: a start or stop hook is an `async def` method");
            }
            // The call of the engine gives nothing: said now, not at the stop.
            if takes_value(tools, &class, &method)? {
                stop!("{name}: a start or stop hook takes no value. Ask for what it needs in __init__ or as a field.");
            }
            if !(timeout > 0.0 && timeout <= MAX_TIMEOUT) {
                stop!("{name}: timeout is a number of seconds from 0 to {MAX_TIMEOUT}, not {timeout}");
            }
            hooks.push(Hook {
                step,
                method,
                name,
                starts: when == "start",
                timeout,
                alone,
            });
        }
    }
    Ok(hooks)
}

/// Whether the method, as the engine calls it, needs an argument.
fn takes_value(tools: &Tools<'_>, class: &Bound<'_, PyAny>, method: &str) -> PyResult<bool> {
    let inspect = tools.py.import("inspect")?;
    let found = inspect.call_method1("getattr_static", (class, method))?;
    // `self` or `cls`; a static method has neither.
    let given = usize::from(found.get_type().name()? != "staticmethod");
    let function = match found.getattr_opt("__func__")? {
        Some(function) => function,
        None => found,
    };
    let signature = inspect.call_method1("signature", (function,))?;
    let arguments = pyo3::types::PyTuple::new(tools.py, (0..given).map(|_| tools.py.None()).collect::<Vec<_>>())?;
    Ok(signature.getattr("bind")?.call1(arguments).is_err())
}

/// Says that a mark of this class and of its bases has nothing to be refused
/// for: the app makes it, or would in another flavor.
pub(crate) fn keep_made(class: &Bound<'_, PyAny>) -> PyResult<()> {
    let Ok(class) = class.cast::<PyType>() else {
        return Ok(());
    };
    let made = class.py().import("vector2.declare")?.getattr("_made")?;
    for base in class.mro().iter() {
        // `object` and the classes of C cannot be kept, and need not be.
        let _ = made.call_method1("add", (base,));
    }
    Ok(())
}

/// A class that is made for each request has no start and no stop.
pub(crate) fn refuse_per_request(class: &Bound<'_, PyAny>) -> PyResult<()> {
    if !class.is_instance_of::<PyType>() {
        return Ok(());
    }
    if let Some((method, _, mark)) = marked(class)?.into_iter().next() {
        let (name, when) = (type_name(class), mark.when);
        stop!(
            "{name}.{method}: {name} is made for each request, so @on_{when} never runs. Make it \
             once for the app (scope=\"app\"), or do the work in a @provider function that yields."
        );
    }
    Ok(())
}

/// Whether nothing has to be said about a class: the app makes it or a class
/// below it, it is a unit that is not listed, or it is of another flavor.
fn excused(class: &Bound<'_, PyAny>, made: &Bound<'_, PyAny>, flavor: &str) -> PyResult<bool> {
    if made.contains(class)? || own(class, UNIT)?.is_some() {
        return Ok(true);
    }
    let part: Option<RoleMark> = own(class, ROLE)?.map(|one| one.extract()).transpose()?;
    let provider: Option<ProviderMark> = own(class, PROVIDER)?.map(|one| one.extract()).transpose()?;
    let flavors = part.and_then(|one| one.flavor).or_else(|| provider.and_then(|one| one.flavor));
    let elsewhere = match flavors {
        Some(Flavors::One(name)) => name != flavor,
        Some(Flavors::Many(names)) => !names.iter().any(|name| name == flavor),
        None => false,
    };
    if elsewhere {
        return Ok(true);
    }
    for below in class.call_method0("__subclasses__")?.try_iter()? {
        if excused(&below?, made, flavor)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A method of a class of the app that runs by itself: with a start or stop mark,
/// or with work of a module that nobody calls. Or such a function outside a class.
struct Marked<'py> {
    /// `Orders.warm_up`
    name: String,
    /// As the app writes it: `@on_start`, `@listen`.
    mark: String,
    /// `@on_start` or `@on_stop`, not work of a module.
    hook: bool,
    /// `Orders` and the class; None outside a class.
    owner: Option<(String, Bound<'py, PyAny>)>,
}

/// Every marked function in the code of the app.
fn marked_in<'py>(py: Python<'py>, folder: &Path) -> PyResult<Vec<Marked<'py>>> {
    let hooked = py.import("vector2.declare")?.getattr("_hooked")?;
    let loaded = py.import("sys")?.getattr("modules")?;
    let mut found = Vec::new();
    for function in hooked.call_method0("copy")?.try_iter()? {
        let function = function?;
        let name: String = function.getattr("__qualname__")?.extract()?;
        let module: String = function.getattr("__module__")?.extract()?;
        if name.contains("<locals>") {
            continue;
        }
        let Ok(module) = loaded.get_item(&module) else { continue };
        let file = module.getattr_opt("__file__")?.and_then(|file| file.extract::<PathBuf>().ok());
        let ours = file.is_some_and(|file| {
            file.starts_with(folder) && !file.components().any(|part| part.as_os_str() == "site-packages")
        });
        if !ours {
            continue;
        }
        let (mark, hook) = match (function.getattr_opt(HOOK)?, function.getattr_opt(ALONE)?) {
            (Some(hook), _) => (format!("@on_{}", hook.extract::<HookMark>()?.when), true),
            (None, Some(alone)) => (alone.extract()?, false),
            (None, None) => continue,
        };
        let Some((owners, _)) = name.rsplit_once('.') else {
            found.push(Marked { name, mark, hook, owner: None });
            continue;
        };
        let mut owner = Some(module);
        for part in owners.split('.') {
            owner = match owner {
                Some(one) => one.getattr_opt(part)?,
                None => None,
            };
        }
        let Some(class) = owner.filter(|one| one.is_instance_of::<PyType>()) else { continue };
        let owners = owners.to_owned();
        found.push(Marked { name, mark, hook, owner: Some((owners, class)) });
    }
    Ok(found)
}

/// What is marked in the code of the app and never runs: a method of a class
/// that no app of this process makes, or a function outside a class. Asked when
/// the app starts and by `check`, after every `App(...)` of the module is read.
/// Without `classes`, only functions outside a class are told: a class may then
/// be left out on purpose. Work of modules counts with `work`: in a process of
/// tests, a listener may belong to the app of another test.
pub(crate) fn unrun(py: Python<'_>, folder: &Path, flavor: &str, classes: bool, work: bool) -> PyResult<Vec<String>> {
    let made = py.import("vector2.declare")?.getattr("_made")?;
    let mut found = Vec::new();
    for Marked { name, mark, owner, hook } in marked_in(py, folder)? {
        if !hook && !work {
            continue;
        }
        let Some((owners, class)) = owner else {
            found.push(format!(
                "{name} is marked {mark}, but is not a method of a class, so it never runs. \
                 Move it into a @unit or a @service."
            ));
            continue;
        };
        if classes && !excused(&class, &made, flavor)? {
            found.push(format!(
                "{name} is marked {mark}, but the app never makes {owners}, so it never runs. \
                 Ask for {owners} in a unit or a service, list it in App(..., provide=[{owners}]) \
                 or in its Feature, or remove the mark. If a @provider function makes it, write \
                 {owners} as its return type."
            ));
        }
    }
    // The same message at every run.
    found.sort_unstable();
    Ok(found)
}

/// Stops for the first of them. `place`: folder, flavor and `classes`.
pub(crate) fn refuse_unrun(py: Python<'_>, place: &(PathBuf, String, bool), work: bool) -> PyResult<()> {
    match unrun(py, &place.0, &place.1, place.2, work)?.first() {
        Some(first) => stop!("{first}"),
        None => Ok(()),
    }
}

/// Marks of a `@unit` that no `App(...)` lists. A unit may be left out on
/// purpose, so the start goes on; `check` warns.
pub(crate) fn unlisted(py: Python<'_>, folder: &Path) -> PyResult<Vec<String>> {
    let made = py.import("vector2.declare")?.getattr("_made")?;
    let mut found = Vec::new();
    for Marked { name, mark, owner, .. } in marked_in(py, folder)? {
        let Some((owners, class)) = owner else { continue };
        if own(&class, UNIT)?.is_some() && !made_or_below(&class, &made)? {
            found.push(format!(
                "{name} is marked {mark}, but no App(...) lists the unit {owners}, so it never runs. \
                 List {owners} in App(...) or in its Feature, or remove the mark."
            ));
        }
    }
    found.sort_unstable();
    Ok(found)
}

/// Whether an app makes the class or a class below it.
fn made_or_below(class: &Bound<'_, PyAny>, made: &Bound<'_, PyAny>) -> PyResult<bool> {
    if made.contains(class)? {
        return Ok(true);
    }
    for below in class.call_method0("__subclasses__")?.try_iter()? {
        if made_or_below(&below?, made)? {
            return Ok(true);
        }
    }
    Ok(false)
}
