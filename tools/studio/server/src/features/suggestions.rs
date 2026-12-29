//! The view "Suggestions": the problems of `check`, by kind, and what may be
//! done with each of them.

use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;

use v2_studio_format::{Fix, Level, Problem};

use super::change::{Checked, FileChange, plan};
use super::names::short_line;
use super::tree::Node;
use super::{circle, ignore};
use crate::lsp::documents::Documents;
use crate::lsp::uri;
use crate::project::files::inside;

/// What the lines are made from.
pub struct Known<'a> {
    pub root: &'a Path,
    pub documents: &'a Documents,
    pub checked: &'a Checked,
}

/// Names one problem. It does not change with its place in the list, so an old
/// button can never mean another problem.
pub fn key(problem: &Problem) -> String {
    let mut hash = DefaultHasher::new();
    serde_json::to_string(problem).unwrap_or_default().hash(&mut hash);
    format!("{:016x}", hash.finish())
}

/// The ideas, the best first; `fix` for a problem without them.
pub fn ways(problem: &Problem) -> Vec<&Fix> {
    match problem.ideas.is_empty() {
        true => problem.fix.iter().collect(),
        false => problem.ideas.iter().collect(),
    }
}

/// The first way that has edits which may be made now.
pub fn first_fix(known: &Known<'_>, problem: &Problem) -> Option<Vec<FileChange>> {
    ways(problem)
        .into_iter()
        .find_map(|fix| plan(known.root, known.documents, known.checked, &fix.edits).ok())
}

/// The order of the group, and its name.
fn group(code: &str) -> (u8, String) {
    let word = code.split('.').next().unwrap_or_default();
    match word {
        "circle" => (0, "Circles".into()),
        "personal" => (1, "Personal data".into()),
        "" => (2, "Other".into()),
        _ => {
            let mut rest = word.chars();
            let first = rest.next().map(|c| c.to_ascii_uppercase());
            (2, first.into_iter().chain(rest).collect())
        }
    }
}

pub fn icon(level: Level) -> &'static str {
    match level {
        Level::Error | Level::Unknown => "error",
        Level::Warning => "warning",
        Level::Info => "info",
    }
}

fn line(known: &Known<'_>, problem: &Problem) -> Node {
    let label = match circle::parse(&problem.code, &problem.text) {
        Some(circle) => format!("{}: {}", circle.title, circle.path()),
        None => problem.text.clone(),
    };
    let at = problem.at.as_ref();
    let file = at.and_then(|at| inside(known.root, &at.file));
    let fix = first_fix(known, problem).is_some();
    let ignore = ignore::known(problem) && file.is_some();
    let why = problem.why.as_deref().map(|why| format!("\nWhy: {why}"));
    Node {
        label: short_line(&label),
        detail: at.map_or_else(String::new, |at| format!("{}:{}", at.file, at.line)),
        icon: icon(problem.level),
        file: file.map(|path| uri::from_path(&path)),
        line: at.map_or(0, |at| at.line),
        suggestion: Some(key(problem)),
        context: Some(match (fix, ignore) {
            (true, true) => "suggestion fix ignore",
            (true, false) => "suggestion fix",
            (false, true) => "suggestion ignore",
            (false, false) => "suggestion",
        }),
        tooltip: Some(format!("{}{}", problem.text, why.unwrap_or_default())),
        ..Node::default()
    }
}

/// The groups with their lines.
pub fn tree(known: &Known<'_>, problems: &[Problem]) -> Vec<Node> {
    let mut groups: BTreeMap<(u8, String), Vec<Node>> = BTreeMap::new();
    for problem in problems {
        groups.entry(group(&problem.code)).or_default().push(line(known, problem));
    }
    let groups = groups.into_iter();
    groups
        .map(|((_, label), children)| Node {
            label,
            detail: children.len().to_string(),
            icon: "list-tree",
            children,
            ..Node::default()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use v2_studio_format::Check;

    use super::{Known, key, tree};
    use crate::features::change::Checked;
    use crate::lsp::documents::Documents;

    #[test]
    fn groups_count_and_no_fix_without_edits() {
        let text = r#"{"format":1,"problems":[
          {"code":"setting.cors","level":"warning","text":"s"},
          {"code":"personal.unmarked","level":"warning","text":"p","ideas":[{"text":"advice"}]},
          {"code":"circle.events","level":"warning","text":"c"},
          {"level":"error","text":"o"}]}"#;
        let check: Check = serde_json::from_str(text).expect("sample");
        let root = std::env::temp_dir();
        let (documents, checked) = (Documents::default(), Checked::default());
        let known = Known {
            root: &root,
            documents: &documents,
            checked: &checked,
        };
        let groups = tree(&known, &check.problems);
        let names: Vec<_> = groups.iter().map(|group| &*group.label).collect();
        assert_eq!(names, ["Circles", "Personal data", "Other", "Setting"]);
        let lines = groups.iter().flat_map(|group| &group.children);
        assert_eq!(lines.clone().count(), check.problems.len());
        assert!(lines.map(|line| line.context).all(|one| one == Some("suggestion")));
        assert_ne!(key(&check.problems[0]), key(&check.problems[1]));
    }
}
