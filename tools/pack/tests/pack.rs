//! End-to-end tests of the packer on a small fake repo. They use a pure Python
//! module, so no cargo build runs and the wheel tag does not depend on the host.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use tempfile::TempDir;
use v2_pack::pack::{self, Request};

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().expect("a file has a parent")).expect("create folder");
    fs::write(path, text).expect("write fixture file");
}

/// A fake repo: a ready module `csv` that needs `db` (a module), `shared` (a part)
/// and `db.execute/1` (a service). `csv_state` sets the state of `csv`.
fn repo(csv_state: &str) -> TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path();
    write(
        &root.join("Cargo.toml"),
        "[workspace]\nmembers = []\n\n[workspace.package]\nversion = \"2.0.0-dev\"\n",
    );
    write(&root.join("LICENSE"), "Apache License, test copy\n");
    write(
        &root.join("modules/connect/csv/module.toml"),
        &format!(
            "[module]\nname = \"csv\"\nabout = \"Typed CSV in and out\"\nstate = \"{csv_state}\"\n\
             needs = [\"db\", \"db.execute/1\", \"shared\"]\ngives = []\n"
        ),
    );
    write(&root.join("modules/connect/csv/python/vector2/csv/__init__.py"), "VALUE = 1\n");
    write(
        &root.join("modules/connect/csv/python/vector2/csv/reader.py"),
        "def read():\n    return []\n",
    );
    write(
        &root.join("modules/db/core/module.toml"),
        "[module]\nname = \"db\"\nabout = \"Models\"\nstate = \"ready\"\nneeds = []\ngives = []\n",
    );
    write(
        &root.join("modules/shared/module.toml"),
        "[module]\npart = \"shared\"\nabout = \"Shared code\"\nneeds = []\ngives = []\n",
    );
    dir
}

fn request(root: &Path, name: &str, out: &Path) -> Request {
    Request {
        repo_root: root.to_path_buf(),
        name: name.to_string(),
        out_dir: out.to_path_buf(),
    }
}

/// Every entry of the wheel as (path, bytes), in archive order.
fn read_wheel(path: &Path) -> Vec<(String, Vec<u8>)> {
    let bytes = fs::read(path).expect("read the wheel");
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).expect("a valid zip");
    let mut entries = Vec::new();
    for index in 0..archive.len() {
        let mut file = archive.by_index(index).expect("entry");
        let name = file.name().expect("entry name").to_string();
        let mut data = Vec::new();
        file.read_to_end(&mut data).expect("read entry");
        entries.push((name, data));
    }
    entries
}

fn entry<'a>(entries: &'a [(String, Vec<u8>)], path: &str) -> &'a [u8] {
    entries
        .iter()
        .find(|(name, _)| name == path)
        .map(|(_, data)| data.as_slice())
        .unwrap_or_else(|| panic!("{path} is not in the wheel"))
}

fn text_entry(entries: &[(String, Vec<u8>)], path: &str) -> String {
    String::from_utf8(entry(entries, path).to_vec()).expect("text entry")
}

fn pack_csv() -> (TempDir, TempDir, PathBuf) {
    let root = repo("ready");
    let out = tempfile::tempdir().expect("out dir");
    let path = pack::pack(&request(root.path(), "csv", out.path())).expect("csv packs");
    (root, out, path)
}

#[test]
fn pure_module_has_its_name_and_any_tag() {
    let (_root, _out, path) = pack_csv();
    assert_eq!(
        path.file_name().and_then(|n| n.to_str()),
        Some("vector2api_csv-2.0.0.dev0-py3-none-any.whl")
    );
}

#[test]
fn wheel_holds_only_the_modules_own_files() {
    let (_root, _out, path) = pack_csv();
    let entries = read_wheel(&path);
    let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
    assert!(names.contains(&"vector2/csv/__init__.py"));
    assert!(names.contains(&"vector2/csv/reader.py"));
    assert!(names.contains(&"vector2/csv/module.toml"));
    assert!(!names.contains(&"vector2/__init__.py"), "the core package file must not be here");
    for name in names {
        assert!(
            name.starts_with("vector2/csv/") || name.starts_with("vector2api_csv-2.0.0.dev0.dist-info/"),
            "{name} does not belong to this module"
        );
    }
}

