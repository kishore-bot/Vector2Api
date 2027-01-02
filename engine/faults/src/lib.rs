//! `.vector/faults/`: which failures an app had, how often and when. It stays on
//! this computer. No message, no value and no name of the app is in it, only the
//! kind of the error and places in the files of the engine; `vector2 report`
//! shows it to the developer.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use v2_config::private::{private_folder, replace};

/// Kinds that are kept; the one that was seen longest ago goes.
const MOST: usize = 64;
/// Places of one failure, the deepest ones.
pub const PLACES: usize = 12;
/// A failure that comes all the time is written at most once in this time.
const PAUSE: Duration = Duration::from_secs(1);

/// Whose code raised it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Whose {
    Engine,
    Module,
    App,
    Library,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Fault {
    /// Such as `ValueError`; an error class of the app is only `an error of the app`.
    pub kind: String,
    pub whose: Whose,
    /// `vector2/jobs/run.py:41 start`, or `app`, or `library`.
    pub places: Vec<String>,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    #[serde(flatten)]
    pub fault: Fault,
    pub count: u64,
    /// Seconds since 1970.
    pub first: u64,
    pub last: u64,
}

static FOLDER: OnceLock<PathBuf> = OnceLock::new();
type Waiting = HashMap<Fault, (u64, Option<Instant>)>;
static WAITING: OnceLock<Mutex<Waiting>> = OnceLock::new();

/// The app that is served by this process. Before it nothing is kept.
pub fn serve(app: &Path) {
    let _ = FOLDER.set(app.to_owned());
}

/// Keeps one failure. It never waits for the disk and never fails.
pub fn note(fault: Fault) {
    let Some(folder) = FOLDER.get() else {
        return;
    };
    let Some(count) = due(&fault, Instant::now()) else {
        return;
    };
    // A folder that cannot be written, as in a container, keeps nothing.
    let _ = std::thread::Builder::new()
        .name("v2-faults".into())
        .spawn(move || keep(folder, fault, count, now()));
}

/// How many are to be written now. None: they wait.
fn due(fault: &Fault, now: Instant) -> Option<u64> {
    let mut waiting = WAITING.get_or_init(Mutex::default).lock().unwrap_or_else(PoisonError::into_inner);
    if waiting.len() >= MOST && !waiting.contains_key(fault) {
        return None;
    }
    let (count, written) = waiting.entry(fault.clone()).or_default();
    *count += 1;
    if written.is_some_and(|at| now.duration_since(at) < PAUSE) {
        return None;
    }
    *written = Some(now);
    Some(std::mem::take(count))
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

fn keep(app: &Path, fault: Fault, count: u64, now: u64) -> io::Result<()> {
    let folder = private_folder(app, "faults")?;
    // The workers of an app write one after the other.
    let lock = OpenOptions::new().create(true).truncate(false).write(true).open(folder.join("lock"))?;
    lock.lock()?;
    let mut all = read(app);
    match all.iter_mut().find(|one| one.fault == fault) {
        Some(one) => {
            one.count = one.count.saturating_add(count);
            one.last = now;
        }
        None => all.push(Seen { fault, count, first: now, last: now }),
    }
    all.sort_by_key(|one| std::cmp::Reverse(one.last));
    all.truncate(MOST);
    replace(&folder.join("faults.json"), &serde_json::to_string(&all)?, 0o600)
}

/// What is kept, the newest first. Nothing when there is none.
#[must_use]
pub fn read(app: &Path) -> Vec<Seen> {
    let path = app.join(".vector").join("faults").join("faults.json");
    fs::read_to_string(path).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

/// Forgets all, after a report.
///
/// # Errors
/// The file cannot be removed.
pub fn clear(app: &Path) -> io::Result<()> {
    match fs::remove_file(app.join(".vector").join("faults").join("faults.json")) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// An error line of a module as a kind: its words up to the first value.
#[must_use]
pub fn kind_of_line(line: &str) -> String {
    // `NAME: what happened`: the name of the module stays in front.
    let named = line.split_once(": ").filter(|(name, _)| {
        !name.is_empty() && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    });
    if let Some((name, rest)) = named {
        return format!("{name}: {}", words_of(rest));
    }
    words_of(line)
}

fn words_of(line: &str) -> String {
    let words = line.split([':', '\'', '"', '`', '(', '/', ',']).next().unwrap_or_default();
    let words: Vec<&str> = words
        .split_whitespace()
        .take_while(|word| word.chars().all(|c| c.is_ascii_lowercase() || c == '-'))
        .take(10)
        .collect();
    match words.is_empty() {
        true => "an error line".to_owned(),
        false => words.join(" "),
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{Fault, MOST, Whose, clear, due, keep, kind_of_line, read};

    fn fault(kind: &str) -> Fault {
        Fault { kind: kind.into(), whose: Whose::Engine, places: vec!["vector2/x.py:1 a".into()], version: "2".into() }
    }

    #[test]
    fn the_same_failure_is_one_line_with_a_count() {
        let app = tempfile::tempdir().unwrap();
        for (at, kind) in [(1, "A"), (2, "B"), (3, "A")] {
            keep(app.path(), fault(kind), 2, at).unwrap();
        }
        let all = read(app.path());
        assert_eq!(all.iter().map(|one| (one.fault.kind.as_str(), one.count, one.first, one.last)).collect::<Vec<_>>(), [("A", 4, 1, 3), ("B", 2, 2, 2)]);
        for number in 0..MOST as u64 + 5 {
            keep(app.path(), fault(&number.to_string()), 1, 10 + number).unwrap();
        }
        assert_eq!(read(app.path()).len(), MOST);
        clear(app.path()).unwrap();
        clear(app.path()).unwrap();
        assert!(read(app.path()).is_empty());
    }

    #[test]
    fn a_storm_is_written_once_in_a_second_and_loses_no_count() {
        let (one, start) = (fault("storm"), Instant::now());
        assert_eq!(due(&one, start), Some(1));
        assert!((0..500).all(|_| due(&one, start).is_none()));
        assert_eq!(due(&one, start + Duration::from_secs(2)), Some(501));
    }

    #[test]
    fn a_line_keeps_no_value() {
        assert_eq!(kind_of_line("module call failed: no user ann@example.com"), "module call failed");
        assert_eq!(kind_of_line("the body flow of Orders failed"), "the body flow of");
        assert_eq!(kind_of_line("/orders/7 failed"), "an error line");
        assert_eq!(kind_of_line("mail: no connection to 10.0.0.1: refused"), "mail: no connection to");
        assert_eq!(kind_of_line("jobs: ann@example.com failed"), "jobs: an error line");
    }
}
