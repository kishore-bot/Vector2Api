//! The Python side of `new`, `new feature`, `new container`, `split` and `join`: the names that
//! Python has taken, the syntax of `app.py`, and the app as the engine reads it.
//! The work is in `v2_cli::scaffold`.

use std::path::{Path, PathBuf};

use pyo3::prelude::*;
use pyo3::types::PyDict;
use v2_cli::scaffold::{self, AppSource, Callers, Facts, Made, Setup, Spots, Taken};
use v2_cli::{NewApp, NewFeature, Reshape, Target};

use super::load::load;
use super::{Failed, Outcome, module_env, set_flavor};
use crate::host::{seal, want_atlas};

fn taken(py: Python<'_>) -> PyResult<Taken> {
    let keyword = py.import("keyword")?;
    let mut keywords: Vec<String> = keyword.getattr("kwlist")?.extract()?;
    keywords.extend(keyword.getattr("softkwlist")?.extract::<Vec<String>>()?);
    let library = py.import("sys")?.getattr("stdlib_module_names")?;
    let library = library.try_iter()?.map(|one| one?.extract()).collect::<PyResult<_>>()?;
    let builtins = py.import("builtins")?.dir()?.extract()?;
    Ok(Taken { keywords, library, builtins })
}

pub(super) fn new_command(py: Python<'_>, asked: &NewApp) -> Outcome {
    let env = module_env(py)?;
    let made = scaffold::new_app(&env, asked, &taken(py)?).map_err(Failed::Say)?;
    println!("made the app {} ({}):", asked.name, asked.shape.word());
    tell(&made);
    // With the wheels in `.venv`, the `vector2` that made the app may lack them.
    let run = match (made.in_venv, cfg!(windows)) {
        (false, _) => "vector2",
        (true, true) => ".venv\\Scripts\\vector2",
        (true, false) => ".venv/bin/vector2",
    };
    println!("next:\n  cd {}\n  {run} check\n  {run} dev", asked.name);
    if let Some(setup) = &made.container {
        container_lines(setup);
    }
    Ok(0)
}

pub(super) fn feature_command(py: Python<'_>, asked: &NewFeature) -> Outcome {
    let root = asked.target.folder();
    let root = std::path::absolute(&root).unwrap_or(root);
    let file = root.join(Path::new(&asked.target.source).file_name().unwrap_or_default());
    let taken = taken(py)?;
    // The name is checked before it is put into Python code.
    scaffold::check_feature(&asked.name, &taken).map_err(Failed::Say)?;
    let package = module_env(py)?.package;
    // Without somebody who says who calls, the closed routes would stop the start.
    let token = match asked.small || scaffold::names_callers(&root, &package) {
        true => None,
        false => Some(dev_token(py)?),
    };
    let (wired, had_tokens) = match wired(py, &file, &asked.name, token.as_deref()) {
        Ok((before, after, had)) => (Ok((before, after)), had),
        Err(why) => (Err(why), false),
    };
    let callers = match token {
        None => Callers::Module,
        Some(_) if had_tokens => Callers::Tokens,
        Some(token) => Callers::Token(token),
    };
    let source = AppSource { file: &file, wired, callers };
    let made = scaffold::new_feature(&root, asked, &taken, &source).map_err(Failed::Say)?;
    println!("made the feature {}:", asked.name);
    tell(&made);
    println!("next: vector2 check");
    Ok(0)
}

pub(super) fn container_command(py: Python<'_>, target: &Target) -> Outcome {
    let root = target.folder();
    let root = std::path::absolute(&root).unwrap_or(root);
    let added = scaffold::new_container(&root, target, module_env(py)?.version).map_err(Failed::Say)?;
    println!("made the container file:");
    for file in &added.files {
        println!("  {file}");
    }
    for left in &added.left {
        println!("left to do: {left}");
    }
    container_lines(&added.setup);
    Ok(0)
}

/// Build and run with Podman or Docker, whichever is there.
fn container_lines(setup: &Setup) {
    println!("container:");
    for line in scaffold::commands(scaffold::installed_program(), setup) {
        println!("  {line}");
    }
}

fn tell(made: &Made) {
    for file in &made.files {
        println!("  {file}");
    }
    for left in &made.left {
        println!("left to do: {left}");
    }
}

/// A token that nobody can guess, also when dev listens on a network.
fn dev_token(py: Python<'_>) -> PyResult<String> {
    let secrets = py.import("secrets")?;
    let random: String = secrets.call_method1("token_hex", (12,))?.extract()?;
    Ok(format!("dev-{random}"))
}

/// `(before, after)` of `app.py` with the feature in `App(...)`, parsed by the
/// running Python, and whether it has `tokens=`. `Err`: why it must be done by
/// hand.
fn wired(py: Python<'_>, file: &Path, name: &str, token: Option<&str>) -> Result<(String, String, bool), String> {
    let text = std::fs::read_to_string(file).map_err(|error| error.to_string())?;
    let spots = spots(py, &text, name).map_err(|error| format!("app.py cannot be read: {error}"))??;
    let after = scaffold::wire(&text, &spots, name, token)?;
    py.import("ast")
        .and_then(|ast| ast.call_method1("parse", (&after,)))
        .map_err(|error| format!("the changed app.py would not parse: {error}"))?;
    Ok((text, after, spots.has_tokens))
}

