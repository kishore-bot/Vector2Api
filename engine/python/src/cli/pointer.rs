//! The word in the code that an error of the start is about, with `^^^^` under it, for
//! `check`, `dev`, `run` and the editor. Only an error comes here: the files are read
//! and parsed then, never in a start that works.

use std::path::{Path, PathBuf};

use pyo3::exceptions::PyNameError;
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyString};
use v2_studio_format::{Place, Problem};

use crate::declare::shown;

/// The longest line of code that is shown.
const LONGEST: usize = 200;

/// Where the mistake stands. Columns are characters from 1, the end is not included.
pub(super) struct Spot {
    file: String,
    line: u32,
    column: u32,
    end: u32,
    source: String,
    /// Such as `did you mean Hello?`; "" for nothing.
    hint: String,
}

/// `Greetings.hello(name)` as an error writes it.
struct Named<'t> {
    class: &'t str,
    member: &'t str,
    parameter: Option<&'t str>,
}

struct Source<'py> {
    path: PathBuf,
    text: String,
    tree: Bound<'py, PyAny>,
}

/// The files of the app, parsed once for all errors of a command.
pub(super) struct Pointer<'py> {
    py: Python<'py>,
    folder: PathBuf,
    files: Vec<Source<'py>>,
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The name at the start of `text`, and what follows it.
fn word(text: &str) -> Option<(&str, &str)> {
    let end = text.find(|c| !is_word(c)).unwrap_or(text.len());
    (end > 0 && !text.starts_with(|c: char| c.is_ascii_digit())).then(|| text.split_at(end))
}

/// `Class.member` or `Class.member(parameter)` at the start of `text`, and the rest.
fn named(text: &str) -> Option<(Named<'_>, &str)> {
    let (class, rest) = word(text)?;
    let (member, rest) = word(rest.strip_prefix('.')?)?;
    let inside = rest.strip_prefix('(').and_then(word).filter(|(_, rest)| rest.starts_with(')'));
    Some(match inside {
        Some((parameter, rest)) => (Named { class, member, parameter: Some(parameter) }, &rest[1..]),
        None => (Named { class, member, parameter: None }, rest),
    })
}

/// `X` of `name 'X' is not defined`.
fn undefined(text: &str) -> Option<&str> {
    let end = text.find("' is not defined")?;
    text[..end].rfind('\'').map(|start| &text[start + 1..end])
}

/// The place of `name` as a whole word in `text`.
fn whole_word(text: &str, name: &str) -> Option<usize> {
    text.match_indices(name)
        .map(|(at, _)| at)
        .find(|at| !text[..*at].ends_with(is_word) && !text[at + name.len()..].starts_with(is_word))
}

/// `named` first, then the files that the traceback names and those that were loaded: a
/// file whose load failed is not among them any more.
fn files(py: Python<'_>, error: Option<&PyErr>, folder: &Path, named: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = Vec::new();
    let mut add = |file: Option<PathBuf>| {
        let own = |path: &PathBuf| {
            let foreign = |part: std::path::Component<'_>| {
                let part = part.as_os_str().to_string_lossy();
                part == "site-packages" || part.starts_with('.')
            };
            let python = path.extension().is_some_and(|end| end == "py");
            python && path.strip_prefix(folder).is_ok_and(|inside| !inside.components().any(foreign))
        };
        if let Some(path) = file.filter(own).filter(|path| !all.contains(path)) {
            all.push(path);
        }
    };
    named.into_iter().for_each(|path| add(Some(path)));
    let mut walk = error.and_then(|error| error.traceback(py)).map(|trace| trace.into_any());
    while let Some(current) = walk {
        let code = current.getattr("tb_frame").and_then(|frame| frame.getattr("f_code"));
        add(code.and_then(|code| code.getattr("co_filename")?.extract()).ok());
        walk = current.getattr("tb_next").ok().filter(|next| !next.is_none());
    }
    // A copy, and the names as they are: to ask a module for one may load it.
    let modules = py
        .import("sys")
        .and_then(|sys| sys.getattr("modules")?.call_method0("copy")?.call_method0("values")?.try_iter());
    for module in modules.into_iter().flatten().flatten() {
        let file = module.getattr("__dict__").and_then(|names| names.get_item("__file__")?.extract());
        add(file.ok());
    }
    all
}

