use std::path::Path;
use std::process::{Command, Output};

fn decision(root: &Path, words: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_v2-decision"))
        .current_dir(root)
        .args(words)
        .output()
        .expect("decision command")
}

fn project() -> tempfile::TempDir {
    let root = tempfile::tempdir().expect("project");
    let made = Command::new("git").current_dir(root.path()).args(["init", "-q"]).status().expect("git");
    assert!(made.success());
    root
}

fn code(root: &Path, own: i32, other: i32) {
    let text = format!("class Orders:\n    def refund(self):\n        return {own}\n\n    def list(self):\n        return {other}\n");
    std::fs::write(root.join("orders.py"), text).expect("test source");
}

#[test]
fn only_the_named_declaration_matters_and_confirmation_records_the_change() {
    let root = project();
    code(root.path(), 1, 2);
    let args = ["add", "Refunds are retained", "--why", "Keep the record.", "--about", "Orders.refund"];
    assert!(decision(root.path(), &args).status.success());
    code(root.path(), 1, 3);
    assert!(decision(root.path(), &["list"]).status.success());
    code(root.path(), 2, 3);
    let listed = decision(root.path(), &["list"]);
    assert_eq!(listed.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&listed.stdout).contains("stale (Orders.refund)"));
    assert!(decision(root.path(), &["confirm", "0001"]).status.success());
    assert!(decision(root.path(), &["list"]).status.success());
    std::fs::remove_file(root.path().join("orders.py")).expect("remove fixture");
    assert_eq!(decision(root.path(), &["list"]).status.code(), Some(1));
    assert_eq!(decision(root.path(), &["confirm", "0001"]).status.code(), Some(1));
}

#[test]
fn unknown_code_writes_nothing_and_replacement_is_visible() {
    let root = project();
    let absent = decision(root.path(), &["add", "Missing symbol", "--why", "fixture", "--about", "Orders.miss"]);
    assert_eq!(absent.status.code(), Some(1));
    assert!(!root.path().join("docs").exists());

    assert!(decision(root.path(), &["add", "First", "--why", "fixture"]).status.success());
    assert!(decision(root.path(), &["add", "Second", "--why", "fixture", "--replaces", "0001"]).status.success());
    let listed = decision(root.path(), &["list"]);
    assert!(listed.status.success());
    let output = String::from_utf8_lossy(&listed.stdout);
    assert!(output.contains("0001 replaced") && output.contains("0002 Second"));
}

#[cfg(unix)]
#[test]
fn a_symlink_in_the_decision_path_is_refused() {
    let root = project();
    let outside = tempfile::tempdir().expect("outside");
    std::os::unix::fs::symlink(outside.path(), root.path().join("docs")).expect("link");
    let wrote = decision(root.path(), &["add", "First", "--why", "fixture"]);
    assert_eq!(wrote.status.code(), Some(1));
    assert!(std::fs::read_dir(outside).expect("outside").next().is_none());
}

#[test]
fn a_maximum_length_note_and_crlf_checkout_can_be_listed_and_confirmed() {
    let root = project();
    code(root.path(), 1, 2);
    let reason = "x".repeat(4000);
    let added = decision(root.path(), &["add", "Long note", "--why", &reason, "--about", "Orders.refund"]);
    assert!(added.status.success(), "{:?}", added.stderr);
    let file = root.path().join("docs/decisions/0001-long-note.md");
    let text = std::fs::read_to_string(&file).expect("note");
    std::fs::write(file, text.replace("\n", "\r\n")).expect("CRLF note");
    let path = root.path().join("orders.py");
    let source = std::fs::read_to_string(&path).expect("source");
    std::fs::write(path, source.replace("\n", "\r\n")).expect("CRLF source");
    assert!(decision(root.path(), &["list"]).status.success());
    assert!(decision(root.path(), &["confirm", "0001"]).status.success());
}