//! Where the app and its Python are: the folder of the app, the Python that
//! runs the command, and the `vector2` package of that Python.

use std::fs;
use std::path::PathBuf;

use crate::catalog::{self, Module};
use crate::edit::{file, project};

/// The Python that runs the command, from `sys.executable`, and the app folder.
pub struct Env {
    pub python: String,
    /// Of that Python: major and minor.
    pub version: (u8, u8),
    pub folder: PathBuf,
    /// The `vector2` folder of the running Python (its parent is site-packages).
    pub package: PathBuf,
}

/// An installed module that does not belong to the engine beside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Behind {
    pub name: String,
    pub version: String,
    pub engine: String,
}

impl Behind {
    pub fn text(&self) -> String {
        format!("{} is {}, the engine is {}", self.name, self.version, self.engine)
    }
}

/// What to do about it.
pub const UPDATE: &str = "Run: vector2 update";

impl Env {
    pub fn pyproject(&self) -> PathBuf {
        self.folder.join("pyproject.toml")
    }

    pub fn config(&self) -> PathBuf {
        self.folder.join("vector.toml")
    }

    /// Installed means the module's folder is in the package with its module.toml.
    pub fn installed(&self, name: &str) -> bool {
        self.package.join(name).join("module.toml").is_file()
    }

    /// The version of the installed wheel, from its `.dist-info` folder.
    pub fn version_of(&self, name: &str) -> Option<String> {
        let site = self.package.parent()?;
        let prefix = format!("{}-", dist_of(name).replace('-', "_"));
        let entries = fs::read_dir(site).ok()?;
        for entry in entries.flatten() {
            let file = entry.file_name();
            let file = file.to_string_lossy();
            let Some(rest) = file.strip_prefix(&prefix) else {
                continue;
            };
            if let Some(version) = rest.strip_suffix(".dist-info") {
                return Some(version.to_string());
            }
        }
        None
    }

    /// The version of the installed engine wheel. `None`: it runs from its source.
    pub fn engine_version(&self) -> Option<String> {
        self.packages().into_iter().find(|(name, _)| name.is_empty()).map(|(_, version)| version)
    }

    /// The installed modules, by name, with their version. Also one that this
    /// engine does not know any more.
    pub fn modules(&self) -> Vec<(String, String)> {
        let mut all = self.packages();
        all.retain(|(name, _)| !name.is_empty() && self.installed(name));
        all.sort();
        all
    }

    /// The installed modules of another version than the engine.
    pub fn behind(&self) -> Vec<Behind> {
        let Some(engine) = self.engine_version() else { return Vec::new() };
        let other = self.modules().into_iter().filter(|(_, version)| *version != engine);
        other.map(|(name, version)| Behind { name, version, engine: engine.clone() }).collect()
    }

    /// Our wheels beside the package, from their `.dist-info` folders. The engine
    /// has no name here.
    fn packages(&self) -> Vec<(String, String)> {
        let Some(entries) = self.package.parent().and_then(|site| fs::read_dir(site).ok()) else {
            return Vec::new();
        };
        let ours = entries.flatten().filter_map(|entry| {
            let file = entry.file_name();
            let (name, version) = file.to_str()?.strip_suffix(".dist-info")?.split_once('-')?;
            let name = name.strip_prefix("vector2api")?;
            let name = if name.is_empty() { name } else { name.strip_prefix('_')? };
            Some((name.to_owned(), version.to_owned()))
        });
        ours.collect()
    }

    /// The names in `vector.toml` under `[modules] use`.
    pub fn in_use(&self) -> Result<Vec<String>, String> {
        let text = file::read_optional(&self.config())?;
        let lists = text.map(|text| project::module_lists(&text)).transpose()?;
        let base = lists.into_iter().flatten().find(|(table, _)| table == "modules");
        Ok(base.map(|(_, names)| names).unwrap_or_default())
    }
}

/// The wheel name of a module: `vector2api-NAME`.
pub fn dist_of(name: &str) -> String {
    format!("vector2api-{name}")
}

/// Whether a dependency line is for this module: `vector2api-NAME` with an
/// optional version after it.
pub fn is_dep_of(value: &str, name: &str) -> bool {
    let dist = dist_of(name);
    match value.strip_prefix(&dist) {
        Some(rest) => rest.is_empty() || rest.starts_with(['=', '<', '>', '!', '~', ';', '[', ' ']),
        None => false,
    }
}

/// The installable modules that are installed now.
pub fn installed_names(env: &Env) -> Vec<&'static Module> {
    catalog::MODULES
        .iter()
        .filter(|module| module.name.is_some_and(|name| env.installed(name)))
        .collect()
}