/// Where the feature goes. The inner error: the file is not one that is changed.
fn spots(py: Python<'_>, text: &str, name: &str) -> PyResult<Result<Spots, String>> {
    let ast = py.import("ast")?;
    let tree = ast.call_method1("parse", (text,))?;
    // Python counts lines, and columns in bytes of UTF-8.
    let starts: Vec<usize> = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(at, _)| at + 1))
        .collect();
    let at = |node: &Bound<'_, PyAny>, line: &str, column: &str| -> PyResult<usize> {
        let line: usize = node.getattr(line)?.extract()?;
        let column: usize = node.getattr(column)?.extract()?;
        Ok(starts.get(line.saturating_sub(1)).copied().unwrap_or(text.len()) + column)
    };
    let (call_kind, name_kind, alias_kind) = (ast.getattr("Call")?, ast.getattr("Name")?, ast.getattr("alias")?);
    let mut calls = Vec::new();
    let mut imports_caller = false;
    for node in ast.call_method1("walk", (&tree,))?.try_iter()? {
        let node = node?;
        if node.is_instance(&call_kind)? {
            let called = node.getattr("func")?;
            if called.is_instance(&name_kind)? && called.getattr("id")?.extract::<String>()? == "App" {
                calls.push(node);
            }
        } else if node.is_instance(&name_kind)? {
            if node.getattr("id")?.extract::<String>()? == name {
                return Ok(Err(format!("app.py already uses the name {name}")));
            }
        } else if node.is_instance(&alias_kind)? {
            let written: Option<String> = node.getattr("asname")?.extract()?;
            let written = match written {
                Some(written) => written,
                None => node.getattr("name")?.extract()?,
            };
            imports_caller |= written == "Caller";
            if written == name {
                return Ok(Err(format!("app.py already imports the name {name}")));
            }
        }
    }
    let [call] = calls.as_slice() else {
        return Ok(Err(format!("app.py has {} calls of App(...), not one", calls.len())));
    };
    let call_start = at(call, "lineno", "col_offset")?;
    let mut after_arguments = None;
    let mut after_last = None;
    for argument in call.getattr("args")?.try_iter()? {
        after_arguments = Some(at(&argument?, "end_lineno", "end_col_offset")?);
        after_last = after_arguments;
    }
    let mut first_keyword = None;
    let keywords = call.getattr("keywords")?;
    let mut has_tokens = false;
    for keyword in keywords.try_iter()? {
        let keyword = keyword?;
        let named: Option<String> = keyword.getattr("arg")?.extract()?;
        has_tokens |= named.as_deref() == Some("tokens");
        if first_keyword.is_none() {
            first_keyword = Some(at(&keyword, "lineno", "col_offset")?);
        }
        after_last = after_last.max(Some(at(&keyword, "end_lineno", "end_col_offset")?));
    }
    let imports = (ast.getattr("Import")?, ast.getattr("ImportFrom")?);
    let mut after_imports = None;
    let mut docstring = None;
    for (index, node) in tree.getattr("body")?.try_iter()?.enumerate() {
        let node = node?;
        let is_import = node.is_instance(&imports.0)? || node.is_instance(&imports.1)?;
        let end = at(&node, "end_lineno", "end_col_offset")?;
        if is_import && end < call_start {
            after_imports = Some(end);
        }
        // A docstring stays first.
        if index == 0 && node.is_instance(&ast.getattr("Expr")?)? {
            let value = node.getattr("value")?;
            if value.is_instance(&ast.getattr("Constant")?)? {
                docstring = Some(end);
            }
        }
    }
    Ok(Ok(Spots {
        after_arguments,
        first_keyword,
        close: at(call, "end_lineno", "end_col_offset")?.saturating_sub(1),
        after_imports: after_imports.or(docstring),
        after_last,
        has_tokens,
        imports_caller,
    }))
}

pub(super) fn reshape_command(py: Python<'_>, asked: &Reshape) -> Outcome {
    let folder: PathBuf = asked.target.folder();
    let folder = std::path::absolute(&folder).unwrap_or(folder);
    // The features, their tables and events come from the app as the engine
    // reads it, as `explain` does. No port and no database is opened.
    seal();
    want_atlas();
    set_flavor(py, "dev")?;
    let app = load(py, &asked.target)?;
    let Some(atlas) = &app.get().atlas else {
        return Err(Failed::Say("the app was made before the command began. Nothing was changed".into()));
    };
    if let Some(error) = &atlas.error {
        return Err(Failed::Say(format!("the app could not be read: {error}. Nothing was changed")));
    }
    let facts = Facts::of(atlas);
    // What the app printed while it was imported comes first.
    let stdout = py.import("sys")?.getattr("stdout")?;
    stdout.call_method("flush", (), None::<&Bound<'_, PyDict>>)?;
    let remote = module_env(py)?.installed("remote");
    let said = scaffold::reshape(&folder, asked, &facts, remote).map_err(Failed::Say)?;
    println!("{said}");
    Ok(0)
}
