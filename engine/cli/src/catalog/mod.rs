//! The catalog of all `modules/**/module.toml`, built into the program by
//! `build.rs`. Nothing is read from disk at run time, so a start is not slower.

pub mod model;

pub use model::{Module, ModuleCommand, ModuleProgram, State};

include!(concat!(env!("OUT_DIR"), "/catalog.rs"));

/// The installable module with this name, if there is one.
pub fn installable(name: &str) -> Option<&'static Module> {
    MODULES.iter().find(|module| module.name == Some(name))
}

/// The module or part with this id, installable or not.
pub fn any(id: &str) -> Option<&'static Module> {
    MODULES.iter().find(|module| module.id() == id)
}

/// Every module of the catalog that gives the command `word`, in catalog order.
pub fn commands(word: &str) -> Vec<(&'static Module, &'static ModuleCommand)> {
    MODULES
        .iter()
        .filter_map(|module| {
            module
                .commands
                .iter()
                .find(|command| command.name == word)
                .map(|command| (module, command))
        })
        .collect()
}

/// Whether `id` is a service (`db.run/1`) and not a module name.
pub fn is_service(id: &str) -> bool {
    id.contains('/')
}
