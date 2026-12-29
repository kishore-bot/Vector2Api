//! The client id: the same after a restart, so the broker's session and what it
//! holds is found again, and another one for each process, because a broker
//! disconnects the older of two with one id.
//!
//! The engine gives a worker no number, so each process takes the first free
//! slot of a lock file and holds it as long as it lives.

use std::fs::{File, TryLockError};
use std::io::{Read, Seek, Write};
use std::sync::OnceLock;

use v2_brokers::{fingerprint, unique_name};

/// Processes of one app on one machine that get a stable id.
const SLOTS: usize = 64;

static CLAIMED: OnceLock<(String, Option<File>)> = OnceLock::new();

/// Without `client_id`: from the machine and the app folder, so two apps of one
/// machine, or one app on two machines, have two.
pub(crate) fn default_base(folder: &str) -> String {
    let machine = std::fs::read_to_string("/etc/hostname")
        .ok()
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .or_else(|| std::env::var("HOSTNAME").ok())
        .unwrap_or_default();
    let mut id = fingerprint(&[machine.trim(), folder]);
    id.truncate(12);
    format!("v2-{id}")
}

fn lock(base: &str, slot: usize) -> Option<File> {
    let mut name = fingerprint(&[base]);
    name.truncate(16);
    let path = std::env::temp_dir().join(format!("vector2-mqtt-{name}-{slot}.lock"));
    let file = File::options().create(true).truncate(false).read(true).write(true).open(path).ok()?;
    match file.try_lock() {
        Ok(()) => Some(file),
        Err(TryLockError::WouldBlock | TryLockError::Error(_)) => None,
    }
}

/// `BASE-SLOT`, taken once for the process.
pub(crate) fn client_id(base: &str) -> &'static str {
    let claimed = CLAIMED.get_or_init(|| {
        let found = (0..SLOTS).find_map(|slot| lock(base, slot).map(|file| (format!("{base}-{slot}"), Some(file))));
        // Without a slot the id is new at each start: nothing is kept for it.
        found.unwrap_or_else(|| (unique_name(base), None))
    });
    &claimed.0
}

/// The subscriptions that the broker's session of this id may still hold, from
/// the file of the slot.
pub(crate) fn subscribed() -> Vec<String> {
    let mut text = String::new();
    if let Some((_, Some(file))) = CLAIMED.get() {
        let mut file: &File = file;
        // A file that cannot be read only means that nothing is removed.
        if file.rewind().is_err() || file.read_to_string(&mut text).is_err() {
            text.clear();
        }
    }
    text.lines().map(str::to_owned).collect()
}

/// Replaces the list. `false`: it could not be written.
pub(crate) fn remember(filters: &[String]) -> bool {
    let Some((_, Some(file))) = CLAIMED.get() else { return true };
    let mut file: &File = file;
    let text = filters.join("\n");
    file.set_len(0).and_then(|()| file.rewind()).and_then(|()| file.write_all(text.as_bytes())).is_ok()
}
