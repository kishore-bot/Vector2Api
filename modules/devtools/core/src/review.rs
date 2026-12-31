//! Runs every rule over a change.

use std::collections::BTreeSet;
use std::io;
use std::path::Path;

use crate::change::{self, Change, FileChange, Side};
use crate::finding::{Finding, Level};
use crate::git;
use crate::policy;
use crate::python::{self, Module};
use crate::rules::{self, Python};
use crate::state;
use crate::task::{self, Task};

#[derive(Debug, Clone, Default)]
pub struct Options {
    /// The commit to compare with. None: the start of the task, else `HEAD`.
    pub base: Option<String>,
    /// What the next commit holds, not the files on disk.
    pub staged: bool,
}

#[derive(Debug, Clone)]
pub struct Review {
    pub findings: Vec<Finding>,
    /// Names exactly this change under these rules and this task.
    pub digest: String,
    /// The changed files.
    pub files: Vec<String>,
    pub task: Option<Task>,
}

impl Review {
    /// The strictest level found.
    pub fn level(&self) -> Option<Level> {
        self.findings.iter().map(|finding| finding.rule.level).max()
    }
}

/// `root` is the top of the repository, `home` the folder that holds the state
/// of the guard.
pub fn review(root: &Path, home: &Path, options: &Options) -> io::Result<Review> {
    let task = task::current(&state::folder(home, root))?;
    // A commit is compared with the commit before it; everything else with the
    // start of the task, so that commits of the agent stay visible.
    let from = match (&options.base, &task, options.staged) {
        (Some(base), _, _) => Some(base.as_str()),
        (None, Some(task), false) if task.base != git::EMPTY_TREE => Some(task.base.as_str()),
        _ => None,
    };
    let base = git::commit(root, from)?;
    let change = change::read(root, &base, options.staged)?;
    let (policy, rules_text, broken) = policy::of(root, &base);
    let mut findings = Vec::new();
    if let Some(broken) = broken {
        findings.push(Finding::new(rules::POLICY, policy::FILE, 0, broken));
    }
    findings.extend(check(root, &change, &policy, task.as_ref()));
    findings.sort_by(|a, b| {
        (b.rule.level, &a.file, a.line, a.rule.id).cmp(&(a.rule.level, &b.file, b.line, b.rule.id))
    });
    let task_text = serde_json::to_string(&task).map_err(io::Error::other)?;
    Ok(Review {
        digest: change::digest(root, &change, &[&rules_text, &task_text]),
        files: change.files.iter().map(|file| file.path.clone()).collect(),
        findings,
        task,
    })
}

pub(crate) fn check(
    root: &Path,
    change: &Change,
    policy: &policy::Policy,
    task: Option<&Task>,
) -> Vec<Finding> {
    let mut out = Vec::new();
    rules::files::check(change, policy, &mut out);
    let mut python = Vec::new();
    for file in &change.files {
        // A new decision is what `context` writes while a task runs.
        let decision = file.before.is_none() && file.path.starts_with("docs/decisions/");
        if let Some(task) = task
            && !decision
            && !task.allows(&file.path)
        {
            let text = format!("outside the task `{}`", task.name);
            out.push(Finding::new(rules::OUTSIDE, &file.path, 0, text));
        }
        rules::secrets::file(file, &mut out);
        rules::config::check(file, &mut out);
        if file.path.ends_with(".py") {
            python.extend(parsed(file, &mut out));
        }
    }
    let mut paths: Vec<String> = change.files.iter().map(|file| file.path.clone()).collect();
    // The disk may lack a feature or a package that the commit still holds.
    if change.staged {
        paths.extend(git::tracked(root));
    }
    let parts = project_parts(root, &paths);
    for file in &mut python {
        python::own_marks(&mut file.before, &|name| parts.contains(name));
        python::own_marks(&mut file.after, &|name| parts.contains(name));
    }
    pair_moved(&mut python);
    let areas = rules::borders::areas(root, &paths);
    for file in &python {
        rules::secrets::code(file, policy, &mut out);
        rules::code::protections(file, &mut out);
        rules::code::calls(file, &mut out);
        rules::code::sql(file, &mut out);
        rules::risks::check(file, &mut out);
        // The `vector.toml` of the app that holds the file says its shape.
        let shape = shape(root, &rules::borders::app_of(&file.path), change.staged);
        let apart = shape.as_deref() != Some("monolith");
        rules::borders::check(file, &areas, apart, policy, &mut out);
    }
    let (tests, others): (Vec<&Python>, Vec<&Python>) =
        python.iter().partition(|file| file.is_test());
    rules::guards::calls(&others, &mut out);
    rules::tests_weakened::check(&tests, &mut out);
    out
}

