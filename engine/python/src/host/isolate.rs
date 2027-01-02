//! What a run of the test client has of its own, so a test never reads or writes
//! what the app stored: a temporary folder for `local` storage and a key prefix
//! on the server of `[cache]`. At the end of the run both are removed, and
//! nothing that the run did not make.

use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use pyo3::PyResult;
use ring::rand::{SecureRandom, SystemRandom};
use v2_loader::{Section, Value};
use v2_valkey::{Settings, redis};

use crate::errors::StartupError;

/// The module whose files lie below the folder of the app.
const LOCAL: &str = "local";
/// The longest wait for the server while the keys of a run are removed.
const SERVER: Duration = Duration::from_secs(2);
/// The most blocks of a scan: a server with more keys keeps what is left.
const BLOCKS: usize = 10_000;

struct Run {
    mark: String,
    folder: Option<PathBuf>,
    /// The servers that were given the prefix of the run.
    servers: Vec<Settings>,
}

static RUN: Mutex<Option<Run>> = Mutex::new(None);

fn run() -> MutexGuard<'static, Option<Run>> {
    RUN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A new run starts.
pub(super) fn begin() {
    let mut random = [0u8; 8];
    // Without random bytes the time has to do: the mark only has to be new.
    if SystemRandom::new().fill(&mut random).is_err() {
        let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        random = since.map_or(0, |past| past.as_nanos() as u64).to_be_bytes();
    }
    let mark = random.iter().map(|byte| format!("{byte:02x}")).collect();
    *run() = Some(Run { mark, folder: None, servers: Vec::new() });
}

/// Gives the server of `[cache]` the prefix of the run, when a test runs.
pub(super) fn apart(settings: &mut Settings) {
    if let Some(run) = run().as_mut() {
        // A prefix is at most 64 characters, all of them plain.
        let start: String = settings.prefix.chars().take(40).collect();
        settings.prefix = format!("{start}-test-{}", run.mark);
        run.servers.push(settings.clone());
    }
}

/// The settings of the modules, with the folder of `local` storage in a folder of
/// the run. Made when the first module of a run opens.
pub(super) fn sections(given: &[(String, Section)]) -> PyResult<Vec<(String, Section)>> {
    let mut sections = given.to_vec();
    let mut run = run();
    let Some(run) = run.as_mut() else {
        return Ok(sections);
    };
    for (_, section) in sections.iter_mut().filter(|(name, _)| name == LOCAL) {
        let folder = match &run.folder {
            Some(folder) => folder.clone(),
            None => {
                let folder = std::env::temp_dir().join(format!("v2-test-files-{}", run.mark));
                // Fails when it is there: only a folder that this run made is removed.
                #[cfg_attr(not(unix), allow(unused_mut))]
                let mut private = fs::DirBuilder::new();
                #[cfg(unix)]
                std::os::unix::fs::DirBuilderExt::mode(&mut private, 0o700);
                private
                    .create(&folder)
                    .map_err(|error| StartupError::new_err(format!("no folder for the files of the test: {error}")))?;
                run.folder.insert(folder).clone()
            }
        };
        section.set("folder", Value::Text(folder.display().to_string()));
    }
    Ok(sections)
}

fn warn(text: &str) {
    v2_loader::write_log(v2_abi::level::WARN, text);
}

/// The run ends: its folder and its keys are removed.
pub(super) fn end() {
    let Some(ended) = run().take() else { return };
    if let Some(folder) = &ended.folder
        && let Err(error) = fs::remove_dir_all(folder)
    {
        warn(&format!("the folder of the test files could not be removed: {error}"));
    }
    let mut done = Vec::new();
    for server in &ended.servers {
        // The same server is given to several parts of one app.
        if done.contains(&&server.prefix) {
            continue;
        }
        done.push(&server.prefix);
        if remove_keys(server).is_none() {
            warn(&format!("the keys of the test with the prefix {} could not be removed", server.prefix));
        }
    }
}

fn remove_keys(server: &Settings) -> Option<()> {
    let mut link = server.client().ok()?.get_connection_with_timeout(SERVER).ok()?;
    link.set_read_timeout(Some(SERVER)).ok()?;
    link.set_write_timeout(Some(SERVER)).ok()?;
    // A prefix has no character that a pattern reads.
    let pattern = format!("{}:*", server.prefix);
    let mut cursor = 0u64;
    for _ in 0..BLOCKS {
        let mut scan = redis::cmd("SCAN");
        scan.arg(cursor).arg("MATCH").arg(&pattern).arg("COUNT").arg(1000);
        let (next, keys): (u64, Vec<String>) = scan.query(&mut link).ok()?;
        if !keys.is_empty() {
            redis::cmd("DEL").arg(keys).query::<()>(&mut link).ok()?;
        }
        if next == 0 {
            return Some(());
        }
        cursor = next;
    }
    None
}
