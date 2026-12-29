//! Which process is sampled. Only one of this user.

use std::fs::{self, File};
use std::io::Read;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const MOST_FILES: usize = 128;
/// As in `pulse`: an older file is of a worker that is gone.
const STALE_MS: u64 = 5_000;
const MOST_BYTES: u64 = 1 << 20;

#[derive(serde::Deserialize)]
struct Written {
    written_ms: u64,
}

pub(crate) fn fresh(text: &[u8], now_ms: u64) -> bool {
    serde_json::from_slice::<Written>(text).is_ok_and(|one| one.written_ms.saturating_add(STALE_MS) >= now_ms)
}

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
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(u64::MAX));
    let mut found: Vec<u32> = entries
        .flatten()
        .take(MOST_FILES)
        .filter(|entry| {
            let mut bytes = Vec::new();
            File::open(entry.path()).is_ok_and(|file| file.take(MOST_BYTES).read_to_end(&mut bytes).is_ok())
                && fresh(&bytes, now)
        })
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
