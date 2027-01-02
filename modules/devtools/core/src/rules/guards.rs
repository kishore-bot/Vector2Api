//! Guards that are lost away from their mark: a `guards=` or `around=` of an
//! `App(...)` or `Feature(...)` call, and a renamed unit.

use std::collections::BTreeSet;

use super::{GUARD_REMOVED, Python, added};
use crate::finding::Finding;
use crate::moved::keeps;
use crate::python::{Call, Decl, Mark};

const KEYS: [&str; 2] = ["guards", "around"];

/// The names in `(Owner, Signed)`.
pub fn names(text: &str) -> Vec<&str> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty()).collect()
}

/// One guard of one `App` or `Feature`.
struct Held<'a> {
    /// `App` or `Feature`, and what tells it from the others.
    holder: (&'a str, &'a str),
    key: &'static str,
    guard: &'a str,
    path: &'a str,
}

fn holder(call: &Call) -> Option<(&str, &str)> {
    let callee = call.name.rsplit('.').next().unwrap_or("");
    if !matches!(callee, "App" | "Feature") {
        return None;
    }
    let named = call.keyword("name").unwrap_or(match call.target.as_str() {
        "" => &call.first,
        target => target,
    });
    Some((callee, named))
}

/// The holders with their file and line, and the guards they run.
type Side<'a> = (Vec<(&'a str, (&'a str, &'a str), u32)>, Vec<Held<'a>>);

fn side<'a>(files: &[&'a Python], of: fn(&Python) -> &crate::python::Module) -> Side<'a> {
    let (mut holders, mut held) = (Vec::new(), Vec::new());
    for &file in files {
        for call in &of(file).calls {
            let Some(holder) = holder(call) else { continue };
            holders.push((file.path.as_str(), holder, call.line));
            for key in KEYS {
                for guard in names(call.keyword(key).unwrap_or("")) {
                    held.push(Held { holder, key, guard, path: &file.path });
                }
            }
        }
    }
    (holders, held)
}

/// `files`: the changed Python files that are no tests, so that an `App` that
/// moved to another file is still found.
pub fn calls(files: &[&Python], out: &mut Vec<Finding>) {
    let (_, before) = side(files, |file| &file.before);
    let (holders, after) = side(files, |file| &file.after);
    // Two files may name a `Feature` alike, so the file counts too.
    let exact = |one: &Held| {
        let text = |text: &str| text.to_owned();
        (text(one.path), text(one.holder.0), text(one.holder.1), one.key, text(one.guard))
    };
    for one in added(&after, &before, exact) {
        let here = holders.iter().find(|(path, holder, _)| *path == one.path && *holder == one.holder);
        // Gone from its file: it moved or has another name now. The guard must
        // then be there as often as before.
        if here.is_none() {
            let count = |all: &[Held]| {
                let same = |other: &&Held| {
                    other.holder.0 == one.holder.0 && other.key == one.key && other.guard == one.guard
                };
                all.iter().filter(same).count()
            };
            if count(&after) >= count(&before) {
                continue;
            }
        }
        let (callee, name) = one.holder;
        let text = format!("{callee}({name}) no longer runs {} of {}=", one.guard, one.key);
        let line = here.map_or(0, |(_, _, line)| *line);
        out.push(Finding::new(GUARD_REMOVED, one.path, line, text));
    }
}

fn unit(decl: &Decl) -> Option<&Mark> {
    decl.marks.iter().find(|mark| mark.is("unit"))
}

fn guards(decl: &Decl) -> Vec<(&str, &str)> {
    let Some(mark) = unit(decl) else { return Vec::new() };
    KEYS.iter()
        .flat_map(|key| names(mark.keyword(key).unwrap_or("")).into_iter().map(move |g| (*key, g)))
        .collect()
}

/// A unit that has another name now and runs fewer guards.
pub fn renamed(file: &Python, out: &mut Vec<Finding>) {
    let only = |decls: &'_ [Decl], other: &[Decl]| -> Vec<Decl> {
        let new = |d: &&Decl| !other.iter().any(|one| one.name == d.name);
        decls.iter().filter(|d| unit(d).is_some()).filter(new).cloned().collect()
    };
    let gone = only(&file.before.decls, &file.after.decls);
    let mut new = only(&file.after.decls, &file.before.decls);
    // What came unchanged from another file is no heir of a gone name.
    new.retain(|one| !file.moved.iter().any(|moved| moved.name == one.name && keeps(one, moved)));
    let methods = |decls: &[Decl], class: &str| -> BTreeSet<String> {
        let prefix = format!("{class}.");
        decls.iter().filter_map(|d| d.name.strip_prefix(&prefix).map(str::to_owned)).collect()
    };
    for old in gone.iter().filter(|old| !guards(old).is_empty()) {
        let had = guards(old);
        let inside = methods(&file.before.decls, &old.name);
        let shared = |one: &Decl| methods(&file.after.decls, &one.name).intersection(&inside).count();
        let lacks = |one: &Decl| had.iter().any(|guard| !guards(one).contains(guard));
        // The unit with the same methods, else any new one without the guards.
        let heir = match new.iter().filter(|one| shared(one) > 0).max_by_key(|one| shared(one)) {
            Some(heir) => Some(heir).filter(|heir| lacks(heir)),
            None => new.iter().find(|one| lacks(one)).filter(|_| new.iter().all(lacks)),
        };
        let Some(heir) = heir else { continue };
        for (key, guard) in had.iter().filter(|guard| !guards(heir).contains(guard)) {
            let text = format!("{} may be {} without {guard} of {key}=", heir.name, old.name);
            out.push(Finding::new(GUARD_REMOVED, &file.path, heir.line, text));
        }
    }
}
