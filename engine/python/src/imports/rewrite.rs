//! Sets aside the imports of listed libraries in one file, with Python's own `ast`, so
//! every line keeps its number. Only at the top of a file and in its `if` and `with`:
//! that is where Python 3.15 allows `lazy`. One that the file needs while it is loaded
//! waits too, and is loaded there.

use std::collections::HashSet;

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyModule, PyString};

use super::listed::Listed;
use super::report;
use super::waiting::Waiting;

struct Reader<'a, 'py> {
    ast: Bound<'py, PyModule>,
    file: &'a str,
    listed: &'a Listed,
    /// Names that must be there from the start.
    early: HashSet<String>,
    /// Python 3.15: the import statement has a mark for it.
    marks: bool,
    /// Before 3.15: the name that each import gives and its code.
    aside: Vec<(String, Py<PyAny>)>,
    found: bool,
}

/// False: nothing in this file can wait, and it did not run.
pub(super) fn run(module: &Bound<'_, PyAny>, source: &[u8], file: &str, listed: &Listed) -> PyResult<bool> {
    let py = module.py();
    let ast = py.import("ast")?;
    let tree = ast.call_method1("parse", (source, file))?;
    let Some(early) = early(&ast, &tree, listed)? else { return Ok(false) };
    let marks = ast.getattr("Import")?.getattr("_fields")?.contains("is_lazy")?;
    let mut reader = Reader { ast, file, listed, early, marks, aside: Vec::new(), found: false };
    reader.body(&tree.getattr("body")?.cast_into()?)?;
    if !reader.found {
        return Ok(false);
    }
    let code = compile(py, &tree, file)?;
    let names = module.getattr("__dict__")?.cast_into::<PyDict>()?;
    if !marks {
        Waiting::begin(&names, reader.aside)?;
    }
    py.import("builtins")?.getattr("exec")?.call1((code, names))?;
    Ok(true)
}

fn compile<'py>(py: Python<'py>, tree: &Bound<'py, PyAny>, file: &str) -> PyResult<Bound<'py, PyAny>> {
    let options = PyDict::new(py);
    options.set_item("dont_inherit", true)?;
    py.import("builtins")?.call_method("compile", (tree, file, "exec"), Some(&options))
}

fn is(node: &Bound<'_, PyAny>, kind: &str) -> bool {
    node.get_type().name().is_ok_and(|name| name == kind)
}

/// The nodes below this one and itself.
fn below<'py>(ast: &Bound<'py, PyModule>, node: &Bound<'py, PyAny>) -> PyResult<Vec<Bound<'py, PyAny>>> {
    ast.call_method1("walk", (node,))?.try_iter()?.collect()
}

/// What a file binds with one part of an import: `a` for `import a.b`.
fn bound_by(part: &Bound<'_, PyAny>, from: bool) -> PyResult<String> {
    if let Some(name) = part.getattr("asname")?.extract::<Option<String>>()? {
        return Ok(name);
    }
    let name: String = part.getattr("name")?.extract()?;
    Ok(if from { name } else { name.split('.').next().unwrap_or(&name).to_owned() })
}

/// The names that cannot wait: deleted ones, those that another import gives as well, and
/// those in an annotation that is a text. Python reads such a text later, in ways that
/// know only what is loaded. None: the file has a `__getattr__` of its own, where the
/// names that wait would be asked for.
fn early(ast: &Bound<'_, PyModule>, tree: &Bound<'_, PyAny>, listed: &Listed) -> PyResult<Option<HashSet<String>>> {
    let mut found = HashSet::new();
    let mut texts = false;
    for node in tree.getattr("body")?.try_iter()? {
        let node = node?;
        if is(&node, "FunctionDef") && node.getattr("name")?.eq("__getattr__")? {
            return Ok(None);
        }
        texts |= is(&node, "ImportFrom") && node.getattr("module")?.eq("__future__")? && {
            let names: Vec<Bound<'_, PyAny>> = node.getattr("names")?.extract()?;
            names.iter().any(|name| name.getattr("name").and_then(|name| name.eq("annotations")).unwrap_or(false))
        };
    }
    for node in below(ast, tree)? {
        let from = is(&node, "ImportFrom");
        if from || is(&node, "Import") {
            for part in node.getattr("names")?.try_iter()? {
                let part = part?;
                if !waits(&node, &part, from, listed)? {
                    found.insert(bound_by(&part, from)?);
                }
            }
        } else if is(&node, "Delete") {
            for target in node.getattr("targets")?.try_iter()? {
                names_in(ast, &target?, true, &mut found)?;
            }
        } else {
            for place in ["annotation", "returns"] {
                if let Some(said) = node.getattr_opt(place)?.filter(|said| !said.is_none()) {
                    names_in(ast, &said, texts, &mut found)?;
                }
            }
        }
    }
    Ok(Some(found))
}

