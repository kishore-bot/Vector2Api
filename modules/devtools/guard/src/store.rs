//! Writes the private state: grants and the task. A grant names one digest of
//! one change, lasts ten minutes and works once.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use v2_devtools_core::state;
use v2_devtools_core::task::{self, Task};

const GRANTS: &str = "grants.json";
pub const SECONDS: u64 = 10 * 60;
const MOST: usize = 16;

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Grants {
    grants: Vec<Grant>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    digest: String,
    expires: u64,
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs())
}

/// Makes the folder private and keeps a lock on it while the file lives.
fn lock(folder: &Path) -> io::Result<File> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(folder)?;
    let file = private().create(true).truncate(false).open(folder.join("lock"))?;
    file.lock()?;
    Ok(file)
}

fn private() -> fs::OpenOptions {
    let mut options = fs::OpenOptions::new();
    options.write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
}

/// The whole file or nothing.
fn replace(folder: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let temporary = folder.join(format!(".{name}.{}.tmp", std::process::id()));
    let _ = fs::remove_file(&temporary);
    let mut file = private().create_new(true).open(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(&temporary, folder.join(name))
}

fn grants(folder: &Path, now: u64) -> io::Result<Grants> {
    let Some(bytes) = state::read(folder, GRANTS)? else {
        return Ok(Grants::default());
    };
    let mut found: Grants = serde_json::from_slice(&bytes).map_err(|_| {
        io::Error::other(format!("{} is damaged. Remove it and grant again", folder.join(GRANTS).display()))
    })?;
    // A time far ahead was not written by `add`.
    found.grants.retain(|one| one.expires > now && one.expires <= now + SECONDS);
    Ok(found)
}

fn save(folder: &Path, grants: &Grants) -> io::Result<()> {
    replace(folder, GRANTS, &serde_json::to_vec(grants)?)
}

/// Only `vector2 guard grant` calls this, after a person has confirmed.
pub fn add(folder: &Path, digest: &str, now: u64) -> io::Result<()> {
    let _lock = lock(folder)?;
    let mut all = grants(folder, now)?;
    all.grants.retain(|one| one.digest != digest);
    all.grants.push(Grant { digest: digest.to_owned(), expires: now + SECONDS });
    let extra = all.grants.len().saturating_sub(MOST);
    all.grants.drain(..extra);
    save(folder, &all)
}

/// Uses the grant of this change up. False when there is none.
pub fn spend(folder: &Path, digest: &str, now: u64) -> io::Result<bool> {
    let _lock = lock(folder)?;
    let mut all = grants(folder, now)?;
    let before = all.grants.len();
    all.grants.retain(|one| one.digest != digest);
    if all.grants.len() == before {
        return Ok(false);
    }
    save(folder, &all)?;
    Ok(true)
}

pub fn start(folder: &Path, task: &Task) -> io::Result<()> {
    let _lock = lock(folder)?;
    if task::current(folder)?.is_some() {
        return Err(io::Error::other("a task is running. End it first: vector2 task end"));
    }
    replace(folder, task::FILE, &serde_json::to_vec(task)?)
}

/// Removes the task, also a damaged one.
pub fn end(folder: &Path) -> io::Result<()> {
    let _lock = lock(folder)?;
    fs::remove_file(folder.join(task::FILE)).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => io::Error::other("no task is running"),
        _ => error,
    })
}
