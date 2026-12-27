//! Errors of loading and starting modules. Each one says what to change.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadError {
    /// No folder of this name in the installed package.
    NotInstalled { name: String },
    /// `module.toml` is missing or wrong.
    Manifest { place: String, message: String },
    /// The library is missing or cannot be opened.
    Library { place: String, message: String },
    /// The table of the library is not the one this engine reads.
    Table { name: String, message: String },
    /// A service a module needs is not given by any module in use.
    Needs { name: String, need: String },
    /// A service in `uses` that no module in use gives.
    Uses { name: String, service: String },
    /// Two or more modules are named in a circle of needs.
    Cycle { names: Vec<String> },
    /// The same service is given by several modules and no entry picks one.
    Ambiguous {
        service: String,
        modules: Vec<String>,
    },
    /// A module refused its settings, or its check or open failed.
    Refused { name: String, message: String },
    /// Two modules with the same name are listed in use.
    Twice { name: String },
    /// The entry names a module that does not give the service.
    Entry {
        entry: String,
        module: String,
        service: String,
    },
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotInstalled { name } => write!(
                f,
                "the module {name} is not installed. Run: vector2 install {name}"
            ),
            Self::Manifest { place, message } => write!(f, "{place}: {message}"),
            Self::Library { place, message } => write!(
                f,
                "{place}: the library cannot be loaded ({message}). Install the module again, \
                 for this Python and this system."
            ),
            Self::Table { name, message } => write!(
                f,
                "the module {name} does not fit this engine: {message}. Install a release of the \
                 module that matches this vector2."
            ),
            Self::Needs { name, need } => write!(
                f,
                "the module {name} needs {need}, but no module in [modules] use gives it. Add it \
                 to use in vector.toml, or remove {name}."
            ),
            Self::Uses { name, service } => {
                // The first word names the module, but for the two that only hold
                // what their drivers share: there one of the drivers gives the service.
                let module = match service.split(['.', '/']).next().unwrap_or(service) {
                    "db" => "postgres (or another database)",
                    "storage" => "local (or another storage)",
                    word => word,
                };
                write!(
                    f,
                    "the module {name} uses {service}, but no module in [modules] use gives it. Run: \
                     vector2 install {module}, and add it to use in vector.toml."
                )
            }
            Self::Cycle { names } => write!(
                f,
                "the modules need each other in a circle: {}. No module of it can be opened first. \
                 Remove one of the needs, or move what they both use into a third module.",
                names.join(" -> ")
            ),
            Self::Ambiguous { service, modules } => write!(
                f,
                "the service {service} is given by {}. Name the one to use with an entry, for \
                 example @db(\"name\") with kind = \"module\" in its section in vector.toml.",
                modules.join(" and ")
            ),
            Self::Refused { name, message } => write!(f, "the module {name} refused: {message}"),
            Self::Twice { name } => write!(f, "the module {name} is listed twice in [modules] use"),
            Self::Entry {
                entry,
                module,
                service,
            } => write!(
                f,
                "the entry {entry} has kind {module}, but {module} does not give {service}. Fix \
                 the kind in vector.toml."
            ),
        }
    }
}

impl std::error::Error for LoadError {}