impl<'py> Pointer<'py> {
    /// `named`: files, from the folder of the app, that the problems name already.
    pub(super) fn new(py: Python<'py>, error: Option<&PyErr>, folder: &Path, named: &[String]) -> Self {
        let folder = std::path::absolute(folder).unwrap_or_else(|_| folder.to_path_buf());
        let parse = |path: PathBuf| -> Option<Source<'py>> {
            let bytes = std::fs::read(&path).ok()?;
            let tree = py.import("ast").ok()?.call_method1("parse", (PyBytes::new(py, &bytes),)).ok()?;
            Some(Source { path, text: String::from_utf8(bytes).ok()?, tree })
        };
        let named = named.iter().map(|file| folder.join(file)).collect();
        let files = files(py, error, &folder, named).into_iter().filter_map(parse).collect();
        Self { py, folder, files }
    }

    /// `None`: the text names nothing that stands in a file of the app.
    pub(super) fn find(&self, text: &str) -> Option<Spot> {
        let (first, rest) = match named(text) {
            Some((first, rest)) => (Some(first), rest),
            None => (None, text),
        };
        // `Greetings.hello: Bad.field is ...`: the field is what is wrong.
        let second = rest.strip_prefix(": ").and_then(named).map(|(second, _)| second);
        for named in [second, first].into_iter().flatten() {
            for file in &self.files {
                if let Some(member) = self.member(file, &named)
                    && let Some(spot) = self.inside(file, &member, named.parameter, text)
                {
                    return Some(spot);
                }
            }
        }
        // `Greetings needs ...`, `store_of: ...`.
        let (name, _) = word(text)?;
        self.files.iter().find_map(|file| {
            let all = self.list(&file.tree, "body");
            let node = all.into_iter().find(|node| self.name(node).as_deref() == Some(name))?;
            self.inside(file, &node, None, text)
        })
    }

    fn list(&self, node: &Bound<'py, PyAny>, key: &str) -> Vec<Bound<'py, PyAny>> {
        node.getattr(key).and_then(|all| all.extract()).unwrap_or_default()
    }

    fn walk(&self, node: &Bound<'py, PyAny>) -> Vec<Bound<'py, PyAny>> {
        let all = self.py.import("ast").and_then(|ast| ast.call_method1("walk", (node,))?.try_iter());
        all.into_iter().flatten().flatten().collect()
    }

    fn is(&self, node: &Bound<'py, PyAny>, kind: &str) -> bool {
        node.get_type().name().is_ok_and(|name| name == kind)
    }

    /// Whether the text `key` of a node is `wanted`.
    fn has(&self, node: &Bound<'py, PyAny>, key: &str, wanted: &str) -> bool {
        node.getattr(key).and_then(|text| text.extract::<String>()).is_ok_and(|text| text == wanted)
    }

    /// The name of a class or function.
    fn name(&self, node: &Bound<'py, PyAny>) -> Option<String> {
        let kinds = ["ClassDef", "FunctionDef", "AsyncFunctionDef"];
        kinds.iter().any(|kind| self.is(node, kind)).then_some(())?;
        node.getattr("name").ok()?.extract().ok()
    }

    /// The method or the annotated field of a class.
    fn member(&self, file: &Source<'py>, named: &Named<'_>) -> Option<Bound<'py, PyAny>> {
        let class = self
            .walk(&file.tree)
            .into_iter()
            .find(|node| self.is(node, "ClassDef") && self.has(node, "name", named.class))?;
        self.list(&class, "body").into_iter().find(|node| {
            let field = || node.getattr("target").is_ok_and(|to| self.has(&to, "id", named.member));
            self.name(node).as_deref() == Some(named.member) || self.is(node, "AnnAssign") && field()
        })
    }

    /// Who declares the type at `line` of this file that uses `name`, such as
    /// `Greetings.hello`, as the engine names it in its errors.
    fn declares(&self, path: &Path, line: u32, name: &str) -> Option<String> {
        let file = self.files.iter().find(|file| file.path == path)?;
        let uses = |node: &Bound<'py, PyAny>| {
            let args = node.getattr("args").ok();
            let mut types = Vec::new();
            if let Some(args) = args {
                for key in ["posonlyargs", "args", "kwonlyargs"] {
                    types.extend(self.list(&args, key).iter().map(|one| one.getattr("annotation")));
                }
                for key in ["vararg", "kwarg"] {
                    types.push(args.getattr(key).and_then(|one| one.getattr("annotation")));
                }
            }
            types.extend([node.getattr("returns"), node.getattr("annotation")]);
            types.into_iter().flatten().any(|one| {
                let here = self.range(&one).is_some_and(|(first, ..)| {
                    let last = one.getattr("end_lineno").and_then(|last| last.extract::<u32>());
                    first <= line && last.is_ok_and(|last| line <= last)
                });
                here && self.walk(&one).iter().any(|part| self.is(part, "Name") && self.has(part, "id", name))
            })
        };
        for class in self.walk(&file.tree).into_iter().filter(|node| self.is(node, "ClassDef")) {
            if let Some(member) = self.list(&class, "body").iter().find(|node| uses(node)) {
                let class = self.name(&class)?;
                return Some(self.name(member).map_or_else(|| class.clone(), |member| format!("{class}.{member}")));
            }
        }
        self.list(&file.tree, "body").iter().find(|node| uses(node)).and_then(|node| self.name(node))
    }

    /// The word inside a method, field or class that the text is about.
    fn inside(
        &self,
        file: &Source<'py>,
        node: &Bound<'py, PyAny>,
        parameter: Option<&str>,
        text: &str,
    ) -> Option<Spot> {
        if let Some(name) = undefined(text) {
            let mut spot = [node, &file.tree].into_iter().find_map(|node| self.use_of(file, node, name))?;
            spot.hint = self.like(file, name).map_or_else(String::new, |like| format!("did you mean {like}?"));
            return Some(spot);
        }
        if let Some(spot) = parameter.and_then(|name| self.parameter(file, node, name)) {
            return Some(spot);
        }
        if let Some(spot) = self.option(file, node, text) {
            return Some(spot);
        }
        let part = |key: &str| node.getattr(key).ok().filter(|part| !part.is_none());
        if text.contains(" returns ")
            && let Some(returns) = part("returns")
        {
            return self.spot(file, &returns);
        }
        if let Some(annotation) = part("annotation") {
            return self.spot(file, &annotation);
        }
        // The name behind `def` or `class`.
        let name = self.name(node)?;
        let line: u32 = node.getattr("lineno").ok()?.extract().ok()?;
        let source = file.text.lines().nth(line as usize - 1)?;
        let at = whole_word(source, &name)?;
        Some(self.at(file, line, source, at, at + name.len()))
    }

    fn parameter(&self, file: &Source<'py>, node: &Bound<'py, PyAny>, name: &str) -> Option<Spot> {
        let args = node.getattr("args").ok()?;
        let all = ["posonlyargs", "args", "kwonlyargs"].iter().flat_map(|key| self.list(&args, key));
        let found = all.into_iter().find(|arg| self.has(arg, "arg", name))?;
        let annotation = found.getattr("annotation").ok().filter(|one| !one.is_none());
        self.spot(file, annotation.as_ref().unwrap_or(&found))
    }

    /// `public=True` or `{id}` in a decorator, when the text names it.
    fn option(&self, file: &Source<'py>, node: &Bound<'py, PyAny>, text: &str) -> Option<Spot> {
        let inside: Vec<_> = self.list(node, "decorator_list").iter().flat_map(|one| self.walk(one)).collect();
        // `{id}` stands in the path or the location of a decorator.
        for (at, _) in text.match_indices('{') {
            let Some(end) = text[at..].find('}') else { break };
            let wanted = &text[at..=at + end];
            if let Some(spot) = inside.iter().find_map(|one| self.text_in(file, one, wanted)) {
                return Some(spot);
            }
        }
        for (at, _) in text.match_indices('=') {
            let name = text[..at].rsplit(|c| !is_word(c)).next().unwrap_or_default();
            if let Some(found) = inside.iter().find(|one| self.is(one, "keyword") && self.has(one, "arg", name)) {
                return self.spot(file, found);
            }
        }
        None
    }

    /// Where `wanted` stands in a text of one line.
    fn text_in(&self, file: &Source<'py>, node: &Bound<'py, PyAny>, wanted: &str) -> Option<Spot> {
        self.is(node, "Constant").then_some(())?;
        node.getattr("value").ok()?.cast::<PyString>().ok()?;
        let (line, start, end) = self.range(node)?;
        let source = file.text.lines().nth(line as usize - 1)?;
        let at = start + source.get(start..end)?.find(wanted)?;
        Some(self.at(file, line, source, at, at + wanted.len()))
    }

    /// The use of a name, also one inside a text such as `"list[Order]"`.
    fn use_of(&self, file: &Source<'py>, node: &Bound<'py, PyAny>, name: &str) -> Option<Spot> {
        let nodes = self.walk(node);
        let plain = nodes.iter().find(|one| self.is(one, "Name") && self.has(one, "id", name));
        if let Some(plain) = plain {
            return self.spot(file, plain);
        }
        nodes.iter().find_map(|one| {
            let spot = self.text_in(file, one, name)?;
            let letters: Vec<char> = spot.source.chars().collect();
            let word = |at: Option<usize>| at.and_then(|at| letters.get(at)).copied().is_some_and(is_word);
            (!word((spot.column as usize).checked_sub(2)) && !word(Some(spot.end as usize - 1))).then_some(spot)
        })
    }

    /// The name of this file or of Python that is written almost the same.
    fn like(&self, file: &Source<'py>, name: &str) -> Option<String> {
        let mut known: Vec<String> = Vec::new();
        for node in self.list(&file.tree, "body") {
            known.extend(self.name(&node));
            for alias in self.list(&node, "names") {
                let text = |key: &str| alias.getattr(key).ok()?.extract::<Option<String>>().ok()?;
                known.extend(text("asname").or_else(|| text("name")));
            }
        }
        // Declared further down, which only Python before 3.14 refuses: not a slip of the pen.
        if known.iter().any(|one| one == name) {
            return None;
        }
        let builtins = self.py.import("builtins").and_then(|names| names.dir()?.extract::<Vec<String>>());
        known.extend(builtins.unwrap_or_default());
        let difflib = self.py.import("difflib").ok()?;
        let like = difflib.call_method1("get_close_matches", (name, known, 1, 0.7)).ok()?;
        like.extract::<Vec<String>>().ok()?.pop()
    }

    /// The first line of a node, and the bytes in it.
    fn range(&self, node: &Bound<'py, PyAny>) -> Option<(u32, usize, usize)> {
        let number = |key: &str| node.getattr(key).ok()?.extract::<usize>().ok();
        let (line, start) = (number("lineno")?, number("col_offset")?);
        let end = if number("end_lineno")? == line { number("end_col_offset")? } else { usize::MAX };
        Some((u32::try_from(line).ok()?, start, end))
    }

    fn spot(&self, file: &Source<'py>, node: &Bound<'py, PyAny>) -> Option<Spot> {
        let (line, start, end) = self.range(node)?;
        let source = file.text.lines().nth(line as usize - 1)?;
        Some(self.at(file, line, source, start, end.min(source.trim_end().len())))
    }

    fn at(&self, file: &Source<'py>, line: u32, source: &str, start: usize, end: usize) -> Spot {
        let column = |bytes: usize| {
            let before = source.get(..bytes).map_or(0, |part| part.chars().count());
            u32::try_from(before).unwrap_or(0) + 1
        };
        Spot {
            file: shown(&file.path, &self.folder),
            line,
            column: column(start),
            end: column(end).max(column(start) + 1),
            source: source.to_owned(),
            hint: String::new(),
        }
    }
}

