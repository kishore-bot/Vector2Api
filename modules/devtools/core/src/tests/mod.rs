//! Every rule with a change that must be reported and one that must not.

mod files;
mod holes;
mod holes_files;
mod moved;
mod python;
mod risks;
mod staged;

use std::path::Path;

use crate::change::{Change, FileChange, Side};
use crate::finding::Finding;
use crate::policy::Policy;
use crate::review::check;
use crate::task::Task;

pub(crate) type Sample<'a> = (&'a str, Option<&'a str>, Option<&'a str>);

pub(crate) fn found(files: &[Sample<'_>], policy: &Policy, task: Option<&Task>) -> Vec<Finding> {
    let side = |text: Option<&str>| text.map(|text| Side::of(0o100644, text.into()));
    let change = Change {
        base: String::new(),
        staged: false,
        files: files
            .iter()
            .map(|&(path, before, after)| FileChange {
                path: path.into(),
                before: side(before),
                after: side(after),
            })
            .collect(),
        hidden: Vec::new(),
    };
    check(Path::new("/nowhere"), &change, policy, task)
}

pub(crate) fn rules(files: &[Sample<'_>]) -> Vec<&'static str> {
    let mut ids: Vec<&str> =
        found(files, &Policy::default(), None).iter().map(|one| one.rule.id).collect();
    ids.sort_unstable();
    ids
}

/// One changed Python file.
pub(crate) fn py(before: &str, after: &str) -> Vec<&'static str> {
    rules(&[("features/orders/unit.py", Some(before), Some(after))])
}
