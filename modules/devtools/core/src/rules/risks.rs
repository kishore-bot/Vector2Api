//! New code that opens a hole or hides a fault. Only what the change adds counts, so
//! an old project is not asked about its past.

use super::{
    BLOCKS, EVAL, HIDDEN_WORDS, LOAD, LONG_FILE, LONG_FUNCTION, PATH, PROGRAM, Python, SHARED, SHELL, SWALLOWED, URL, added,
};
use crate::finding::Finding;
use crate::python::Risk;

/// Lines that a person can still hold in the head.
const FUNCTION: u32 = 60;
const FILE: u32 = 400;

pub fn check(file: &Python, out: &mut Vec<Finding>) {
    if file.is_test() || file.path.split('/').any(|part| part == "migrations") {
        return;
    }
    let path = &file.path;
    for (risk, at, line) in added(&file.before.risks, &file.after.risks, |one| (one.0, one.1.clone())) {
        let (rule, text) = match risk {
            Risk::Eval => (EVAL, format!("{at} runs text as code")),
            Risk::Load => (LOAD, format!("{at} can run code from the data")),
            Risk::Shell => (SHELL, format!("{at} gives a text to a shell")),
            Risk::Program => (PROGRAM, format!("{at} starts another program")),
            Risk::Path => (PATH, format!("{at} takes its path from the client")),
            Risk::Url => (URL, format!("{at} takes its address from the client")),
            Risk::Blocks => (BLOCKS, format!("{at} waits without await")),
            Risk::Swallowed => (SWALLOWED, format!("{at} drops every error without a word")),
            Risk::Shared => (SHARED, format!("{at} belongs to the whole process and is changed by a function")),
            Risk::Hidden => (HIDDEN_WORDS, format!("{at} takes its words from a variable")),
        };
        out.push(Finding::new(rule, path, *line, text));
    }
    for decl in file.after.decls.iter().filter(|decl| decl.lines > FUNCTION) {
        let before = file.before.decls.iter().find(|old| old.name == decl.name).map_or(0, |old| old.lines);
        if before <= FUNCTION {
            let text = format!("{} has {} lines, more than {FUNCTION}", decl.name, decl.lines);
            out.push(Finding::new(LONG_FUNCTION, path, decl.line, text));
        }
    }
    if file.after.lines > FILE && file.before.lines <= FILE {
        out.push(Finding::new(LONG_FILE, path, 0, format!("the file has {} lines, more than {FILE}", file.after.lines)));
    }
}
