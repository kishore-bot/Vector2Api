//! Finds the module.toml files under `modules/` and reads what the packer needs.
//! A `name` entry is an installable module. A `part` entry is linked into the
//! modules that need it and is never installed on its own.

use serde::Deserialize;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Planned,
    Trial,
    Ready,
}

#[derive(Debug, Deserialize)]
struct ModuleToml {
    module: Section,
    #[serde(default)]
    programs: Vec<Program>,
}

#[derive(Debug, Deserialize)]
struct Program {
    program: String,
}

#[derive(Debug, Deserialize)]
struct Section {
    name: Option<String>,
    part: Option<String>,
    #[serde(default)]
    about: String,
    state: Option<State>,
    #[serde(default)]
    needs: Vec<String>,
    #[serde(default)]
    gives: Vec<String>,
    /// `library = false`: Python declarations only, so no library is built.
    #[serde(default = "with_library")]
    library: bool,
}

fn with_library() -> bool {
    true
}

/// One module.toml and the folder it lives in.
#[derive(Debug)]
pub struct Module {
    pub dir: PathBuf,
    pub toml_path: PathBuf,
    pub name: Option<String>,
    pub part: Option<String>,
    pub about: String,
    pub state: Option<State>,
    pub needs: Vec<String>,
    pub gives: Vec<String>,
    /// False for Python declarations only: no library is built or packed.
    pub library: bool,
    /// The binaries of `[[programs]]`, which the wheel puts in `bin`.
    pub programs: Vec<String>,
}

/// Every module.toml under `modules_dir`, in a stable order.
pub fn scan(modules_dir: &Path) -> Result<Vec<Module>, String> {
    if !modules_dir.is_dir() {
        return Err(format!("no modules folder at {}", modules_dir.display()));
    }
    let mut found = Vec::new();
    visit(modules_dir, &mut found)?;
    found.sort_by(|a, b| a.toml_path.cmp(&b.toml_path));
    Ok(found)
}

fn visit(dir: &Path, found: &mut Vec<Module>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    for entry in entries {
        let path = entry
            .map_err(|e| format!("cannot read an entry of {}: {e}", dir.display()))?
            .path();
        if path.is_dir() {
            visit(&path, found)?;
        } else if path.file_name().is_some_and(|n| n == "module.toml") {
            found.push(read(&path)?);
        }
    }
    Ok(())
}

/// Reads one module.toml. The error names the file and the key to fix.
pub fn read(toml_path: &Path) -> Result<Module, String> {
    let text = fs::read_to_string(toml_path)
        .map_err(|e| format!("cannot read {}: {e}", toml_path.display()))?;
    let read = toml::from_str::<ModuleToml>(&text)
        .map_err(|e| format!("{} is not valid: {e}", toml_path.display()))?;
    let (section, programs) = (read.module, read.programs);
    match (&section.name, &section.part) {
        (Some(_), Some(_)) => {
            return Err(format!(
                "{} sets both name and part; a module sets name, a part sets part",
                toml_path.display()
            ));
        }
        (None, None) => {
            return Err(format!(
                "{} sets neither name nor part; add name = \"...\" for a module",
                toml_path.display()
            ));
        }
        _ => {}
    }
    if section.name.is_some() && section.state.is_none() {
        return Err(format!(
            "{} has no state; set state = \"planned\", \"trial\" or \"ready\"",
            toml_path.display()
        ));
    }
    Ok(Module {
        dir: toml_path.parent().map_or_else(PathBuf::new, Path::to_path_buf),
        toml_path: toml_path.to_path_buf(),
        name: section.name,
        part: section.part,
        about: section.about,
        state: section.state,
        needs: section.needs,
        gives: section.gives,
        library: section.library,
        programs: programs.into_iter().map(|one| one.program).collect(),
    })
}

/// The module called `name`. Refuses a part, and a name that matches nothing or twice.
pub fn find<'a>(modules: &'a [Module], name: &str) -> Result<&'a Module, String> {
    if modules.iter().any(|m| m.part.as_deref() == Some(name)) {
        return Err(format!(
            "{name} is a part, not an installable module: parts are linked into the modules \
             that need them. Pack one of those modules instead"
        ));
    }
    let matches: Vec<&Module> = modules
        .iter()
        .filter(|m| m.name.as_deref() == Some(name))
        .collect();
    match matches.as_slice() {
        [] => Err(format!(
            "no module named {name}: add modules/<area>/{name}/module.toml with name = \"{name}\""
        )),
        [only] => Ok(*only),
        _ => Err(format!(
            "{} module.toml files name {name}; keep one and rename the others",
            matches.len()
        )),
    }
}

/// The needs that become `Requires-Dist` lines of the wheel.
///
/// A service (a need with `/`, such as `db.run/1`) is not pinned: several
/// modules may give it and the user picks one in vector.toml. A part is linked
/// in at build time, so it is not installed either. A need that is neither a
/// module nor a part is an error, because it would be a typo.
pub fn installable_needs(target: &Module, modules: &[Module]) -> Result<Vec<String>, String> {
    let mut installable = Vec::new();
    for need in &target.needs {
        if need.contains('/') {
            continue;
        }
        let is_module = modules.iter().any(|m| m.name.as_deref() == Some(need.as_str()));
        let is_part = modules.iter().any(|m| m.part.as_deref() == Some(need.as_str()));
        if is_module {
            installable.push(need.clone());
        } else if !is_part {
            return Err(format!(
                "{} needs {need:?}, which is no module or part under modules/; fix the name in its module.toml",
                target.toml_path.display()
            ));
        }
    }
    Ok(installable)
}
