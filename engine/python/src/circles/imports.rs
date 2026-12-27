//! Files of the features and of `core/` that import each other. Only what runs at
//! the import counts: nothing inside a function, under `if TYPE_CHECKING:` or
//! written as a `lazy` import.

use std::collections::HashSet;
use std::path::Path;

use pyo3::prelude::*;
use v2_circles::{Graph, Kind, Sure};

use super::{Classes, warnings};
use crate::checking;

/// One file and what it imports when it runs.
pub(crate) struct Imports {
    /// `features.orders.service`
    pub module: String,
    pub file: String,
    /// `(line, the module of from, the name)`. `import a.b` has no name.
    pub found: Vec<(u32, String, Option<String>)>,
}

/// The warnings for the circles among these files.
pub(crate) fn imports(files: &[Imports], root: &Path) -> Vec<v2_studio_format::Problem> {
    let graph = graph(files);
    let found = graph.found(Kind::Imports);
    checking::graph(Kind::Imports, graph);
    warnings(found, &Classes::new(), root)
}

fn graph(files: &[Imports]) -> Graph {
    let mut graph = Graph::default();
    for file in files {
        graph.node(&file.module);
    }
    let known: HashSet<&str> = files.iter().map(|file| &*file.module).collect();
    for file in files {
        let from = graph.node(&file.module);
        let mut seen = HashSet::new();
        for (line, base, name) in &file.found {
            // `from a import b`: the module a.b when there is one, else a itself.
            let longer = name.as_ref().map(|name| format!("{base}.{name}"));
            let target = longer.as_deref().filter(|one| known.contains(one)).unwrap_or(base);
            if !known.contains(target) || target == file.module || !seen.insert(target.to_owned()) {
                continue;
            }
            let to = graph.node(target);
            let what = format!("{} imports {target}", file.module);
            graph.edge_at(from, to, Sure::Always, what, Some((file.file.clone(), *line)));
        }
    }
    graph
}

/// The imports that run when the module does, from the tree of `ast.parse`.
pub(crate) fn running<'py>(ast: &Bound<'py, PyModule>, tree: &Bound<'py, PyAny>) -> PyResult<Vec<Bound<'py, PyAny>>> {
    let (plain, from) = (ast.getattr("Import")?, ast.getattr("ImportFrom")?);
    let functions = [ast.getattr("FunctionDef")?, ast.getattr("AsyncFunctionDef")?];
    let mut found = Vec::new();
    let mut next = vec![tree.clone()];
    while let Some(node) = next.pop() {
        if node.is_instance(&plain)? || node.is_instance(&from)? {
            let lazy = node.getattr_opt("is_lazy")?;
            if !lazy.map(|one| one.is_truthy()).transpose()?.unwrap_or(false) {
                found.push(node);
            }
            continue;
        }
        if functions.iter().any(|kind| node.is_instance(kind).unwrap_or(false)) {
            continue;
        }
        let checking_only = match node.getattr_opt("test")? {
            Some(test) => {
                let name = test.getattr_opt("id")?.or(test.getattr_opt("attr")?);
                let name = name.and_then(|one| one.extract::<String>().ok());
                name.is_some_and(|name| name == "TYPE_CHECKING")
            }
            None => false,
        };
        for part in ["body", "handlers", "orelse", "finalbody", "cases"] {
            if checking_only && part == "body" {
                continue;
            }
            if let Some(inside) = node.getattr_opt(part)? {
                // A `lambda` or an `x if y else z` has one value here, no list.
                if let Ok(all) = inside.cast::<pyo3::types::PyList>() {
                    next.extend(all.iter());
                }
            }
        }
    }
    found.sort_by_key(|node| {
        let line = node.getattr("lineno").and_then(|line| line.extract::<u32>());
        line.unwrap_or_default()
    });
    Ok(found)
}

#[cfg(test)]
mod tests {
    use v2_circles::Kind;

    use super::{Imports, graph};

    fn file(module: &str, imports: &[(&str, Option<&str>)]) -> Imports {
        let found = imports
            .iter()
            .map(|(base, name)| (1, (*base).to_owned(), name.map(str::to_owned)))
            .collect();
        let file = format!("{}.py", module.replace('.', "/"));
        Imports { module: module.into(), file, found }
    }

    #[test]
    fn two_files_that_import_each_other() {
        let files = [
            file("f.a", &[("f", Some("b"))]),
            file("f.b", &[("f.a", Some("Thing")), ("os", None)]),
            file("f.c", &[("f.a", None)]),
        ];
        let found = graph(&files).found(Kind::Imports);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path(), "f.a -> f.b -> f.a");
    }
}
