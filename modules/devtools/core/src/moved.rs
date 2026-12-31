//! What moved between the files of a change. The rules compare a file with
//! itself, so a declaration that left one file and arrived in another one must
//! take its old side with it, or what it lost on the way is not seen.

use crate::python::{Decl, Module};
use crate::rules::Python;

/// A declaration that has something to lose.
fn protected(decl: &Decl) -> bool {
    decl.tenant > 0 || has_tenant_field(decl) || decl.marks.iter().any(|mark| mark.name.starts_with("vector2."))
}

fn has_tenant_field(decl: &Decl) -> bool {
    decl.fields.iter().any(|field| field == "tenant" || field == "tenant_id")
}

fn named<'a>(decls: &'a [Decl], name: &str) -> Option<&'a Decl> {
    decls.iter().find(|decl| decl.name == name)
}

/// Whether `new` has all that `old` had, written the same way.
pub(crate) fn keeps(new: &Decl, old: &Decl) -> bool {
    let marks = |decl: &Decl| -> Vec<(String, Vec<(String, String)>)> {
        let own = decl.marks.iter().filter(|mark| mark.name.starts_with("vector2."));
        own.map(|mark| (mark.name.clone(), mark.keywords.clone())).collect()
    };
    marks(new) == marks(old)
        && (old.tenant == 0 || new.tenant > 0)
        && (!has_tenant_field(old) || has_tenant_field(new))
}

/// Gives each file the old side of what arrived in it.
pub(crate) fn follow(files: &mut Vec<Python>) {
    let gone: Vec<Decl> = files
        .iter()
        .filter(|file| !file.is_test())
        .flat_map(|file| {
            let left = |decl: &&Decl| protected(decl) && named(&file.after.decls, &decl.name).is_none();
            file.before.decls.iter().filter(left).cloned()
        })
        .collect();
    // New in its file, or written over one of the same name that protected other things.
    let arrived: Vec<(String, Decl)> = files
        .iter()
        .filter(|file| !file.is_test())
        .flat_map(|file| {
            let new = |decl: &&Decl| {
                named(&file.before.decls, &decl.name).is_none_or(|old| !keeps(decl, old))
            };
            file.after.decls.iter().filter(new).map(|decl| (file.path.clone(), decl.clone()))
        })
        .collect();
    pair_moved(files);
    for (path, decl) in arrived {
        let Some(file) = files.iter_mut().find(|file| file.path == path) else { continue };
        let same: Vec<&Decl> = gone.iter().filter(|old| old.name == decl.name).collect();
        // A move that changed nothing answers for itself; else any of them may
        // be where this one comes from.
        match same.iter().find(|old| keeps(&decl, old)) {
            Some(&clean) => file.moved.push(clean.clone()),
            None => file.moved.extend(same.into_iter().cloned()),
        }
    }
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
