//! The steps of `dirs`, the same on every system.

use std::fs;
use std::path::{Path, PathBuf};

use crate::dirs::{self, Entry};
use v2_storage::Key;

struct Root(PathBuf);

impl Root {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("v2-local-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        Self(root)
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn store(root: &Path, names: &[&str], name: &str, data: &[u8]) {
    let dir = dirs::folder(root, names, true).expect("made").expect("a folder");
    let file = dirs::create_new(&dir, ".upload-1").expect("new");
    dirs::write_all(&file, data).expect("written");
    drop(file);
    dirs::rename(&dir, ".upload-1", name).expect("renamed");
}

#[test]
fn a_file_is_stored_read_replaced_listed_and_removed() {
    let root = Root::new("steps");
    assert!(dirs::folder(&root.0, &["t"], false).expect("no error").is_none());
    store(&root.0, &["t", "a"], "one.bin", b"first");
    store(&root.0, &["t", "a"], "one.bin", b"second one");
    let dir = dirs::folder(&root.0, &["t", "a"], false).expect("opened").expect("a folder");
    let file = dirs::open_file(&dir, "one.bin").expect("opened").expect("a file");
    let mut some = [0; 4];
    assert_eq!(dirs::read_at(&file, &mut some, 7).expect("read"), 3);
    assert_eq!(&some[..3], b"one");
    assert_eq!(dirs::read_at(&file, &mut some, 10).expect("the end"), 0);
    assert_eq!((dirs::open_size(&file).unwrap(), dirs::file_size(&dir, "one.bin").unwrap()), (10, Some(10)));
    let stat = dirs::file_stat(&dir, "one.bin").unwrap().expect("a file");
    assert!(stat.size == 10 && stat.etag.is_some());

    dirs::folder(&root.0, &["t", "a", "deep"], true).expect("made");
    fs::write(root.0.join("t").join("a").join(".hidden"), "no").unwrap();
    let mut seen: Vec<_> = dirs::entries(&dir).unwrap().filter_map(|one| one.expect("read")).collect();
    seen.sort_by(|a, b| a.0.cmp(&b.0));
    assert!(matches!(seen.as_slice(), [(deep, Entry::Folder), (one, Entry::File)] if deep == "deep" && one == "one.bin"));

    // A folder is no file, and a missing file is no error.
    assert!(dirs::open_file(&dir, "deep").unwrap().is_none() && dirs::open_file(&dir, "none").unwrap().is_none());
    assert!(!dirs::remove(&dir, "none").unwrap() && !dirs::remove(&dir, "deep").unwrap());
    drop(file);
    assert!(dirs::remove(&dir, "one.bin").unwrap());
    assert!(dirs::remove(&dir, ".hidden").unwrap());
    drop(dir);
    dirs::prune(&root.0, &["t", "a", "deep"]);
    assert!(root.0.join("t").is_dir() && !root.0.join("t").join("a").exists());
}

#[test]
fn a_file_over_a_folder_is_the_callers_mistake_not_the_disks() {
    let root = Root::new("over-folder");
    store(&root.0, &["t", "a"], "b", b"1");
    let dir = dirs::folder(&root.0, &["t"], false).unwrap().unwrap();
    let file = dirs::create_new(&dir, ".upload-1").unwrap();
    drop(file);
    let error = dirs::rename(&dir, ".upload-1", "a").expect_err("a folder");
    let said = format!("{error:?}");
    assert!(said.contains("already a folder"), "{said}");
    assert!(root.0.join("t").join("a").join("b").is_file());
}

#[test]
fn an_upload_never_takes_an_existing_name_or_a_file_as_a_folder() {
    let root = Root::new("names");
    store(&root.0, &["t"], "x", b"1");
    let dir = dirs::folder(&root.0, &["t"], false).unwrap().unwrap();
    assert!(dirs::create_new(&dir, "x").is_err());
    assert!(dirs::folder(&root.0, &["t", "x"], true).is_err());
    assert!(dirs::folder(&root.0, &["t", "x"], false).unwrap().is_none());
}

/// A link to a folder. On Windows a junction, which needs no special rights.
fn link(to: &Path, at: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, at).expect("link");
    #[cfg(windows)]
    assert!(
        std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(at).arg(to).output().is_ok_and(|made| made.status.success())
    );
}

#[test]
fn no_link_leads_out_of_the_tree() {
    let (root, other) = (Root::new("link"), Root::new("other"));
    fs::create_dir_all(&other.0).unwrap();
    fs::write(other.0.join("secret"), "no").unwrap();
    store(&root.0, &["t"], "x", b"1");
    link(&other.0, &root.0.join("t").join("out"));
    // To read, Linux says that it is no folder; Windows refuses it.
    assert!(!matches!(dirs::folder(&root.0, &["t", "out"], false), Ok(Some(_))));
    assert!(dirs::folder(&root.0, &["t", "out"], true).is_err());
    let dir = dirs::folder(&root.0, &["t"], false).unwrap().unwrap();
    assert!(!matches!(dirs::open_file(&dir, "out"), Ok(Some(_))));
    let links = dirs::entries(&dir).unwrap().filter_map(|one| one.unwrap()).filter(|(name, kind)| name == "out" && *kind == Entry::Other);
    assert_eq!(links.count(), 1);
    assert!(other.0.join("secret").exists());
}

#[test]
fn a_listing_removes_a_temporary_file_that_nobody_writes_any_more() {
    let root = Root::new("stale");
    let key = Key::within("t", "").unwrap();
    store(&root.0, &[key.tenant_folder()], "kept", b"1");
    let folder = root.0.join(key.tenant_folder());
    let (old, new) = (folder.join(".upload-old"), folder.join(".upload-new"));
    fs::write(&old, "x").unwrap();
    fs::write(&new, "x").unwrap();
    let days_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3 * 86_400);
    fs::File::options().write(true).open(&old).unwrap().set_modified(days_ago).unwrap();
    let found = crate::list::files(&root.0, &key, 10).unwrap();
    assert_eq!(found.len(), 1);
    assert!(!old.exists() && new.exists());
}

#[test]
fn a_file_is_refused_when_the_walk_would_not_reach_it() {
    let root = Root::new("deep");
    // The tenant's folder and 31 below it: still listed.
    let key = Key::within("t", "").unwrap();
    let mut names = vec!["a"; 32];
    names[0] = key.tenant_folder();
    store(&root.0, &names, "x", b"1");
    assert!(crate::list::check_depth(names.len()).is_ok());
    let found = crate::list::files(&root.0, &key, 10).unwrap();
    assert_eq!(found.len(), 1);
    assert!(crate::list::check_depth(names.len() + 1).is_err());
}
