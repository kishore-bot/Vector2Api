//! Revision files: the checksum, file names, reverse renames and a write that never overwrites.

mod common;

use std::collections::BTreeMap;

use v2_migrate::{Body, Snapshot, Table, append, checksum, file_name, read_dir, reverse_renames};

fn body(column: &str) -> Body {
    let mut table = Table::default();
    table.columns.insert(column.to_owned(), "text NOT NULL".to_owned());
    let mut schema = Snapshot::new();
    schema.insert("orders".to_owned(), table);
    Body {
        format: 1,
        version: 1,
        name: "init".to_owned(),
        parent: String::new(),
        renames: BTreeMap::new(),
        schema,
    }
}

#[test]
fn the_checksum_is_stable_and_changes_with_the_content() {
    let first = checksum(&body("code")).expect("encoded");
    assert_eq!(first, checksum(&body("code")).expect("encoded"));
    assert_eq!(first.len(), 64);
    assert_ne!(first, checksum(&body("sku")).expect("encoded"));
}

#[test]
fn file_names_are_numbered_with_four_digits() {
    assert_eq!(file_name(1, "init"), "0001_init.json");
    assert_eq!(file_name(12, "add-sku"), "0012_add-sku.json");
}

#[test]
fn reverse_renames_map_the_new_names_back() {
    let renames: BTreeMap<String, String> =
        [("orders".to_owned(), "sales".to_owned()), ("orders.code".to_owned(), "sku".to_owned())].into();
    let back = reverse_renames(&renames);
    assert_eq!(back["sales"], "orders");
    assert_eq!(back["sales.sku"], "code");
}

#[test]
fn an_appended_revision_reads_back_and_a_second_write_of_the_same_number_fails() {
    let folder = std::env::temp_dir().join(format!("v2-migrate-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    let first = append(&folder, &[], "init", body("code").schema, BTreeMap::new()).expect("written");
    let read = read_dir(&folder).expect("the chain is valid");
    assert_eq!(read, vec![first.clone()]);
    let again = append(&folder, &[], "init", body("code").schema, BTreeMap::new());
    assert!(again.is_err(), "the same number must not be written twice");
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn an_edited_file_is_refused_with_its_name() {
    let folder = std::env::temp_dir().join(format!("v2-migrate-edit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    append(&folder, &[], "init", body("code").schema, BTreeMap::new()).expect("written");
    let path = folder.join("0001_init.json");
    let text = std::fs::read_to_string(&path).expect("read").replace("text NOT NULL", "bigint NOT NULL");
    std::fs::write(&path, text).expect("write");
    let error = read_dir(&folder).expect_err("the checksum no longer matches");
    assert!(error.to_string().contains("0001_init.json"));
    let _ = std::fs::remove_dir_all(&folder);
}
