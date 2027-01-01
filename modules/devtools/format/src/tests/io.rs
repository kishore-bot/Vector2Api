//! Writing, walking, the command line and the settings.

use std::fs;
use std::path::PathBuf;

use super::formatted;
use crate::args;
use crate::files;
use crate::report;
use crate::run::utf8;
use crate::settings;
use crate::write;

/// An empty folder for one test.
fn folder(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("v2-format-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).expect("a folder for the test");
    path
}

#[test]
fn a_file_changed_since_it_was_read_is_not_written() {
    let path = folder("changed").join("a.py");
    fs::write(&path, "x=2\n").expect("write");
    let done = formatted("a/a.py", "x=1\n", &[]).expect("formatted");
    assert!(write::replace(&path, b"x=1\n", &done).is_err());
    assert_eq!(fs::read(&path).expect("read"), b"x=2\n");
    // Nothing is left beside it.
    assert_eq!(fs::read_dir(path.parent().expect("folder")).expect("list").count(), 1);
    write::replace(&path, b"x=2\n", &done).expect("written");
    assert_eq!(fs::read(&path).expect("read"), b"x = 1\n");
}

#[cfg(unix)]
#[test]
fn a_link_is_not_written_and_rights_stay() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let root = folder("link");
    let (file, link) = (root.join("a.py"), root.join("b.py"));
    fs::write(&file, "x=1\n").expect("write");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o750)).expect("rights");
    symlink(&file, &link).expect("link");
    let done = formatted("a/a.py", "x=1\n", &[]).expect("formatted");
    assert!(write::replace(&link, b"x=1\n", &done).is_err());
    write::replace(&file, b"x=1\n", &done).expect("written");
    assert_eq!(fs::metadata(&file).expect("rights").permissions().mode() & 0o777, 0o750);
}

#[test]
fn only_utf_8_is_read() {
    assert!(utf8(b"x = \"\xe9\"\n").is_err());
}

#[test]
fn environments_and_made_files_are_left_out() {
    let root = folder("walk");
    for path in [".venv/a.py", "env/pyvenv.cfg", "env/b.py", "other/.git", "other/d.py", "features/c.py"] {
        let path = root.join(path);
        fs::create_dir_all(path.parent().expect("folder")).expect("folder");
        fs::write(path, "").expect("write");
    }
    fs::write(root.join("vector.toml"), "").expect("write");
    let tree = files::walk(&root).expect("walk");
    assert_eq!(tree.files, ["features/c.py"]);
    assert_eq!(files::app_root(&root.join("features")), (root.clone(), true));
    assert!(files::is_made("x_pb2.py", ""));
    assert!(files::is_made("x.py", "# @generated\n"));
    assert!(!files::is_made("x.py", "note = \"DO NOT EDIT\"\n"));
}

#[test]
fn the_command_line_and_the_settings() {
    let words = |text: &str| text.split(' ').map(str::to_owned).collect::<Vec<_>>();
    assert!(args::parse(&words("--check --json a.py")).is_ok());
    assert!(args::parse(&words("--stdin a.py b.py")).is_err());
    assert!(args::parse(&words("--fix")).is_err());
    let style = settings::parse("[format]\nline = 80\nquotes = \"single\"\n").expect("settings");
    assert_eq!((style.line, style.double_quotes), (80, Some(false)));
    assert!(settings::parse("[format]\nindent = 2\n").is_err());
    assert_eq!(report::line_column("a\né = 1\n", 4), (2, 2));
}
