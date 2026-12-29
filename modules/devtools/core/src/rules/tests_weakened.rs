//! A test that was deleted, skipped or weakened. Tests are matched by name over
//! all changed test files, so a moved test is no finding.

use std::collections::BTreeMap;

use super::{Python, TEST_DELETED, TEST_SKIPPED, TEST_WEAKENED};
use crate::finding::Finding;
use crate::python::{Decl, Module};

#[derive(Default)]
struct Count {
    tests: u32,
    checks: u32,
    skips: u32,
    file: String,
    line: u32,
}

fn marked(decl: &Decl) -> u32 {
    let marks = decl.marks.iter().filter(|mark| {
        let last = mark.name.rsplit('.').next().unwrap_or("");
        matches!(last, "skip" | "skipif" | "skipIf" | "xfail" | "expectedFailure")
    });
    u32::try_from(marks.count()).unwrap_or(0)
}

fn skips(decl: &Decl) -> u32 {
    decl.skips + marked(decl)
}

fn add(out: &mut BTreeMap<String, Count>, path: &str, module: &Module) {
    for decl in module.decls.iter().filter(|d| !d.class && d.short().starts_with("test_")) {
        let count = out.entry(decl.name.clone()).or_default();
        count.tests += 1;
        count.checks += decl.checks;
        // A mark on a class skips each test in it. Its `skips` would count the
        // calls inside its methods a second time, so only the marks count.
        let around = module.decls.iter().filter(|class| {
            class.class && decl.name.strip_prefix(&class.name).is_some_and(|r| r.starts_with('.'))
        });
        count.skips += skips(decl) + around.map(marked).sum::<u32>();
        count.file = path.to_owned();
        count.line = decl.line;
    }
}

/// `files`: the changed test files, with an empty side for a deleted one.
pub fn check(files: &[&Python], out: &mut Vec<Finding>) {
    let (mut before, mut after) = (BTreeMap::new(), BTreeMap::new());
    for file in files {
        add(&mut before, &file.path, &file.before);
        add(&mut after, &file.path, &file.after);
        if file.after.module_skips > file.before.module_skips {
            let text = "a whole test file is now skipped";
            out.push(Finding::new(TEST_SKIPPED, &file.path, 0, text));
        }
    }
    for (name, old) in &before {
        let now = after.get(name);
        if now.is_none_or(|now| now.tests < old.tests) {
            let file = now.map_or(&old.file, |now| &now.file);
            out.push(Finding::new(TEST_DELETED, file, 0, format!("{name} is gone")));
        } else if let Some(now) = now
            && now.checks < old.checks
        {
            let text = format!("{name} checks {} things, it checked {}", now.checks, old.checks);
            out.push(Finding::new(TEST_WEAKENED, &now.file, now.line, text));
        }
    }
    for (name, now) in &after {
        if now.skips > before.get(name).map_or(0, |old| old.skips) {
            let text = format!("{name} is skipped or expected to fail");
            out.push(Finding::new(TEST_SKIPPED, &now.file, now.line, text));
        }
    }
}