/// The first names a module of this project can have: the usual folders, those
/// of the changed files, and the packages and files of each app.
fn project_parts(root: &Path, paths: &[String]) -> BTreeSet<String> {
    let mut parts: BTreeSet<String> = ["app", "core", "features"].map(str::to_owned).into();
    let mut add = |name: &str| {
        parts.insert(name.strip_suffix(".py").unwrap_or(name).to_owned());
    };
    let mut homes = BTreeSet::from([root.to_path_buf()]);
    for path in paths.iter().filter(|path| path.ends_with(".py")) {
        // Every folder can be where imports start, such as `src/shop`.
        path.split('/').for_each(&mut add);
        homes.insert(root.join(rules::borders::app_of(path)));
    }
    for home in homes {
        for entry in std::fs::read_dir(home).into_iter().flatten().flatten() {
            let path = entry.path();
            if (path.is_dir() || path.extension().is_some_and(|one| one == "py"))
                && let Ok(name) = entry.file_name().into_string()
            {
                add(&name);
            }
        }
    }
    parts
}

fn shape(root: &Path, app: &str, staged: bool) -> Option<String> {
    let file = match app {
        "" => "vector.toml".to_owned(),
        app => format!("{app}/vector.toml"),
    };
    // With no commit named, git reads the path from the index.
    let bytes = match staged {
        true => git::file_of(root, "", &file)?,
        false => std::fs::read(root.join(&file)).ok()?,
    };
    let table: toml::Table = std::str::from_utf8(&bytes).ok()?.parse().ok()?;
    Some(table.get("shape")?.get("kind")?.as_str()?.to_owned())
}

/// Both sides of one Python file, or None with a finding when a side cannot be
/// read: no file is passed in silence.
fn parsed(file: &FileChange, out: &mut Vec<Finding>) -> Option<Python> {
    let mut unread = |line, why: String| {
        out.push(Finding::new(rules::UNREAD, &file.path, line, why));
        None
    };
    let after: Module = match &file.after {
        None => Module::default(),
        Some(side) => match side.text().map(python::read) {
            None => return unread(0, "not checked: too large, a link or not UTF-8".into()),
            Some(Err((line, why))) => return unread(line, format!("not checked: {why}")),
            Some(Ok(module)) => module,
        },
    };
    // A broken old side counts as empty, so everything in it is new.
    let before = file.before.as_ref().and_then(Side::text).map(python::read);
    let before = before.and_then(Result::ok).unwrap_or_default();
    Some(Python { path: file.path.clone(), before, after })
}

/// A file that was moved and changed is one deleted and one new file. Pair them
/// by their classes and functions, so that what was lost on the way is seen.
fn pair_moved(files: &mut Vec<Python>) {
    let empty = |module: &Module| module.decls.is_empty() && module.imports.is_empty();
    let shared = |a: &Module, b: &Module| {
        a.decls.iter().filter(|d| b.decls.iter().any(|other| other.name == d.name)).count()
    };
    let mut at = 0;
    while at < files.len() {
        if !empty(&files[at].after) || files[at].before.decls.is_empty() || files[at].is_test() {
            at += 1;
            continue;
        }
        let gone = &files[at].before;
        let new = files
            .iter()
            .enumerate()
            .filter(|(_, file)| empty(&file.before) && shared(gone, &file.after) > 0)
            .max_by_key(|(_, file)| shared(gone, &file.after))
            .map(|(index, _)| index);
        match new {
            Some(new) => {
                files[new].before = files[at].before.clone();
                files.remove(at);
            }
            None => at += 1,
        }
    }
}
