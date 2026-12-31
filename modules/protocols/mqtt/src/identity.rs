//! The client id: the same after a restart, so the broker's session and what it
//! holds is found again, and another one for each process, because a broker
//! disconnects the older of two with one id.
//!
//! The engine gives a worker no number, so each process takes the first free
//! slot of a lock file and holds it as long as it lives.

use std::fs::{File, TryLockError};
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use v2_brokers::{fingerprint, unique_name};

/// More than the list of any app. The temp folder is open to others, so what is
/// read from it has an end.
const MOST_LIST: u64 = 1024 * 1024;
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

fn lock_path(base: &str, slot: usize) -> PathBuf {
    let mut name = fingerprint(&[base]);
    name.truncate(16);
    std::env::temp_dir().join(format!("vector2-mqtt-{name}-{slot}.lock"))
}

fn lock(base: &str, slot: usize) -> Option<File> {
    let path = lock_path(base, slot);
    // A new file, else the one that is there: neither makes a file behind a link.
    let file = File::options().create_new(true).read(true).write(true).open(&path);
    let file = file.or_else(|_| File::options().read(true).write(true).open(&path)).ok()?;
    if !plain(&path, &file) {
        return None;
    }
    match file.try_lock() {
        Ok(()) => Some(file),
        Err(TryLockError::WouldBlock | TryLockError::Error(_)) => None,
    }
}

/// Whether the name is the file itself, and ours. The temp folder is open to every
/// user of the computer: a link under the name would have this process write
/// elsewhere, and a file of another user would say what to unsubscribe.
#[cfg(unix)]
fn plain(path: &Path, file: &File) -> bool {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let (Ok(named), Ok(opened)) = (std::fs::symlink_metadata(path), file.metadata()) else { return false };
    let me = rustix::process::geteuid().as_raw();
    named.is_file()
        && named.nlink() == 1
        && (named.dev(), named.ino()) == (opened.dev(), opened.ino())
        && opened.uid() == me
        // An earlier version left it open to others.
        && (opened.mode() & 0o077 == 0 || file.set_permissions(std::fs::Permissions::from_mode(0o600)).is_ok())
}

/// The temp folder of Windows is the user's own.
#[cfg(not(unix))]
fn plain(_path: &Path, _file: &File) -> bool {
    true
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
        if file.rewind().is_err() || file.take(MOST_LIST).read_to_string(&mut text).is_err() {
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

#[cfg(all(test, unix))]
mod tests {
    use super::{MOST_LIST, client_id, lock, lock_path, remember, subscribed};

    /// Run as root, the one who can give a file away; else it says nothing.
    #[test]
    fn a_file_of_another_user_under_the_name_is_not_taken() {
        use std::os::unix::fs::PermissionsExt;
        let base = format!("v2-test-owner-{}", std::process::id());
        let path = lock_path(&base, 0);
        std::fs::write(&path, "a/b").expect("written");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666)).expect("open to all");
        if std::os::unix::fs::chown(&path, Some(65_534), None).is_ok() {
            let taken = lock(&base, 0).is_some();
            std::fs::remove_file(&path).expect("removed");
            assert!(!taken, "a file of another user");
            std::fs::write(&path, "a/b").expect("written");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o664)).expect("set");
        }
        // Our own file of an earlier version is taken and closed to others.
        assert!(lock(&base, 0).is_some());
        let mode = std::fs::metadata(&path).expect("there").permissions().mode();
        std::fs::remove_file(&path).expect("removed");
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn a_huge_list_in_the_file_of_a_slot_is_read_only_to_its_bound() {
        client_id("v2-test-huge");
        assert!(remember(&vec!["a/b".to_owned(); 600_000]));
        let read: usize = subscribed().iter().map(|line| line.len() + 1).sum();
        assert!(read > 0 && read as u64 <= MOST_LIST + 1, "{read}");
        assert!(remember(&[]));
    }

    #[test]
    fn a_link_under_the_name_of_a_lock_file_is_not_followed() {
        let base = format!("v2-test-{}", std::process::id());
        let path = lock_path(&base, 0);
        let other = std::env::temp_dir().join(format!("{base}-other"));
        std::fs::write(&other, "keep").expect("written");
        std::os::unix::fs::symlink(&other, &path).expect("linked");
        let taken = lock(&base, 0).is_some();
        std::fs::remove_file(&path).expect("removed");
        std::fs::remove_file(&other).expect("removed");
        assert!(!taken);
        // A link to a name that is not there must not make that file.
        std::os::unix::fs::symlink(&other, &path).expect("linked");
        let taken = lock(&base, 0).is_some();
        std::fs::remove_file(&path).expect("removed");
        let made = std::fs::remove_file(&other).is_ok();
        assert!(!taken && !made);
        assert!(lock(&base, 0).is_some(), "a plain file is taken");
        std::fs::remove_file(&path).expect("removed");
    }
}