impl Spot {
    /// The error as a compiler shows it: the text, the file, the line and `^^^^`.
    pub(super) fn drawn(&self, text: &str) -> String {
        let number = self.line.to_string();
        let pad = " ".repeat(number.len());
        // The code may hold a secret. A tab is one place wide, as it is counted.
        let source = v2_config::redact::redact(&self.source).replace(|c: char| c.is_control(), " ");
        let source: String = source.trim_end().chars().take(LONGEST).collect();
        let mut out = format!("error: {text}\n{pad} {}:{number}\n{pad} |\n{number} | {source}", self.file);
        if (self.column as usize) <= LONGEST {
            let before = " ".repeat(self.column as usize - 1);
            let under = "^".repeat((self.end - self.column) as usize);
            out.push_str(&format!("\n{pad} | {before}{under} {}", self.hint));
        }
        out.trim_end().to_owned()
    }
}

/// Before Python 3.14 a type is looked up while the app is imported, so a name that
/// is not defined ends the import. Later the engine finds it, and says it with the
/// line. This is that text for the earlier versions. `None`: any other error.
pub(super) fn unknown_type(py: Python<'_>, error: &PyErr, folder: &Path) -> Option<String> {
    if py.version_info() >= (3, 14) || !error.is_instance_of::<PyNameError>(py) {
        return None;
    }
    let name: String = error.value(py).getattr("name").ok()?.extract().ok()?;
    // Where it was raised, not a line that only led there.
    let mut last = error.traceback(py)?.into_any();
    while let Some(next) = last.getattr("tb_next").ok().filter(|next| !next.is_none()) {
        last = next;
    }
    let path: PathBuf = last.getattr("tb_frame").ok()?.getattr("f_code").ok()?.getattr("co_filename").ok()?.extract().ok()?;
    let line = last.getattr("tb_lineno").ok()?.extract().ok()?;
    let owner = Pointer::new(py, Some(error), folder, &[]).declares(&path, line, &name)?;
    Some(format!("{owner}: name '{name}' is not defined"))
}

