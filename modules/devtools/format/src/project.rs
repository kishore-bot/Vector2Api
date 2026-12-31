//! The other files of the project: what they import and which names they read.
//! One file alone cannot see that another one takes a name from it.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::ruff;

/// The most that is read. Past it no unused import is removed.
const MOST_FILES: usize = 5_000;
const MOST_BYTES: usize = 64 << 20;

/// Files that a server is started with, as `main:app`.
pub const STARTED: [&str; 4] = ["app.py", "main.py", "asgi.py", "wsgi.py"];
const SCRIPT_FOLDERS: [&str; 5] = ["scripts", "tools", "bin", "examples", "benchmarks"];

#[derive(Default)]
struct Other {
    /// (module, name) of `from module import name`, with relative modules worked out.
    taken: HashSet<(String, String)>,
    /// Modules it imports in any form.
    loads: HashSet<String>,
    /// Modules it takes everything from.
    stars: HashSet<String>,
    uses: HashSet<String>,
    /// Names that import a module, such as `import a.b as s`.
    modules: Vec<(String, String)>,
    text: String,
}

#[derive(Default)]
pub struct Project {
    files: HashMap<String, Other>,
    /// The first part of every module of the project.
    own: HashSet<String>,
    /// Every folder and file name. The app may be imported from a folder below the root.
    names: HashSet<String>,
    /// False when not every file could be read.
    pub complete: bool,
}

/// `features/orders/__init__.py` is `features.orders`.
pub fn module_of(path: &str) -> String {
    let path = path.strip_prefix("src/").unwrap_or(path);
    let path = path.strip_suffix(".py").unwrap_or(path);
    let path = path.strip_suffix("/__init__").unwrap_or(path);
    path.replace('/', ".")
}

/// Whether the file is one of the tests.
pub fn is_test(path: &str) -> bool {
    let (folders, name) = path.rsplit_once('/').unwrap_or(("", path));
    name.starts_with("test_")
        || name.ends_with("_test.py")
        || name == "conftest.py"
        || folders.split('/').any(|one| one == "tests" || one == "test")
}

/// `apps.shop.unit`, `shop.unit` and `unit`: what another file may call a
/// module depends on the folder it is imported from.
fn endings(module: &str) -> Vec<&str> {
    std::iter::once(module).chain(module.match_indices('.').map(|(at, _)| &module[at + 1..])).collect()
}

/// The module that `written` means in the file `path`.
pub fn absolute(path: &str, written: &str) -> String {
    let name = written.trim_start_matches('.');
    let level = written.len() - name.len();
    if level == 0 {
        return name.to_owned();
    }
    let folder = path.strip_prefix("src/").unwrap_or(path);
    let mut parts: Vec<&str> = folder.split('/').collect();
    parts.truncate(parts.len().saturating_sub(level));
    if !name.is_empty() {
        parts.push(name);
    }
    parts.join(".")
}

impl Project {
    /// An empty project that counts as fully read.
    #[cfg(test)]
    pub fn known() -> Self {
        Self { complete: true, ..Self::default() }
    }

    /// `paths` are relative to `root`, with `/`. `complete` says that they are
    /// all the files there are.
    pub fn read(root: &Path, paths: &[String], complete: bool) -> Self {
        let mut project = Self { complete: complete && paths.len() <= MOST_FILES, ..Self::default() };
        let mut bytes = 0;
        for path in paths.iter().take(MOST_FILES) {
            let Ok(text) = std::fs::read_to_string(root.join(path)) else {
                // A file that nobody can read hides what it takes.
                project.complete = false;
                continue;
            };
            bytes += text.len();
            if bytes > MOST_BYTES {
                project.complete = false;
                break;
            }
            project.add(path, text);
        }
        project
    }

