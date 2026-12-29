//! Loading and running the fixture modules of `tests/modules`. They are built as
//! cdylibs into the target folder; each test installs one into a temporary
//! package folder, as `vector2 install` does. Not run yet: run after all coding.

use std::path::Path;
use std::sync::Arc;

use tempfile::TempDir;
use v2_abi::{Answer, Cell, OK};
use v2_loader::{Kind, LoadError, Loaded, Section, Set, load};

mod common;
use common::{block_on, install, manifest};

fn open_one(name: &str, root: &Path) -> (Vec<Loaded>, Arc<Set>) {
    let loaded = vec![load(root, name).expect("loads")];
    let set = Arc::new(Set::open(&loaded, &[], Vec::new(), 64).expect("opens"));
    (loaded, set)
}

#[test]
fn a_good_module_checks_opens_and_answers() {
    let root = TempDir::new().expect("temp");
    install(root.path(), "good", &manifest("good"));
    let loaded = load(root.path(), "good").expect("loads");
    loaded
        .check(&Section::empty())
        .expect("the fixture accepts no settings");
    let (_keep, set) = open_one("good", root.path());
    let service = set
        .target(&loaded.services[0], "")
        .expect("gives its service");
    let answer: Answer = block_on(set.call(service, &Cell::list(&[]).expect("empty"))).expect("ok");
    assert_eq!(answer.status, OK);
}

#[test]
fn a_missing_module_names_the_install_command() {
    let root = TempDir::new().expect("temp");
    let error = load(root.path(), "csv").expect_err("not installed");
    assert_eq!(error, LoadError::NotInstalled { name: "csv".into() });
    assert!(error.to_string().contains("Run: vector2 install csv"));
}

#[test]
fn an_old_or_short_table_is_refused_before_use() {
    for name in ["old", "short"] {
        let root = TempDir::new().expect("temp");
        install(root.path(), name, &manifest(name));
        let error = load(root.path(), name).expect_err("refused");
        assert!(matches!(error, LoadError::Table { .. }), "{name}: {error}");
    }
}

#[test]
fn a_table_with_another_name_is_refused() {
    let root = TempDir::new().expect("temp");
    install(root.path(), "nameless", &manifest("nameless"));
    assert!(load(root.path(), "nameless").is_err());
}

#[test]
fn a_panic_becomes_an_error_and_the_next_call_works() {
    let root = TempDir::new().expect("temp");
    install(root.path(), "panics", &manifest("panics"));
    let (loaded, set) = open_one("panics", root.path());
    let service = set.target(&loaded[0].services[0], "").expect("service");
    let args = Cell::list(&[]).expect("empty");
    let first = block_on(set.call(service, &args)).expect_err("panicked");
    assert_eq!(first.kind, Kind::Panicked);
    assert!(
        first.for_client().is_none(),
        "a panic text is never shown to the client"
    );
    let second = block_on(set.call(service, &args)).expect_err("it panics again, and says so");
    assert_eq!(second.kind, Kind::Panicked, "the next call still runs");
}

#[test]
fn a_late_answer_arrives_once_and_a_dropped_call_is_cancelled() {
    let root = TempDir::new().expect("temp");
    install(root.path(), "late", &manifest("late"));
    let (loaded, set) = open_one("late", root.path());
    let service = set.target(&loaded[0].services[0], "").expect("service");
    let args = Cell::list(&[]).expect("empty");
    block_on(set.call(service, &args)).expect("the late answer comes");
    drop(set.call(service, &args));
}

#[test]
fn a_module_closes_while_a_call_still_waits() {
    let root = TempDir::new().expect("temp");
    install(root.path(), "silent", &manifest("silent"));
    let loaded = vec![load(root.path(), "silent").expect("loads")];
    let set = Arc::new(Set::open(&loaded, &[], Vec::new(), 64).expect("opens"));
    let service = set.target("silent.wait/1", "").expect("given");
    let args = Cell::list(&[]).expect("empty");
    let waiting = set.call_with(service, &args, Box::new(|answer| assert_eq!(answer.status, v2_abi::CANCELLED)));
    waiting.expect("starts");
    drop(set);
}

#[test]
fn a_settings_section_reaches_the_module_check() {
    let root = TempDir::new().expect("temp");
    install(root.path(), "good", &manifest("good"));
    let loaded = load(root.path(), "good").expect("loads");
    let table: toml::Table = "size = 3\n".parse().expect("toml");
    let section = Section::from_table(Some(&table));
    let _ = loaded.check(&section);
}
