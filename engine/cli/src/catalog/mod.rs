//! The catalog of all `modules/**/module.toml`, built into the program by
//! `build.rs`. Nothing is read from disk at run time, so a start is not slower.

pub mod model;

pub use model::{Module, State};

include!(concat!(env!("OUT_DIR"), "/catalog.rs"));

/// The installable module with this name, if there is one.
pub fn installable(name: &str) -> Option<&'static Module> {
    MODULES.iter().find(|module| module.name == Some(name))
}

/// The module or part with this id, installable or not.
pub fn any(id: &str) -> Option<&'static Module> {
    MODULES.iter().find(|module| module.id() == id)
}

/// Whether `id` is a service (`db.execute/1`) and not a module name.
pub fn is_service(id: &str) -> bool {
    id.contains('/')
}