    /// Takes the text of a file, in place of the one it had.
    pub fn add(&mut self, path: &str, text: String) {
        let plain = path.strip_prefix("src/").unwrap_or(path);
        let first = plain.split('/').next().unwrap_or(plain);
        self.own.insert(first.strip_suffix(".py").unwrap_or(first).to_owned());
        self.names.extend(plain.split('/').map(|part| part.strip_suffix(".py").unwrap_or(part).to_owned()));
        let code = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let mut other = Other { uses: ruff::uses(code), ..Other::default() };
        match ruff::facts(code) {
            Ok(facts) => {
                // Only an import that runs when the file is loaded loads a module,
                // and a test does not run in the app.
                let tests = is_test(path);
                for import in facts.imports {
                    let module = absolute(path, &import.module);
                    let runs = import.top && !import.lazy && !tests;
                    if runs {
                        other.loads.insert(module.clone());
                    }
                    match &import.member {
                        Some(member) if member == "*" => drop(other.stars.insert(module)),
                        Some(member) => {
                            // `from a import b` can load the module `a.b`.
                            let full = format!("{module}.{member}");
                            if runs {
                                other.loads.insert(full.clone());
                            }
                            other.modules.push((import.bound().to_owned(), full));
                            other.taken.insert((module, member.clone()));
                        }
                        None => {
                            let name = import.alias.clone().unwrap_or_else(|| import.module.clone());
                            other.modules.push((name, module));
                        }
                    }
                }
            }
            Err(_) => self.complete = false,
        }
        other.text = text;
        self.files.insert(path.to_owned(), other);
    }

    pub fn is_own(&self, module: &str) -> bool {
        let top = module.split('.').next().unwrap_or(module);
        module.starts_with('.') || self.own.contains(top) || !ruff::is_standard(top) && self.names.contains(top)
    }

    pub fn has_module(&self, module: &str) -> bool {
        self.files.keys().any(|path| endings(&module_of(path)).contains(&module))
    }

    fn others<'a>(&'a self, this: &'a str) -> impl Iterator<Item = &'a Other> {
        self.files.iter().filter(move |(path, _)| *path != this).map(|(_, other)| other)
    }

    /// Whether another file takes `name` from the module of `this`.
    pub fn takes(&self, this: &str, name: &str) -> bool {
        let module = module_of(this);
        let endings = endings(&module);
        self.others(this).any(|other| {
            endings.iter().any(|module| {
                let dotted = format!("{module}.{name}");
                other.taken.contains(&((*module).to_owned(), name.to_owned()))
                    || other.stars.contains(*module)
                    // `patch("a.b.name")` and `a.b.name` in code.
                    || other.text.contains(&dotted)
                    // `import a.b as s` and then `s.name`.
                    || other.modules.iter().any(|(alias, full)| {
                        full == module && other.uses.contains(name) && other.text.contains(&format!("{alias}.{name}"))
                    })
            })
        })
    }

    /// Whether another file imports `module`, so it still runs without this one.
    /// A script is not the app: what only it imports may never run there.
    pub fn loaded_elsewhere(&self, this: &str, module: &str) -> bool {
        self.files
            .iter()
            .any(|(path, other)| path != this && other.loads.contains(module) && !self.is_script(path, other))
    }

    /// A file that is run by itself: it has a `__main__` block, stands in a
    /// folder of scripts, or is at the top and nothing imports it.
    fn is_script(&self, path: &str, file: &Other) -> bool {
        let path = path.strip_prefix("src/").unwrap_or(path);
        let (folders, name) = path.rsplit_once('/').unwrap_or(("", path));
        if STARTED.contains(&name) {
            return false;
        }
        let top = || {
            let module = module_of(path);
            folders.is_empty() && !self.files.values().any(|other| other.loads.contains(&module))
        };
        folders.split('/').any(|folder| SCRIPT_FOLDERS.contains(&folder))
            || file.text.contains("__name__") && file.text.contains("__main__")
            || top()
    }

    /// Whether any file reads `name`.
    pub fn reads(&self, name: &str) -> bool {
        self.files.values().any(|other| other.uses.contains(name))
    }
}
