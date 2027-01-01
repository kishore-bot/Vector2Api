//! The environment that `vector2 build` runs in: its Python and its modules.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::Value as Json;
use toml::{Table, Value};

use crate::tools;

/// Programs for the developer only. In `[modules] use` they stay known, because the
/// start asks for each name there, but the program itself stays out.
pub const TOOLS: [&str; 4] = ["build", "context", "format", "guard"];

const ASK: &str = "import importlib.metadata as m, importlib.util as u, json, sys
s = u.find_spec('vector2')
def version():
    try: return m.version('vector2api')
    except m.PackageNotFoundError: return ''
print(json.dumps({'version': '.'.join(map(str, sys.version_info[:3])), 'plain': sys.version_info[3] == 'final' and not getattr(sys, 'abiflags', ''),
    'package': s and s.submodule_search_locations[0], 'engine': version()}))";

pub struct Environment {
    pub python: PathBuf,
    /// Of Python, such as `3.15.3`.
    pub version: String,
    /// The `vector2` folder.
    pub package: PathBuf,
    /// The version of the engine.
    pub engine: String,
}

impl Environment {
    /// The Python beside this program, as `vector2 install` put it there.
    ///
    /// # Errors
    /// There is none, or it has no vector2.
    pub fn read() -> Result<Self, String> {
        let name = if cfg!(windows) { "python.exe" } else { "python" };
        let own = std::env::current_exe().ok().and_then(|own| own.parent().map(|bin| bin.join(name)));
        let python = own.filter(|file| file.exists()).ok_or("v2-build stands beside no Python. Install it with: vector2 install build")?;
        let said = tools::output(std::process::Command::new(&python).args(["-I", "-c", ASK]))?;
        let facts: Json = serde_json::from_str(said.trim()).map_err(|_| "this Python did not say its version")?;
        let word = |key: &str| facts[key].as_str().unwrap_or_default().to_owned();
        if word("package").is_empty() {
            return Err(format!("{} has no vector2api", python.display()));
        }
        if facts["plain"] != true {
            return Err("vector2 build needs a finished Python with the GIL: a test version or a free-threaded one has no wheels".into());
        }
        Ok(Self { python, version: word("version"), package: word("package").into(), engine: word("engine") })
    }

    /// `3.15`.
    pub fn short(&self) -> &str {
        self.version.rsplit_once('.').map_or(&self.version, |(short, _)| short)
    }

    /// The names of the installed modules.
    pub fn installed(&self) -> BTreeSet<String> {
        let entries = std::fs::read_dir(&self.package).into_iter().flatten().flatten();
        entries.filter(|one| one.path().join("module.toml").is_file()).filter_map(|one| one.file_name().into_string().ok()).collect()
    }
}

/// `names` and the modules that they need by name, in order.
///
/// # Errors
/// One is not installed here.
pub fn with_needed(package: &Path, names: &[String]) -> Result<BTreeSet<String>, String> {
    let mut found = BTreeSet::new();
    let mut open: Vec<String> = names.to_vec();
    while let Some(name) = open.pop() {
        if found.contains(&name) {
            continue;
        }
        let text = std::fs::read_to_string(package.join(&name).join("module.toml"))
            .map_err(|_| format!("the module {name} is in use and not installed here. Run: vector2 install {name}"))?;
        let table: Table = text.parse().map_err(|_| format!("the module.toml of {name} is damaged. Install {name} again"))?;
        let needs = table.get("module").and_then(|module| module.get("needs")).and_then(Value::as_array);
        // `db.run/1` is a service: which module gives it is the choice of the developer.
        open.extend(needs.into_iter().flatten().filter_map(Value::as_str).filter(|need| !need.contains(['/', '?'])).map(str::to_owned));
        found.insert(name);
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_module_brings_what_it_needs_by_name() {
        let folder = tempfile::tempdir().unwrap();
        for (name, needs) in [("sqlite", "[\"db\", \"wire.write/1\"]"), ("db", "[]"), ("csv", "[]")] {
            std::fs::create_dir(folder.path().join(name)).unwrap();
            std::fs::write(folder.path().join(name).join("module.toml"), format!("[module]\nname = \"{name}\"\nneeds = {needs}\n")).unwrap();
        }
        let found = with_needed(folder.path(), &["sqlite".into()]).unwrap();
        assert_eq!(found.iter().map(String::as_str).collect::<Vec<_>>(), ["db", "sqlite"]);
        assert!(with_needed(folder.path(), &["jobs".into()]).unwrap_err().contains("vector2 install jobs"));
    }
}
