//! The objects of the installed modules (`[[provides]]` in module.toml). The graph
//! is offered one for each entry, and makes it only when someone asks for it.
//! Nothing is imported here: a class that the application did not import cannot be
//! asked for, so it is only looked up in `sys.modules`.

use pyo3::prelude::*;
use pyo3::types::PyType;
use v2_inject::{Kind, Offer, Provider, Role, Scope, SourceId, TypeId};
use v2_loader::Provides;

use super::tools::module_of;
use super::world::{How, PyWorld, SourceInfo};
use crate::errors::stop;

/// One class that a module in use provides, with the entries of that module.
#[derive(Debug, Clone)]
pub(crate) struct Provided {
    /// The install name of the module.
    pub module: String,
    pub spec: Provides,
    /// The names of the entries of vector.toml that are of this module.
    pub entries: Vec<String>,
}

/// A class and every entry that any module in use gives an object of it for.
struct Group<'py> {
    class: Bound<'py, PyAny>,
    module: String,
    names: Vec<String>,
    /// Its objects stand for entries.
    entry: bool,
}

/// The class, if the application imported it.
fn imported<'py>(sys: &Bound<'py, PyAny>, spec: &Provides) -> PyResult<Option<Bound<'py, PyAny>>> {
    let module = sys.call_method1("get", (&spec.python,))?;
    match module.is_none() {
        true => Ok(None),
        false => module.getattr_opt(&*spec.class),
    }
}

impl<'py> PyWorld<'_, 'py> {
    /// One offer for each entry of each provided class. Several modules may
    /// provide one class (each storage does), so the entries are put together.
    pub(super) fn offers(&mut self) -> PyResult<Vec<Offer>> {
        if self.provided.is_empty() {
            return Ok(Vec::new());
        }
        let sys = self.tools.py.import("sys")?.getattr("modules")?;
        let mut groups: Vec<Group<'py>> = Vec::new();
        for provided in &self.provided {
            let Some(class) = imported(&sys, &provided.spec)? else {
                continue;
            };
            if !class.is_instance_of::<PyType>() {
                stop!(
                    "the module {} provides {}:{}, which is not a class. Install the module again.",
                    provided.module,
                    provided.spec.python,
                    provided.spec.class
                );
            }
            let at = groups.iter().position(|group| group.class.is(&class));
            let at = at.unwrap_or_else(|| {
                groups.push(Group {
                    class,
                    module: provided.module.clone(),
                    names: Vec::new(),
                    entry: provided.spec.entry,
                });
                groups.len() - 1
            });
            // Without entries there is one object, under the name "".
            let one = [String::new()];
            let entries = match provided.spec.entry {
                true => &provided.entries[..],
                false => &one[..],
            };
            for name in entries {
                if !groups[at].names.contains(name) {
                    groups[at].names.push(name.clone());
                }
            }
        }
        let mut offers = Vec::new();
        for group in groups {
            let alone = group.names.len() == 1 && !group.names[0].is_empty();
            let name: String = group.class.getattr("__name__")?.extract()?;
            let gives: TypeId = self.type_id(&group.class);
            let module = module_of(&group.class);
            for entry in group.names {
                // Each entry is an object of its own, so each has its own number.
                let source = self.sources.len() as SourceId;
                if group.entry {
                    self.with_entry.insert(source);
                }
                self.sources.push(SourceInfo {
                    object: group.class.clone(),
                    how: How::Returns,
                });
                offers.push(Offer {
                    provider: Provider {
                        source,
                        name: name.clone(),
                        kind: Kind::Module,
                        gives,
                        scope: Scope::App,
                        label: (!entry.is_empty()).then_some(entry),
                        flavors: None,
                        module: module.clone(),
                        origin: format!("the module {}", group.module),
                        waits: false,
                        role: Role::Plain,
                        feature: None,
                    },
                    alone,
                });
            }
        }
        Ok(offers)
    }

    /// Why a class that a module provides has no object here: the module has no
    /// entry, or it is installed and not in use. Only for the message of an error.
    pub(super) fn why_not(&mut self, ty: TypeId) -> PyResult<Option<String>> {
        let class = self.types[ty as usize].clone();
        let sys = self.tools.py.import("sys")?.getattr("modules")?;
        let fits = |spec: &Provides| -> PyResult<bool> {
            Ok(imported(&sys, spec)?.is_some_and(|found| found.is(&class)))
        };
        let mut in_use = Vec::new();
        for provided in &self.provided {
            if fits(&provided.spec)? {
                // It has objects, only not under the name that was asked for.
                if !provided.spec.entry || !provided.entries.is_empty() {
                    return Ok(None);
                }
                in_use.push(provided.module.as_str());
            }
        }
        if !in_use.is_empty() {
            return Ok(Some(format!(
                "vector.toml has no section with kind = \"{}\". Add one, such as [NAME] with kind = \"{}\"",
                in_use.join("\" or \""),
                in_use[0]
            )));
        }
        // A broken or unreadable module is not this error.
        let Ok(folders) = std::fs::read_dir(crate::host::installed_root(self.tools.py)?) else {
            return Ok(None);
        };
        let mut found = Vec::new();
        for folder in folders.flatten() {
            let Ok(manifest) = v2_loader::read_manifest(&folder.path()) else {
                continue;
            };
            for spec in &manifest.provides {
                if fits(spec)? {
                    found.push(manifest.name.clone());
                    break;
                }
            }
        }
        found.sort_unstable();
        Ok(match found.as_slice() {
            [] => None,
            [one] => Some(format!(
                "it comes from the module {one}, which is not in use. Add \"{one}\" to [modules] use in vector.toml"
            )),
            several => Some(format!(
                "it comes from a module that is not in use. Add one of {} to [modules] use in vector.toml",
                several.join(", ")
            )),
        })
    }
}
