//! What the project holds, read from the files that git knows or could add.
//! Nothing is imported, so it works when the app does not start.

use std::io::{self, Read};
use std::path::Path;
use std::time::{Duration, Instant};

use v2_devtools_core::change::MOST_READ;
use v2_devtools_core::python::{self, Decl, Mark};
use v2_devtools_core::{credentials, git, rules};

const MOST_FILES: usize = 3_000;
const MOST_TIME: Duration = Duration::from_secs(10);
const MOST_PLACES: usize = 40;

#[derive(Debug, Clone)]
pub struct Item {
    pub kind: &'static str,
    pub name: String,
    pub feature: String,
    pub file: String,
    pub line: u32,
    pub detail: String,
}

pub struct Index {
    pub items: Vec<Item>,
    /// What was left out and why.
    pub notes: Vec<String>,
}

/// Every Python file of the project with its text. A link, or a path that leads
/// out of the project, is not read.
pub(crate) fn sources(root: &Path, mut each: impl FnMut(&str, &str)) -> io::Result<(Vec<String>, bool)> {
    let listed = git::run(root, &["ls-files", "-z", "--cached", "--others", "--exclude-standard"])?;
    let real = root.canonicalize()?;
    let start = Instant::now();
    let mut notes = Vec::new();
    let paths = listed.split(|byte| *byte == 0).filter(|path| path.ends_with(b".py"));
    for (count, path) in paths.enumerate() {
        if count >= MOST_FILES || start.elapsed() > MOST_TIME {
            notes.push("the project is large: not every file was read".to_owned());
            return Ok((notes, false));
        }
        let Ok(path) = std::str::from_utf8(path) else { continue };
        let full = root.join(path);
        let plain = std::fs::symlink_metadata(&full)
            .is_ok_and(|info| info.is_file() && info.len() <= MOST_READ as u64);
        if !plain || !full.canonicalize().is_ok_and(|full| full.starts_with(&real)) {
            continue;
        }
        let mut text = String::new();
        if std::fs::File::open(&full).and_then(|file| file.take(MOST_READ as u64 + 1).read_to_string(&mut text)).is_ok()
            && text.len() <= MOST_READ
        {
            each(path, &text);
        }
    }
    Ok((notes, true))
}

pub fn feature_of(path: &str) -> &str {
    let mut parts = path.split('/').skip_while(|part| *part != "features").skip(1);
    match (parts.next(), parts.next()) {
        (Some(feature), Some(_)) => feature,
        _ => "",
    }
}

fn kebab(name: &str) -> String {
    let mut out = String::new();
    for (at, c) in name.chars().enumerate() {
        match c {
            '_' => out.push('-'),
            c if c.is_uppercase() => {
                if at > 0 {
                    out.push('-');
                }
                out.extend(c.to_lowercase());
            }
            c => out.push(c),
        }
    }
    out
}

fn quoted(text: &str) -> &str {
    text.trim_matches(['"', '\''])
}

/// `GET /orders/recent allow="orders.read"`
fn route(unit: &Decl, method: &Decl, mark: &Mark) -> String {
    let base = unit.marks.iter().find(|m| m.is("unit")).and_then(|m| m.keyword("path"));
    let base = base.map_or_else(|| format!("/{}", kebab(unit.short())), |p| quoted(p).to_owned());
    let own = mark.keyword("path").map(|p| quoted(p).to_owned());
    let own = own.unwrap_or_else(|| format!("/{}", kebab(method.short())));
    let path = match own.as_str() {
        "/" => base,
        own => format!("{}{own}", base.trim_end_matches('/')),
    };
    let verb = match mark.keyword("method") {
        Some(verb) => quoted(verb),
        None if mark.is("command") => "POST",
        None => "GET",
    };
    let access = match (mark.keyword("public"), mark.keyword("allow")) {
        (Some("True"), _) => " public".to_owned(),
        (_, Some(allow)) => format!(" allow={allow}"),
        _ => " signed-in".to_owned(),
    };
    format!("{verb} {path}{access}")
}

fn kind(path: &str, decl: &Decl) -> &'static str {
    let marks = [
        "unit", "service", "repo", "contract", "provider", "event", "job", "guard", "around",
    ];
    if let Some(found) = marks.into_iter().find(|word| decl.marks.iter().any(|m| m.is(word))) {
        return found;
    }
    match decl.class {
        // `model.py` or `models.py`, or a folder of one of these names.
        true if path.split('/').any(|part| matches!(part.trim_end_matches(".py"), "model" | "models")) => "table",
        true => "class",
        false => "function",
    }
}

/// The items of one file.
pub fn items(path: &str, module: &python::Module, out: &mut Vec<Item>) {
    let feature = feature_of(path);
    let item = |kind, decl: &Decl, detail| Item {
        kind,
        name: decl.name.clone(),
        feature: feature.to_owned(),
        file: path.to_owned(),
        line: decl.line,
        detail,
    };
    for decl in &module.decls {
        let parent = decl.name.rsplit_once('.').map(|(parent, _)| parent);
        let Some(parent) = parent else {
            out.push(item(kind(path, decl), decl, String::new()));
            continue;
        };
        let mark = decl.marks.iter().find(|m| m.is("query") || m.is("command") || m.is("stream"));
        let class = module.decls.iter().find(|one| one.class && one.name == parent);
        if let (Some(mark), Some(class)) = (mark, class) {
            if class.marks.iter().any(|m| m.is("contract")) {
                out.push(item("method", decl, String::new()));
            } else {
                out.push(item("route", decl, route(class, decl, mark)));
            }
        } else if decl.marks.iter().any(|m| m.is("job")) {
            out.push(item("job", decl, String::new()));
        }
    }
}

pub fn read(root: &Path) -> io::Result<Index> {
    let mut found = Vec::new();
    let mut broken = Vec::new();
    let (mut notes, _) = sources(root, |path, text| {
        if rules::is_test(path) {
            return;
        }
        match python::read(text) {
            Ok(module) => items(path, &module, &mut found),
            Err((line, why)) => broken.push(format!("not read: {path}:{line} {why}")),
        }
    })?;
    notes.extend(broken);
    found.sort_by(|a, b| (&a.feature, &a.file, a.line).cmp(&(&b.feature, &b.file, b.line)));
    Ok(Index { items: found, notes })
}

fn names(line: &str, word: &str) -> bool {
    let part = |c: char| c.is_alphanumeric() || c == '_';
    line.match_indices(word).any(|(at, _)| {
        !line[..at].chars().next_back().is_some_and(part)
            && !line[at + word.len()..].chars().next().is_some_and(part)
    })
}

/// `file:line  text` for each line that names the last part of `name`, without
/// the line that declares it.
pub fn uses(root: &Path, name: &str) -> io::Result<Vec<String>> {
    let word = name.rsplit('.').next().unwrap_or(name);
    let mut found = Vec::new();
    let (notes, _) = sources(root, |path, text| {
        for (at, line) in text.lines().enumerate() {
            let line = line.trim();
            let declares = ["def ", "async def ", "class "]
                .iter()
                .any(|head| line.strip_prefix(head).is_some_and(|rest| rest.starts_with(word)));
            if found.len() < MOST_PLACES && !declares && !line.starts_with('#') && names(line, word) {
                // Before the cut and the file name, so that no secret is left.
                let shown: String = credentials::redact(line).chars().take(100).collect();
                found.push(format!("{path}:{}  {shown}", at + 1));
            }
        }
    })?;
    found.extend(notes);
    Ok(found)
}