#[test]
fn record_lists_every_file_with_its_hash_and_size() {
    let (_root, _out, path) = pack_csv();
    let entries = read_wheel(&path);
    let record = text_entry(&entries, "vector2api_csv-2.0.0.dev0.dist-info/RECORD");
    let lines: Vec<&str> = record.lines().collect();
    assert_eq!(lines.len(), entries.len(), "one RECORD line per archive entry");
    for (name, data) in &entries {
        if name.ends_with("/RECORD") {
            assert!(record.contains(&format!("{name},,")), "RECORD must list itself without a hash");
            continue;
        }
        let digest = format!("sha256={}", URL_SAFE_NO_PAD.encode(Sha256::digest(data)));
        let expected = format!("{name},{digest},{}", data.len());
        assert!(lines.contains(&expected.as_str()), "missing or wrong RECORD line for {name}");
    }
    let mut sorted = lines.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, lines, "RECORD is sorted by path");
}

#[test]
fn metadata_pins_core_and_only_installable_needs() {
    let (_root, _out, path) = pack_csv();
    let entries = read_wheel(&path);
    let metadata = text_entry(&entries, "vector2api_csv-2.0.0.dev0.dist-info/METADATA");
    assert!(metadata.contains("Metadata-Version: 2.4\n"));
    assert!(metadata.contains("Name: vector2api-csv\n"));
    assert!(metadata.contains("Summary: Typed CSV in and out\n"));
    assert!(metadata.contains("License-Expression: Apache-2.0\n"));
    assert!(metadata.contains("Requires-Python: >=3.13,<3.16\n"));
    assert!(metadata.contains("Requires-Dist: vector2api==2.0.0.dev0\n"));
    assert!(metadata.contains("Requires-Dist: vector2api-db==2.0.0.dev0\n"));
    assert!(!metadata.contains("vector2api-shared"), "a part is not installed");
    assert!(!metadata.contains("db.execute"), "a service is not pinned");
}

#[test]
fn same_input_gives_the_same_bytes() {
    let root = repo("ready");
    let out_a = tempfile::tempdir().expect("out a");
    let out_b = tempfile::tempdir().expect("out b");
    let a = pack::pack(&request(root.path(), "csv", out_a.path())).expect("first build");
    let b = pack::pack(&request(root.path(), "csv", out_b.path())).expect("second build");
    assert_eq!(fs::read(a).expect("read a"), fs::read(b).expect("read b"));
}

#[test]
fn a_part_is_refused() {
    let root = repo("ready");
    let out = tempfile::tempdir().expect("out dir");
    let error = pack::pack(&request(root.path(), "shared", out.path())).expect_err("parts are refused");
    assert!(error.contains("part"), "unexpected message: {error}");
}

#[test]
fn a_planned_module_is_refused() {
    let root = repo("planned");
    let out = tempfile::tempdir().expect("out dir");
    let error = pack::pack(&request(root.path(), "csv", out.path())).expect_err("planned is refused");
    assert!(error.contains("planned, not built yet"), "unexpected message: {error}");
}

#[test]
fn core_init_file_is_refused() {
    let root = repo("ready");
    write(&root.path().join("modules/connect/csv/python/vector2/__init__.py"), "");
    let out = tempfile::tempdir().expect("out dir");
    let error = pack::pack(&request(root.path(), "csv", out.path())).expect_err("core file is refused");
    assert!(error.contains("vector2/__init__.py"), "unexpected message: {error}");
}

#[test]
fn file_of_another_package_is_refused() {
    let root = repo("ready");
    write(&root.path().join("modules/connect/csv/python/vector2/other/x.py"), "");
    let out = tempfile::tempdir().expect("out dir");
    let error = pack::pack(&request(root.path(), "csv", out.path())).expect_err("stray file is refused");
    assert!(error.contains("vector2/other/x.py"), "unexpected message: {error}");
}

#[test]
fn the_testing_wheel_registers_its_pytest_plugin_in_record() {
    let root = repo("ready");
    let module = root.path().join("modules/devtools/testing");
    write(
        &module.join("module.toml"),
        "[module]\nname = \"testing\"\nabout = \"Fixtures\"\nstate = \"ready\"\nneeds = []\ngives = []\nlibrary = false\n",
    );
    write(&module.join("python/vector2/testing/plugin.py"), "def fixture():\n    return None\n");
    let out = tempfile::tempdir().expect("out");
    let wheel = pack::pack(&request(root.path(), "testing", out.path())).expect("testing wheel");
    let entries = read_wheel(&wheel);
    let entry_points = "vector2api_testing-2.0.0.dev0.dist-info/entry_points.txt";
    assert_eq!(text_entry(&entries, entry_points), "[pytest11]\nvector2.testing.plugin = vector2.testing.plugin\n");
    let record = text_entry(&entries, "vector2api_testing-2.0.0.dev0.dist-info/RECORD");
    assert!(record.lines().any(|line| line.starts_with(&format!("{entry_points},sha256="))));
    let (_root, _out, csv) = pack_csv();
    assert!(!read_wheel(&csv).iter().any(|(name, _)| name.ends_with("/entry_points.txt")));
}
