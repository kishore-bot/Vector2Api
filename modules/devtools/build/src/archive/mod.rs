//! Writes the package as one file. The same content gives the same bytes: the order,
//! the owners, the rights and the times are fixed.

mod tar;
mod zip;

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::platform::Platform;
use crate::stage::{Stage, files_below};

/// 1 January 2020, and the seconds of the five years after it.
const FIRST_TIME: u64 = 1_577_836_800;
const TIMES: u64 = 5 * 365 * 86_400;
/// What one entry of a plain zip can hold.
const MOST_BYTES: u64 = u32::MAX as u64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    File { from: PathBuf, size: u64, sha256: String, program: bool },
    Link(String),
    Folder,
}

/// Everything in the package, by its path with `/`.
pub type Content = BTreeMap<String, Entry>;

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The SHA-256 of a file, its size and its first bytes.
fn read(path: &Path) -> Result<(String, u64, [u8; 4]), String> {
    let failed = |error| format!("cannot read {}: {error}", path.display());
    let mut file = File::open(path).map_err(failed)?;
    let (mut hash, mut size, mut first) = (Sha256::new(), 0u64, [0; 4]);
    let mut buffer = vec![0; 1 << 16];
    loop {
        let count = file.read(&mut buffer).map_err(failed)?;
        if count == 0 {
            return Ok((hex(&hash.finalize()), size, first));
        }
        if size == 0 {
            let most = count.min(4);
            first[..most].copy_from_slice(&buffer[..most]);
        }
        hash.update(&buffer[..count]);
        size += count as u64;
    }
}

/// The SHA-256 of a file.
///
/// # Errors
/// It cannot be read.
pub fn sha256(path: &Path) -> Result<String, String> {
    Ok(read(path)?.0)
}

/// What lies in the stage now.
///
/// # Errors
/// A file cannot be read, or is too long.
pub fn content(stage: &Stage) -> Result<Content, String> {
    let mut found = Content::new();
    for (rel, from) in files_below(&stage.root)? {
        let (sha256, size, first) = read(&from)?;
        if size > MOST_BYTES {
            return Err(format!("{rel} is longer than 4 GB. Keep it outside of the package"));
        }
        // By what the file is, because Windows knows no such right.
        let program = first == *b"\x7fELF" || first.starts_with(b"#!") && ["bin/", "python/bin/", "app/"].iter().any(|at| rel.starts_with(at));
        found.insert(rel, Entry::File { from, size, sha256, program });
    }
    found.extend(stage.links.iter().map(|(rel, target)| (rel.clone(), Entry::Link(target.clone()))));
    found.extend(stage.empty.iter().map(|rel| (rel.clone(), Entry::Folder)));
    Ok(found)
}

/// One time for all files, made from what is in them. The module `static` tells a
/// browser by time and size whether a file changed, so two packages must not share a
/// time; and a `.br` beside a file must not look older than it.
pub fn time_of(content: &Content) -> u64 {
    let mut hash = Sha256::new();
    for (rel, entry) in content {
        hash.update(rel.as_bytes());
        match entry {
            Entry::File { sha256, .. } => hash.update(sha256.as_bytes()),
            Entry::Link(target) => hash.update(target.as_bytes()),
            Entry::Folder => {}
        }
        hash.update([0]);
    }
    let digest = hash.finalize();
    let number = digest.iter().take(8).fold(0u64, |sum, byte| sum << 8 | u64::from(*byte));
    // A zip counts in steps of two seconds.
    FIRST_TIME + (number % TIMES) / 2 * 2
}

/// Writes `content` below the folder `top` into the file `to`.
///
/// # Errors
/// A file changed since it was read, or `to` cannot be written.
pub fn write(content: &Content, top: &str, to: &Path, platform: Platform, small: bool) -> Result<(), String> {
    let time = time_of(content);
    let file = File::create(to).map_err(|error| format!("cannot write {}: {error}", to.display()))?;
    let out = BufWriter::with_capacity(1 << 20, file);
    let level = if small { 9 } else { 3 };
    let mut out = match platform {
        Platform::Linux => tar::write(content, top, time, level, out)?,
        Platform::Windows => zip::write(content, top, time, level, out)?,
    };
    out.flush().and_then(|()| out.get_ref().sync_all()).map_err(|error| format!("cannot write {}: {error}", to.display()))
}

