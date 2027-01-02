//! Works out which modules to add for the names asked: their needs, in the
//! order they must be installed. A plain function over a catalog, so the
//! rules can be tested with a small catalog of their own.

use v2_circles::{Graph, Kind, Sure};

use crate::catalog::{Module, State, is_service};

/// The modules to have after the install, needs first. `present` are the names
/// already installed or in use: they are kept, and their own needs are not
/// walked again.
#[cfg(test)]
pub fn plan<'a>(
    roots: &[&str],
    catalog: &'a [Module],
    present: &[String],
) -> Result<Vec<&'a Module>, String> {
    plan_listed(roots, catalog, present, &[])
}

/// `plan`, where `present` are installed and `listed` are the names of
/// `[modules] use`. A listed one that is not installed is walked for its needs.
pub fn plan_listed<'a>(
    roots: &[&str],
    catalog: &'a [Module],
    present: &[String],
    listed: &[String],
) -> Result<Vec<&'a Module>, String> {
    let mut walk = Walk {
        catalog,
        roots,
        present,
        listed,
        done: Vec::new(),
        stack: Vec::new(),
    };
    for root in roots {
        let module = catalog
            .iter()
            .find(|module| module.name == Some(*root))
            .ok_or_else(|| format!("unknown module {root}. Run: vector2 list"))?;
        walk.visit(module)?;
    }
    Ok(walk.done)
}

struct Walk<'a, 'p> {
    catalog: &'a [Module],
    /// What the developer named: a choice between several givers.
    roots: &'p [&'p str],
    present: &'p [String],
    listed: &'p [String],
    done: Vec<&'a Module>,
    stack: Vec<&'a Module>,
}

impl<'a> Walk<'a, '_> {
    fn visit(&mut self, module: &'a Module) -> Result<(), String> {
        let id = module.id();
        if self.done.iter().any(|seen| seen.id() == id) {
            return Ok(());
        }
        if self.stack.iter().any(|seen| seen.id() == id) {
            return Err(self.circle(id));
        }
        if module.state == State::Planned && !self.is_present(module) {
            return Err(format!("{id} is not built yet (planned). Nothing was changed"));
        }
        if module.name.is_none() {
            return Err(format!(
                "{id} is a part of a bigger module, not installable on its own. Install the module that contains it"
            ));
        }
        if self.is_present(module) {
            self.done.push(module);
            return Ok(());
        }
        self.stack.push(module);
        for need in module.needs {
            if is_service(need) {
                self.service(module, need)?;
            } else {
                self.module(module, need)?;
            }
        }
        self.stack.pop();
        self.done.push(module);
        Ok(())
    }

    /// The shortest circle of needs in the catalog that has this module.
    fn circle(&self, id: &str) -> String {
        let mut graph = Graph::default();
        for module in self.catalog {
            graph.node(module.id());
        }
        for module in self.catalog {
            let from = graph.node(module.id());
            for need in module.needs {
                for other in self.givers(need) {
                    let to = graph.node(other.id());
                    graph.edge(from, to, Sure::Always, format!("{} needs {need}", module.id()));
                }
            }
        }
        let found = graph.found(Kind::Needs);
        let found = found.iter().find(|one| one.steps.iter().any(|step| step.from == id));
        let path = found.map_or_else(|| id.to_owned(), |one| one.path());
        let idea = found.and_then(|one| one.ideas().pop()).unwrap_or_default();
        format!("circular needs: {path}. Remove one of these needs from modules/*/module.toml. {idea}")
    }

    /// The module of this name, or the only one that gives this service.
    fn givers(&self, need: &str) -> Vec<&'a Module> {
        let mut found: Vec<&'a Module> = self
            .catalog
            .iter()
            .filter(|one| match is_service(need) {
                true => one.name.is_some() && one.gives.contains(&need),
                false => one.id() == need,
            })
            .collect();
        // With several givers the developer chooses, so none of them is sure.
        if found.len() > 1 {
            found.clear();
        }
        found
    }

    fn module(&mut self, by: &Module, need: &str) -> Result<(), String> {
        let found = self
            .catalog
            .iter()
            .find(|module| module.id() == need)
            .ok_or_else(|| format!("{} needs {need}, which is not in the catalog", by.id()))?;
        self.visit(found)
    }

    /// A service is given by one or more modules. Present ones satisfy it, and so do
    /// those named in the same command; one giver is taken; several are a choice the
    /// developer must make.
    fn service(&mut self, by: &Module, need: &str) -> Result<(), String> {
        let present = self.present.iter().any(|name| {
            self.catalog
                .iter()
                .any(|m| m.name == Some(name.as_str()) && m.gives.contains(&need))
        });
        if present {
            return Ok(());
        }
        let givers: Vec<&'a Module> = self
            .catalog
            .iter()
            .filter(|m| m.name.is_some() && m.gives.contains(&need))
            .collect();
        // One that vector.toml names is the choice, and is installed if it is not.
        let listed = givers.iter().find(|m| m.name.is_some_and(|name| self.listed.iter().any(|one| one == name)));
        if let Some(giver) = listed {
            return self.visit(giver);
        }
        let named: Vec<&'a Module> =
            givers.iter().copied().filter(|m| m.name.is_some_and(|name| self.roots.contains(&name))).collect();
        if !named.is_empty() {
            return named.into_iter().try_for_each(|giver| self.visit(giver));
        }
        match givers.as_slice() {
            [] => Err(format!(
                "{} needs the service {need}, and no module gives it",
                by.id()
            )),
            [only] => self.visit(only),
            many => {
                let names: Vec<&str> = many.iter().map(|m| m.id()).collect();
                Err(format!(
                    "{} needs the service {need}, given by {}. Choose one and run: vector2 install {}",
                    by.id(),
                    names.join(", "),
                    names[0]
                ))
            }
        }
    }

    fn is_present(&self, module: &Module) -> bool {
        module
            .name
            .is_some_and(|name| self.present.iter().any(|p| p == name))
    }
}

