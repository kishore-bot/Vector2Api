//! What the command says, in the types of `vector2 check --json`.

use std::path::Path;

use v2_devtools_core::escape;
use v2_studio_format::{Check, Edit, FORMAT, Fix, Level, Place, Problem};

use crate::pipeline::Done;
use crate::project::Project;
use crate::ruff::{self, Change, Rules, Style};

/// Line and column of a byte of `text`, both from 1. A column counts characters.
pub fn line_column(text: &str, at: usize) -> (u32, u32) {
    let before = text.get(..at).unwrap_or(text);
    let start = before.rfind('\n').map_or(0, |end| end + 1);
    let number = |count: usize| u32::try_from(count + 1).unwrap_or(u32::MAX);
    (number(before.matches('\n').count()), number(before[start..].chars().count()))
}

pub fn problem(code: &str, level: Level, file: &str, text: impl Into<String>) -> Problem {
    Problem {
        code: code.to_owned(),
        level,
        text: text.into(),
        at: Some(Place { file: file.to_owned(), line: 1, column: 1, end_column: 0 }),
        fix: None,
        why: None,
        ideas: Vec::new(),
    }
}

fn place(found: &mut Problem, text: &str, at: usize) {
    let (line, column) = line_column(text, at);
    if let Some(place) = &mut found.at {
        (place.line, place.column) = (line, column);
    }
}

pub(crate) fn edit(file: &str, source: &str, change: &Change) -> Edit {
    let (line, column) = line_column(source, change.start);
    let (end_line, end_column) = line_column(source, change.end);
    Edit { file: file.to_owned(), line, column, end_line, end_column, new_text: change.text.clone() }
}

fn advice(text: &str, file: &str, source: &str, changes: &[Change]) -> Fix {
    Fix { text: text.to_owned(), edits: changes.iter().map(|change| edit(file, source, change)).collect() }
}

pub struct About<'a> {
    pub root: &'a Path,
    pub file: &'a str,
    /// The text that is in the file when the command ends, without a BOM.
    pub text: &'a str,
    pub project: &'a Project,
    pub style: Style,
}

/// What is only said about one file: nothing of it is changed.
pub fn said(about: &About<'_>, done: &Done, into: &mut Vec<Problem>) {
    let About { root, file, text, project, style } = *about;
    let imports = ruff::facts(text).map(|facts| facts.imports).unwrap_or_default();
    for kept in done.kept() {
        // An earlier round may have said it of an import that went later.
        let Some(import) = imports.iter().find(|import| import.bound() == kept.name) else { continue };
        let said = format!("{} is not used and stays: {}", kept.name, kept.why);
        let mut found = problem("format.kept-import", Level::Info, file, said);
        place(&mut found, text, import.start);
        into.push(found);
    }
    if let Some(why) = done.unsorted() {
        into.push(problem("format.unsorted", Level::Info, file, format!("the imports are not sorted: {why}")));
    }
    let full = root.join(file);
    for one in ruff::findings(root, &full, text, Rules::Variables, style.line).unwrap_or_default() {
        let mut found = problem("format.unused-variable", Level::Warning, file, one.message.clone());
        place(&mut found, text, one.start);
        found.fix = Some(advice("Remove the variable", file, text, &one.changes));
        into.push(found);
    }
    let data = file.split('/').any(|part| matches!(part.trim_end_matches(".py"), "model" | "models" | "dto" | "schemas"));
    for one in ruff::say(text, data, &|name| project.reads(name)) {
        let mut found = problem(one.code, Level::Warning, file, one.text);
        place(&mut found, text, one.start);
        let changes: Vec<Change> =
            one.remove.iter().map(|(start, end)| Change { start: *start, end: *end, text: String::new() }).collect();
        found.fix = Some(advice(one.idea, file, text, &changes));
        into.push(found);
    }
}

/// One problem for a terminal.
pub fn line(one: &Problem) -> String {
    let at = one.at.as_ref().map(|at| format!("{}:{}: ", at.file, at.line)).unwrap_or_default();
    let idea = one.fix.as_ref().map(|fix| format!(". {}", fix.text)).unwrap_or_default();
    escape(&format!("{at}{}: {}{idea}", one.code, one.text))
}

/// The one line of `--json`.
pub fn json(problems: Vec<Problem>) -> String {
    let check = Check { format: FORMAT, problems };
    // These types hold only texts and numbers, which always serialize.
    serde_json::to_string(&check).unwrap_or_else(|_| format!("{{\"format\":{FORMAT},\"problems\":[]}}"))
}

/// The answer when the command could not run.
pub fn failure(why: &str) -> String {
    let mut found = problem("format.failed", Level::Error, "", why);
    found.at = None;
    json(vec![found])
}
