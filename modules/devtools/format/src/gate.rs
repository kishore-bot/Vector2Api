//! May an import go? In doubt it stays.

use std::collections::BTreeSet;

use crate::project::{Project, absolute};
use crate::ruff::{self, Facts, Imported};

/// Modules of Python that do something by being imported.
const EFFECTS: [&str; 4] = ["antigravity", "readline", "rlcompleter", "this"];

/// Files that give names on to others.
const GIVE_ON: [&str; 3] = ["__init__.py", "api.py", "conftest.py"];

/// Files that a server is started with, as `main:app`.
const STARTED: [&str; 4] = ["app.py", "main.py", "asgi.py", "wsgi.py"];

/// One file, as far as removing its imports goes.
pub struct Gate<'a> {
    /// Relative to the root of the project, with `/`.
    pub path: &'a str,
    pub project: &'a Project,
}

/// Why an import stays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    pub name: String,
    pub why: &'static str,
}

impl Gate<'_> {
    fn gives_on(&self) -> bool {
        let name = self.path.rsplit('/').next().unwrap_or(self.path);
        GIVE_ON.contains(&name)
    }

    /// A file at the top of the app, or one with the name of an entry file.
    fn may_be_started(&self) -> bool {
        let path = self.path.strip_prefix("src/").unwrap_or(self.path);
        !path.contains('/') || STARTED.contains(&path.rsplit('/').next().unwrap_or(path))
    }

    fn reason(&self, import: &Imported, before: &Facts, after: &Facts) -> Option<&'static str> {
        if import.commented {
            return Some("a comment stands on its line");
        }
        if import.in_try {
            return Some("inside try an import says whether a module is there");
        }
        if import.module == "__future__" {
            return Some("it changes how Python reads the file");
        }
        let written = import.member.as_deref().unwrap_or(&import.module);
        if import.alias.as_deref() == Some(written) {
            return Some("`x as x` gives the name on on purpose");
        }
        let rival = |other: &Imported| other.bound() == import.bound() && other.what() != import.what();
        if before.imports.iter().any(rival) {
            return Some("another import gives the same name, so the order says which one counts");
        }
        if after.imports.iter().any(|left| left.key() == import.key()) {
            return None;
        }
        if self.gives_on() {
            return Some("this file gives names on to other files");
        }
        if after.words.contains(import.bound()) {
            return Some("the name is written elsewhere in the file");
        }
        if !self.project.complete {
            return Some("not every file of the project could be read");
        }
        if self.project.takes(self.path, import.bound()) {
            return Some("another file takes the name from here");
        }
        let module = absolute(self.path, &import.module);
        let top = module.split('.').next().unwrap_or(&module);
        if import.member.is_none() && (!ruff::is_standard(&module) || EFFECTS.contains(&top)) {
            return Some("importing it may do something by itself");
        }
        let own = import.module.starts_with('.') || self.project.is_own(&module);
        let standard = !import.module.starts_with('.') && ruff::is_standard(&module);
        if !standard && import.top && self.may_be_started() {
            return Some("this file may be the one that is started, as file:name");
        }
        let still = after.imports.iter().any(|left| left.top && left.module == import.module);
        // A package of others may also do something when it is loaded.
        let may_run = own || import.member.is_some() && !standard;
        if may_run && !still && !self.project.loaded_elsewhere(self.path, &module) {
            return Some("no other file imports this module, so it might never run");
        }
        // `from package import module` runs the module, not only the package.
        if own && let Some(member) = &import.member {
            let inner = format!("{}.{member}", module.trim_end_matches('.'));
            if self.project.has_module(&inner) && !self.project.loaded_elsewhere(self.path, &inner) {
                return Some("no other file imports this module, so it might never run");
            }
        }
        None
    }

    /// Judges every import that `before` has and `after` has not. Ok holds what
    /// may go, as `Imported::what`.
    ///
    /// # Errors
    /// The first import that must stay.
    pub fn judge(&self, before: &Facts, after: &Facts) -> Result<BTreeSet<String>, Kept> {
        let mut left: Vec<String> = after.imports.iter().map(Imported::key).collect();
        let mut removed = BTreeSet::new();
        // From the end: of two equal imports the later one is the one that went.
        let mut gone = Vec::new();
        for import in &before.imports {
            match left.iter().position(|key| *key == import.key()) {
                Some(at) => drop(left.swap_remove(at)),
                None => gone.push(import),
            }
        }
        // Nothing may appear that was not there.
        if let Some(new) = after.imports.iter().find(|one| left.contains(&one.key())) {
            return Err(Kept { name: new.bound().to_owned(), why: "the fix adds an import" });
        }
        for import in gone {
            // Of two equal ones, one comment keeps both.
            let commented = before.imports.iter().any(|one| one.key() == import.key() && one.commented);
            let why = if commented { Some("a comment stands on its line") } else { self.reason(import, before, after) };
            if let Some(why) = why {
                return Err(Kept { name: import.bound().to_owned(), why });
            }
            removed.insert(import.what());
        }
        Ok(removed)
    }
}
