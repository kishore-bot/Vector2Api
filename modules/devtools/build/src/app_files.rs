//! The files of the app that go into the package.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::names::{self, Why};

/// A longer file is not searched for a key.
const MOST_SEARCHED: u64 = 32 << 20;

#[derive(Debug, Default)]
pub struct AppFiles {
    /// The path in the app, with `/`, and the file.
    pub files: BTreeMap<String, PathBuf>,
    /// The path in the app, and where the link points, as it is written.
    pub links: BTreeMap<String, String>,
    /// What stays out, with the reason.
    pub left: Vec<(String, Why)>,
    /// Names of `leave_out` that are not there.
    pub unknown: Vec<String>,
}

/// Reads the folder of the app. `trim`: without tests, type files and tools.
///
/// # Errors
/// A link leaves the folder, a key stands in the code, or a file cannot be read.
pub fn read(root: &Path, leave_out: &[String], trim: bool) -> Result<AppFiles, String> {
    let root = root.canonicalize().map_err(|error| format!("cannot read the folder of the app: {error}"))?;
    let mut walk = Walk { leave_out, trim, found: AppFiles::default(), links: Vec::new() };
    walk.folder(&root, "")?;
    let Walk { mut found, links, .. } = walk;
    for (rel, path) in links {
        let target = link(&root, &rel, &path, &found.files)?;
        found.links.insert(rel, target);
    }
    found.unknown = leave_out.iter().filter(|name| !root.join(name).exists()).cloned().collect();
    Ok(found)
}

struct Walk<'a> {
    leave_out: &'a [String],
    trim: bool,
    found: AppFiles,
    links: Vec<(String, PathBuf)>,
}

impl Walk<'_> {
    fn folder(&mut self, folder: &Path, above: &str) -> Result<(), String> {
        let failed = |error| format!("cannot read {}: {error}", folder.display());
        for entry in fs::read_dir(folder).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            let path = entry.path();
            let name = entry.file_name();
            let Some(name) = name.to_str().filter(|name| !name.contains(['\\', '\n', '\r'])) else {
                return Err(format!("{path:?} has a name that not every system can write. Rename it, or name its folder in [build] leave_out"));
            };
            let rel = if above.is_empty() { name.to_owned() } else { format!("{above}/{name}") };
            if self.leave_out.contains(&rel) {
                continue;
            }
            // Of the entry itself: a link is not followed.
            let kind = entry.file_type().map_err(failed)?;
            let why = match kind.is_dir() {
                true if path.join("pyvenv.cfg").is_file() => Some(Why::Own),
                true => names::folder(&rel, self.trim),
                false => names::file(&rel, self.trim).or_else(|| names::folder(&rel, self.trim).filter(|_| kind.is_symlink())),
            };
            if let Some(why) = why {
                self.found.left.push((rel, why));
            } else if kind.is_symlink() {
                self.links.push((rel, path));
            } else if kind.is_dir() {
                self.folder(&path, &rel)?;
            } else if kind.is_file() {
                self.file(rel, path)?;
            }
            // A socket or a pipe is nothing that can be sent.
        }
        Ok(())
    }

    fn file(&mut self, rel: String, path: PathBuf) -> Result<(), String> {
        let failed = |error| format!("cannot read {}: {error}", path.display());
        if fs::metadata(&path).map_err(failed)?.len() <= MOST_SEARCHED && names::secret_inside(&fs::read(&path).map_err(failed)?) {
            if rel.ends_with(".py") {
                return Err(format!(
                    "{rel} holds a private key, and keys never go into a package. Take it out of the code and store it with: vector2 secrets set NAME. \
                     If the server does not need the file, name it in [build] leave_out"
                ));
            }
            self.found.left.push((rel, Why::Secret));
            return Ok(());
        }
        self.found.files.insert(rel, path);
        Ok(())
    }
}