/// The words of the texts in it, and with `names` its names as well.
fn names_in(ast: &Bound<'_, PyModule>, node: &Bound<'_, PyAny>, names: bool, found: &mut HashSet<String>) -> PyResult<()> {
    for one in below(ast, node)? {
        if names && is(&one, "Name") {
            found.insert(one.getattr("id")?.extract()?);
        } else if is(&one, "Constant")
            && let Ok(text) = one.getattr("value")?.cast::<PyString>()
        {
            let text = text.to_string_lossy();
            found.extend(text.split(|one: char| !(one.is_alphanumeric() || one == '_')).map(str::to_owned));
        }
    }
    Ok(())
}

/// Whether the list has this part of an import.
fn waits(node: &Bound<'_, PyAny>, part: &Bound<'_, PyAny>, from: bool, listed: &Listed) -> PyResult<bool> {
    let name: String = part.getattr("name")?.extract()?;
    if !from {
        return listed.has(node.py(), &name);
    }
    let home = node.getattr("module")?.extract::<Option<String>>()?;
    let near = node.getattr("level")?.extract::<Option<u32>>()?.unwrap_or(0) > 0;
    Ok(match home {
        Some(home) if !near && name != "*" => listed.has(node.py(), &home)? || listed.has(node.py(), &format!("{home}.{name}"))?,
        _ => false,
    })
}

impl<'py> Reader<'_, 'py> {
    fn body(&mut self, body: &Bound<'py, PyList>) -> PyResult<()> {
        let mut at = 0;
        while at < body.len() {
            let node = body.get_item(at)?;
            let from = is(&node, "ImportFrom");
            if from || is(&node, "Import") {
                let made = self.import(&node, from)?;
                if let Some(made) = made {
                    body.set_slice(at, at + 1, &made)?;
                    at += made.len();
                    continue;
                }
            } else if is(&node, "If") || is(&node, "With") {
                self.body(&node.getattr("body")?.cast_into()?)?;
                if let Some(other) = node.getattr_opt("orelse")? {
                    self.body(&other.cast_into()?)?;
                }
            }
            at += 1;
        }
        Ok(())
    }

    /// The statements that take the place of an import. None: it stays.
    fn import(&mut self, node: &Bound<'py, PyAny>, from: bool) -> PyResult<Option<Bound<'py, PyList>>> {
        let py = node.py();
        // `lazy import` in the file: Python does it already.
        if self.marks && node.getattr("is_lazy")?.is_truthy()? {
            return Ok(None);
        }
        let (stay, made) = (PyList::empty(py), PyList::empty(py));
        for part in node.getattr("names")?.try_iter()? {
            let part = part?;
            let name = bound_by(&part, from)?;
            if self.early.contains(&name) || !waits(node, &part, from, self.listed)? {
                stay.append(part)?;
                continue;
            }
            let library = if from { node.getattr("module")? } else { part.getattr("name")? };
            report::set_aside(library.extract()?);
            let one = py.import("copy")?.call_method1("copy", (node,))?;
            one.setattr("names", [part])?;
            if self.marks {
                one.setattr("is_lazy", 1)?;
                made.append(one)?;
            } else {
                made.append(self.set_aside(name, &one)?)?;
            }
        }
        if made.is_empty() {
            return Ok(None);
        }
        self.found = true;
        if !stay.is_empty() {
            node.setattr("names", stay)?;
            made.insert(0, node)?;
        }
        Ok(Some(made))
    }

    /// Keeps the import and gives the call that says it was reached.
    fn set_aside(&mut self, name: String, import: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
        let py = import.py();
        let ast = &self.ast;
        let alone = ast.call_method1("Module", (PyList::new(py, [import])?, PyList::empty(py)))?;
        let code = compile(py, &alone, self.file)?;
        let reached = ast.call_method1("Name", (Waiting::REACHED, ast.call_method0("Load")?))?;
        let number = ast.call_method1("Constant", (self.aside.len(),))?;
        let call = ast.call_method1("Call", (reached, PyList::new(py, [number])?, PyList::empty(py)))?;
        let call = ast.call_method1("Expr", (call,))?;
        self.aside.push((name, code.unbind()));
        ast.call_method1("fix_missing_locations", (ast.call_method1("copy_location", (call, import))?,))
    }
}
