//! Which process is sampled. Only one of this user.

use std::fs;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::Path;

const MOST_FILES: usize = 128;

/// The process of `worker-PID.json`, as the module `pulse` names its files.
pub(crate) fn pid_of(name: &str) -> Option<u32> {
    name.strip_prefix("worker-")?.strip_suffix(".json")?.parse().ok()
}

#[cfg(unix)]
fn mine(pid: u32) -> bool {
    let own = rustix::process::geteuid().as_raw();
    fs::metadata(format!("/proc/{pid}")).is_ok_and(|found| found.uid() == own)
}

/// The sampler asks Windows for the process and is refused for one of another user.
#[cfg(not(unix))]
fn mine(_: u32) -> bool {
    true
}

/// The workers that run now, from the files of `pulse`.
fn workers(app: &Path) -> Vec<u32> {
    let vector = app.join(".vector");
    let folder = vector.join("pulse");
    if crate::private::owned(&vector)
        .and_then(|()| crate::private::owned(&folder))
        .is_err()
    {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut found: Vec<u32> = entries
        .flatten()
        .take(MOST_FILES)
        .filter_map(|entry| entry.file_name().to_str().and_then(pid_of))
        .filter(|pid| mine(*pid))
        .collect();
    found.sort_unstable();
    found
}

/// The process to sample, or what to give instead.
pub(crate) fn pick(asked: Option<u32>, found: &[u32]) -> Result<u32, String> {
    match (asked, found) {
        (Some(pid), _) => Ok(pid),
        (None, [one]) => Ok(*one),
        (None, []) => Err(
            "no running worker found here. Give --pid PID, or run this in the folder of \
                           an app that runs with [pulse] enabled = true and the module pulse."
                .to_owned(),
        ),
        (None, many) => {
            let list: Vec<String> = many.iter().map(u32::to_string).collect();
            Err(format!(
                "{} workers run here. Choose one: --pid {}",
                many.len(),
                list.join(" or ")
            ))
        }
    }
}

pub(crate) fn find(app: &Path, asked: Option<u32>) -> Result<u32, String> {
    let pid = match asked {
        Some(pid) => pid,
        None => pick(None, &workers(app))?,
    };
    match mine(pid) {
        true => Ok(pid),
        false => Err(format!(
            "{pid} is no running process of this user. Run this as the user who runs the app."
        )),
    }
}