/// Copies the file of an entry and proves that it is still the one that was read.
fn copy(from: &Path, sha256: &str, to: &mut impl Write) -> Result<(), String> {
    let failed = |error| format!("cannot pack {}: {error}", from.display());
    let mut file = BufReader::with_capacity(1 << 16, File::open(from).map_err(failed)?);
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 1 << 16];
    loop {
        let count = file.read(&mut buffer).map_err(failed)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
        to.write_all(&buffer[..count]).map_err(failed)?;
    }
    match hex(&hash.finalize()) == sha256 {
        true => Ok(()),
        false => Err(format!("{} changed while it was packed. Run vector2 build again", from.display())),
    }
}

/// The size of a file on the disk.
pub fn size(path: &Path) -> u64 {
    fs::metadata(path).map_or(0, |about| about.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stage(folder: &Path, text: &str) -> Stage {
        let mut stage = Stage::new(folder.join("stage")).unwrap();
        stage.write("app/app.py", text.as_bytes()).unwrap();
        stage.write("bin/shop", b"#!/bin/sh\n").unwrap();
        stage.write(&format!("app/{}/{}.txt", "long".repeat(30), "name".repeat(20)), b"x").unwrap();
        stage.write("app/gr\u{fc}n.txt", b"x").unwrap();
        stage.links.insert("python/bin/python3".into(), "python3.15".into());
        stage.empty.insert("app/.vector/files".into());
        stage
    }

    #[test]
    fn the_same_content_gives_the_same_bytes_at_any_time_and_place() {
        for platform in [Platform::Linux, Platform::Windows] {
            let mut made = Vec::new();
            for (round, text) in ["x = 1", "x = 1", "x = 2"].into_iter().enumerate() {
                let folder = tempfile::tempdir().unwrap();
                let mut stage = stage(folder.path(), text);
                if platform == Platform::Windows {
                    stage.links.clear();
                }
                let old = std::time::SystemTime::now() - std::time::Duration::from_secs(round as u64 * 5000);
                File::options().append(true).open(stage.at("app/app.py")).unwrap().set_modified(old).unwrap();
                let to = folder.path().join("out");
                write(&content(&stage).unwrap(), "shop-1", &to, platform, true).unwrap();
                made.push(fs::read(&to).unwrap());
            }
            assert!(made[0] == made[1], "{platform:?}");
            assert!(made[0] != made[2], "{platform:?}");
        }
    }

    #[test]
    fn a_changed_file_has_another_time_also_with_the_same_size() {
        let folder = tempfile::tempdir().unwrap();
        let first = time_of(&content(&stage(folder.path(), "x = 1")).unwrap());
        let second = time_of(&content(&stage(folder.path(), "x = 2")).unwrap());
        assert_ne!(first, second);
        assert!(first % 2 == 0 && (FIRST_TIME..FIRST_TIME + TIMES).contains(&first));
    }

    #[test]
    fn a_file_that_changes_while_it_is_packed_is_an_error() {
        let folder = tempfile::tempdir().unwrap();
        let stage = stage(folder.path(), "x = 1");
        let content = content(&stage).unwrap();
        stage.write("app/app.py", b"x = 9").unwrap();
        let why = write(&content, "shop-1", &folder.path().join("out"), Platform::Linux, true).unwrap_err();
        assert!(why.contains("changed while"), "{why}");
    }

    /// The reader of the system must take the file: names, rights, owners and links.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_tar_of_the_system_reads_it() {
        use std::os::unix::fs::PermissionsExt;
        let folder = tempfile::tempdir().unwrap();
        let to = folder.path().join("out.tar.gz");
        write(&content(&stage(folder.path(), "x = 1")).unwrap(), "shop-1", &to, Platform::Linux, true).unwrap();
        let done = std::process::Command::new("tar").arg("-xpzf").arg(&to).arg("-C").arg(folder.path()).output().unwrap();
        assert!(done.status.success() && done.stderr.is_empty(), "{}", String::from_utf8_lossy(&done.stderr));
        let at = folder.path().join("shop-1");
        let mode = |name: &str| fs::metadata(at.join(name)).unwrap().permissions().mode() & 0o7777;
        assert_eq!((mode("bin/shop"), mode("app/app.py"), mode("app"), mode("app/.vector/files")), (0o755, 0o644, 0o755, 0o755));
        assert_eq!(fs::read_link(at.join("python/bin/python3")).unwrap().to_str(), Some("python3.15"));
        assert!(at.join(format!("app/{}/{}.txt", "long".repeat(30), "name".repeat(20))).is_file());
        assert!(at.join("app/gr\u{fc}n.txt").is_file());
    }
}