#[cfg(test)]
mod tests {
    use super::plan;
    use crate::catalog::{Module, State};

    const fn module(name: &'static str, state: State, needs: &'static [&'static str], gives: &'static [&'static str]) -> Module {
        Module {
            name: Some(name),
            part: None,
            about: "test",
            state,
            needs,
            gives,
            folder: "test",
            commands: &[],
            programs: &[],
        }
    }

    const CATALOG: &[Module] = &[
        module("a", State::Ready, &["b"], &[]),
        module("b", State::Ready, &["c"], &[]),
        module("c", State::Ready, &[], &[]),
        module("loop1", State::Ready, &["loop2"], &[]),
        module("loop2", State::Ready, &["loop1"], &[]),
        module("needs_missing", State::Ready, &["nothing_here"], &[]),
        module("needs_db", State::Ready, &["db.run/1"], &[]),
        module("mongo", State::Ready, &[], &["db.run/1"]),
        module("neo", State::Ready, &[], &["db.run/1"]),
        module("rag", State::Planned, &[], &[]),
        Module {
            name: None,
            part: Some("db.cache"),
            about: "part",
            state: State::Ready,
            needs: &[],
            gives: &[],
            folder: "test",
            commands: &[],
            programs: &[],
        },
        module("needs_part", State::Ready, &["db.cache"], &[]),
    ];

    fn ids(found: &[&Module]) -> Vec<&'static str> {
        found.iter().map(|m| m.id()).collect()
    }

    #[test]
    fn needs_come_first() {
        let found = plan(&["a"], CATALOG, &[]).unwrap();
        assert_eq!(ids(&found), vec!["c", "b", "a"]);
    }

    #[test]
    fn present_modules_are_kept_but_not_walked() {
        let found = plan(&["a"], CATALOG, &["b".to_string()]).unwrap();
        assert_eq!(ids(&found), vec!["b", "a"]);
    }

    #[test]
    fn a_missing_need_is_named() {
        let error = plan(&["needs_missing"], CATALOG, &[]).unwrap_err();
        assert!(error.contains("nothing_here") && error.contains("not in the catalog"), "{error}");
    }

    #[test]
    fn circular_needs_show_the_chain() {
        let error = plan(&["loop1"], CATALOG, &[]).unwrap_err();
        assert!(error.contains("circular needs: loop1 -> loop2 -> loop1"), "{error}");
    }

    #[test]
    fn a_service_with_several_givers_asks_for_a_choice() {
        let error = plan(&["needs_db"], CATALOG, &[]).unwrap_err();
        assert!(error.contains("mongo, neo") && error.contains("vector2 install mongo"), "{error}");
    }

    #[test]
    fn a_service_with_a_present_giver_needs_nothing_more() {
        let found = plan(&["needs_db"], CATALOG, &["neo".to_string()]).unwrap();
        assert_eq!(ids(&found), vec!["needs_db"]);
    }

    #[test]
    fn a_giver_named_in_the_same_command_is_the_choice() {
        for roots in [["needs_db", "neo"], ["neo", "needs_db"]] {
            let found = plan(&roots, CATALOG, &[]).unwrap();
            assert_eq!(ids(&found), vec!["neo", "needs_db"]);
        }
    }

    #[test]
    fn a_listed_module_that_is_not_installed_brings_its_needs() {
        let listed = ["a".to_string(), "b".to_string()];
        let found = super::plan_listed(&["a"], CATALOG, &[], &listed).unwrap();
        assert_eq!(ids(&found), vec!["c", "b", "a"]);
        // Installed ones are kept as they are.
        let found = super::plan_listed(&["a"], CATALOG, &["b".to_string()], &listed).unwrap();
        assert_eq!(ids(&found), vec!["b", "a"]);
        // A listed giver is the choice, and is installed when it is not.
        let found = super::plan_listed(&["needs_db"], CATALOG, &[], &["neo".to_string()]).unwrap();
        assert_eq!(ids(&found), vec!["neo", "needs_db"]);
        let found = super::plan_listed(&["needs_db"], CATALOG, &["neo".to_string()], &[]).unwrap();
        assert_eq!(ids(&found), vec!["needs_db"]);
    }

    #[test]
    fn a_planned_module_is_not_built_yet() {
        let error = plan(&["rag"], CATALOG, &[]).unwrap_err();
        assert_eq!(error, "rag is not built yet (planned). Nothing was changed");
    }

    #[test]
    fn a_part_cannot_be_a_need() {
        let error = plan(&["needs_part"], CATALOG, &[]).unwrap_err();
        assert!(error.contains("db.cache") && error.contains("part"), "{error}");
    }
}