/// Where the link `rel` points, when that is in the package too.
fn link(root: &Path, rel: &str, path: &Path, files: &BTreeMap<String, PathBuf>) -> Result<String, String> {
    let advice = "Put the file itself there, or name the link in [build] leave_out";
    let target = fs::read_link(path).map_err(|error| format!("cannot read the link {rel}: {error}"))?;
    let Ok(end) = path.canonicalize() else {
        return Err(format!("{rel} is a link to nothing. {advice}"));
    };
    let Ok(inside) = end.strip_prefix(root) else {
        return Err(format!("{rel} is a link that leaves the folder of the app. {advice}"));
    };
    let inside = inside.to_string_lossy().replace('\\', "/");
    let Some(text) = target.to_str().filter(|_| target.is_relative()) else {
        return Err(format!("{rel} is a link with a whole path of this computer. {advice}"));
    };
    let below = format!("{inside}/");
    if !inside.is_empty() && (files.contains_key(&inside) || files.keys().any(|file| file.starts_with(&below))) {
        return Ok(text.replace('\\', "/"));
    }
    Err(format!("{rel} is a link to something that does not go into the package. {advice}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSj\n";

    fn app(files: &[(&str, &str)]) -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        for (name, text) in files {
            let path = folder.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        folder
    }

    #[test]
    fn a_planted_key_and_env_file_stay_out_in_every_flavor() {
        let folder = app(&[
            ("app.py", "x = 1"), ("secrets.toml", "sealed"), (".env", "A=1"), ("certs/server.key", KEY), (".vector/keys/release.key", "k"),
            ("notes/readme.txt", KEY), ("sub/prod.env", "A=1"), ("shop.db", "x"), ("env/pyvenv.cfg", ""), ("env/lib/a.py", ""), ("wheels/a.whl", ""),
        ]);
        for trim in [true, false] {
            let found = read(folder.path(), &[], trim).unwrap();
            assert_eq!(found.files.keys().collect::<Vec<_>>(), ["app.py", "secrets.toml"]);
            let secret: Vec<_> = found.left.iter().filter(|(_, why)| *why == Why::Secret).map(|(name, _)| name.as_str()).collect();
            assert!(secret.contains(&"notes/readme.txt") && secret.contains(&".env"), "{secret:?}");
        }
    }

    #[test]
    fn a_key_in_the_code_stops_the_build() {
        let folder = app(&[("app.py", &format!("KEY = \"\"\"{KEY}\"\"\""))]);
        let why = read(folder.path(), &[], true).unwrap_err();
        assert!(why.contains("app.py") && !why.contains("MIIE"), "{why}");
    }

    #[test]
    fn leave_out_takes_folders_and_files_by_their_place() {
        let folder = app(&[("app.py", ""), ("notes/a.txt", ""), ("web/notes/b.txt", ""), ("web/c.txt", "")]);
        let found = read(folder.path(), &["notes".into(), "web/c.txt".into(), "gone".into()], true).unwrap();
        assert_eq!(found.files.keys().collect::<Vec<_>>(), ["app.py", "web/notes/b.txt"]);
        assert_eq!(found.unknown, ["gone"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_goes_in_only_when_its_target_does() {
        use std::os::unix::fs::symlink;
        let outside = app(&[("x.txt", "outside")]);
        let folder = app(&[("app.py", ""), ("web/a.txt", ""), (".env", "A=1")]);
        let at = folder.path();
        symlink("a.txt", at.join("web/b.txt")).unwrap();
        symlink("web", at.join("site")).unwrap();
        let found = read(at, &[], true).unwrap();
        assert_eq!(found.links.get("web/b.txt").map(String::as_str), Some("a.txt"));
        assert_eq!(found.links.get("site").map(String::as_str), Some("web"));
        assert!(!found.files.contains_key("site/a.txt"));
        for (target, says) in [
            (outside.path().join("x.txt"), "leaves the folder"),
            (outside.path().to_path_buf(), "leaves the folder"),
            (at.join("app.py"), "whole path"),
            (PathBuf::from("no/such"), "to nothing"),
            (PathBuf::from(".env"), "does not go into"),
        ] {
            let link = at.join("bad");
            symlink(&target, &link).unwrap();
            let why = read(at, &[], true).unwrap_err();
            assert!(why.contains(says) && why.contains("bad"), "{target:?}: {why}");
            assert!(read(at, &["bad".into()], true).is_ok());
            fs::remove_file(link).unwrap();
        }
    }
}
