//! The decisions of `vector2 dev`, apart from every process: what is hot, when a
//! template may be used, what a service of a split app can leave alone, and the
//! line that tells what happened.

use std::collections::{BTreeSet, HashSet};
use std::time::{Duration, SystemTime};

use crate::report::Record;
use crate::watch::{Batch, Change, How};

/// An older time of writing is not the moment of the save: `git` and `cp -p`
/// keep old times.
const RECENT: Duration = Duration::from_secs(10);

/// Adds a batch to the changes that no serving version has seen yet.
pub fn merge(pending: &mut Option<Batch>, batch: Batch) {
    let Some(waiting) = pending else {
        *pending = Some(batch);
        return;
    };
    for mut change in batch.changes {
        if let Some(at) = waiting.changes.iter().position(|one| one.name == change.name) {
            // A new file stays new until a version has seen it.
            if waiting.changes[at].how == How::Added && change.how == How::Modified {
                change.how = How::Added;
            }
            waiting.changes.remove(at);
        }
        waiting.changes.push(change);
    }
    // The time of the newest save counts.
    waiting.noticed = batch.noticed;
}

/// The feature that a file belongs to: `orders` of `features/orders/api.py`.
pub fn feature_of(path: &str) -> Option<&str> {
    let mut parts = path.split('/');
    while let Some(part) = parts.next() {
        if part == "features" {
            let name = parts.next()?;
            return parts.next().map(|_| name);
        }
    }
    None
}

/// The files that the next template must not import: the changed ones, and the
/// rest of their features, which are likely edited next.
pub fn hot(changes: &[Change], record: &Record) -> Vec<String> {
    let changed: Vec<&str> = changes
        .iter()
        .map(|one| one.name.as_str())
        .filter(|name| name.ends_with(".py"))
        .collect();
    let features: HashSet<&str> = changed.iter().filter_map(|name| feature_of(name)).collect();
    let same = record.files.iter().map(|one| one.path.as_str()).filter(|path| {
        feature_of(path).is_some_and(|feature| features.contains(feature))
    });
    let all: BTreeSet<&str> = changed.iter().copied().chain(same).collect();
    all.into_iter().map(String::from).collect()
}

/// Whether a template that holds these files can give a version for the changes.
/// A new or a gone file can change what an import finds, and a `.toml` can
/// change what was read, so then only a template without files of the app can.
#[cfg_attr(not(target_os = "linux"), expect(dead_code, reason = "a template needs fork"))]
pub fn still_good(changes: &[Change], held: &HashSet<String>) -> bool {
    changes.iter().all(|one| {
        one.how == How::Modified && one.name.ends_with(".py") && !held.contains(&one.name)
    })
}

/// A new file of the app that hides a library with the same name, so a process
/// that has that library cannot be used.
#[cfg_attr(not(target_os = "linux"), expect(dead_code, reason = "a template needs fork"))]
pub fn shadows<'a>(changes: &'a [Change], libraries: &HashSet<String>) -> Option<&'a str> {
    changes.iter().filter(|one| one.how == How::Added).find_map(|one| {
        let top = one.name.split('/').next()?;
        let top = top.strip_suffix(".py").unwrap_or(top);
        libraries.contains(top).then_some(one.name.as_str())
    })
}

/// Whether a service of a split app can go on as it is. `reach`: the files that
/// its features and `core/` import, directly or over others.
pub fn can_leave(changes: &[Change], features: &[String], reach: &HashSet<String>) -> bool {
    !reach.is_empty()
        && changes.iter().all(|one| {
            one.how == How::Modified
                && one.name.ends_with(".py")
                && !reach.contains(&one.name)
                && feature_of(&one.name)
                    .is_some_and(|feature| !features.iter().any(|own| own == feature))
        })
}

/// The time since the save, or since the watcher heard of it.
pub fn took(batch: &Batch, now: SystemTime) -> Duration {
    let written = batch
        .changes
        .iter()
        .filter_map(|one| one.written)
        .filter_map(|at| now.duration_since(at).ok())
        .min();
    match written {
        Some(since) if since < RECENT => since.max(batch.noticed.elapsed()),
        _ => batch.noticed.elapsed(),
    }
}

/// The features, or else the files, that changed.
fn what(changes: &[Change]) -> String {
    let names: BTreeSet<&str> = changes
        .iter()
        .map(|one| feature_of(&one.name).unwrap_or(&one.name))
        .collect();
    let mut names: Vec<&str> = names.into_iter().collect();
    if names.len() > 3 {
        names.truncate(3);
        names.push("..");
    }
    names.join(", ")
}

/// `reloaded orders (3 files) in 84 ms`
pub fn reloaded(changes: &[Change], files: usize, took: Duration) -> String {
    let noun = if files == 1 { "file" } else { "files" };
    format!(
        "reloaded {} ({files} {noun}) in {} ms",
        what(changes),
        took.as_millis()
    )
}

/// `restarted in 610 ms: vector.toml changed`
pub fn restarted(why: &str, took: Duration) -> String {
    format!("restarted in {} ms: {why}", took.as_millis())
}

/// The settings file among the changes, which always means a restart.
pub fn settings_change(changes: &[Change]) -> Option<String> {
    let found = changes.iter().find(|one| one.name.ends_with(".toml"))?;
    Some(format!("{} changed", found.name))
}

#[cfg(test)]
mod tests;