/// Gives each error of the start its exact place, and the lines for a terminal.
pub(super) fn point<'a>(
    py: Python<'_>,
    error: Option<&PyErr>,
    folder: &Path,
    found: impl Iterator<Item = &'a mut (String, Problem)>,
) {
    let found: Vec<_> = found.filter(|(_, problem)| problem.code == "startup.app").collect();
    if found.is_empty() {
        return;
    }
    let named: Vec<String> = found.iter().filter_map(|(_, one)| Some(one.at.as_ref()?.file.clone())).collect();
    let pointer = Pointer::new(py, error, folder, &named);
    for (line, problem) in found {
        if let Some(spot) = pointer.find(&problem.text) {
            *line = spot.drawn(&problem.text);
            problem.at =
                Some(Place { file: spot.file, line: spot.line, column: spot.column, end_column: spot.end });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Spot, named, undefined, whole_word};

    #[test]
    fn an_error_names_what_it_is_about() {
        let (one, rest) = named("Greetings.hello(name) needs a type").expect("named");
        assert_eq!((one.class, one.member, one.parameter, rest), ("Greetings", "hello", Some("name"), " needs a type"));
        let (one, rest) = named("Greetings.hello: Bad.b returns object").expect("named");
        assert_eq!((one.member, one.parameter, rest), ("hello", None, ": Bad.b returns object"));
        assert!(named("set cert and key").is_none() && named("2.5 is a number").is_none());
        assert_eq!(undefined("A.b: name 'Helo' is not defined"), Some("Helo"));
        assert_eq!(whole_word("def hello_x, hello", "hello"), Some(13));
    }

    #[test]
    fn the_word_is_underlined() {
        let spot = Spot {
            file: "app.py".into(),
            line: 13,
            column: 5,
            end: 9,
            source: "\té: Helo = 1".into(),
            hint: "did you mean Hello?".into(),
        };
        let wanted = "error: wrong\n   app.py:13\n   |\n13 |  é: Helo = 1\n   |     ^^^^ did you mean Hello?";
        assert_eq!(spot.drawn("wrong"), wanted);
    }
}
