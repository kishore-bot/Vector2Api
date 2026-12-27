//! Marks that reach a file through a star import or a re-export of the project,
//! such as `from vector2 import *` or `from app.web import query`.

use super::Module;

/// The marks of Vector2API that carry a permission or a protection.
const MARKS: [&str; 13] = [
    "query", "command", "stream", "session", "unit", "guard", "around", "job", "step", "paid",
    "agent", "rag", "cag",
];

/// Names such marks `vector2.NAME`, so that the rules read them. A mark too
/// many is better than one that is not seen. `project` says whether the first
/// part of a module name is a part of this project.
pub fn own_marks(module: &mut Module, project: &dyn Fn(&str) -> bool) {
    let ours = |name: &str| project(name.split('.').next().unwrap_or(name));
    let star = module.imports.iter().any(|one| {
        one.member == "*" && (one.level > 0 || one.module.starts_with("vector2") || ours(&one.module))
    });
    for mark in module.decls.iter_mut().flat_map(|decl| &mut decl.marks) {
        let (from, last) = mark.name.rsplit_once('.').unwrap_or(("", &mark.name));
        if mark.name.starts_with("vector2.") || !MARKS.contains(&last) {
            continue;
        }
        let known = match mark.name.contains('.') {
            true => mark.name.starts_with('.') || ours(from),
            false => star,
        };
        if known {
            mark.name = format!("vector2.{last}");
        }
    }
}
