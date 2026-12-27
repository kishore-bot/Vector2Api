use std::collections::HashSet;
use std::time::{Duration, Instant};

use super::{can_leave, feature_of, hot, merge, restarted, reloaded, shadows, still_good};
use crate::report::{Loaded, Record};
use crate::watch::{Batch, Change, How};

fn change(name: &str, how: How) -> Change {
    Change {
        name: name.into(),
        how,
        written: None,
    }
}

fn names(list: &[&str]) -> HashSet<String> {
    list.iter().map(|one| (*one).to_owned()).collect()
}

#[test]
fn the_feature_of_a_file() {
    assert_eq!(feature_of("features/orders/api.py"), Some("orders"));
    assert_eq!(feature_of("shop/features/users/models/a.py"), Some("users"));
    assert_eq!(feature_of("features/__init__.py"), None);
    assert_eq!(feature_of("core/db.py"), None);
}

#[test]
fn a_whole_feature_is_hot() {
    let loaded = |path: &str| Loaded {
        module: String::new(),
        path: path.into(),
    };
    let record = Record {
        files: vec![
            loaded("features/orders/api.py"),
            loaded("features/users/api.py"),
            loaded("core/db.py"),
        ],
        had: Vec::new(),
    };
    let found = hot(&[change("features/orders/service.py", How::Modified)], &record);
    assert_eq!(found, ["features/orders/api.py", "features/orders/service.py"]);
}

#[test]
fn a_template_is_good_only_for_changes_of_files_that_it_does_not_hold() {
    let held = names(&["features/users/api.py"]);
    let edit = |name: &str| [change(name, How::Modified)];
    assert!(still_good(&edit("features/orders/api.py"), &held));
    assert!(!still_good(&edit("features/users/api.py"), &held));
    assert!(!still_good(&edit("vector.toml"), &held));
    assert!(!still_good(&[change("features/orders/new.py", How::Added)], &held));
    assert!(!still_good(&[change("features/orders/old.py", How::Removed)], &held));
}

#[test]
fn a_new_file_may_hide_a_library() {
    let libraries = names(&["json", "yaml"]);
    let added = [change("yaml/__init__.py", How::Added)];
    assert_eq!(shadows(&added, &libraries), Some("yaml/__init__.py"));
    assert!(shadows(&[change("json.py", How::Modified)], &libraries).is_none());
    assert!(shadows(&[change("features/a/json.py", How::Added)], &libraries).is_none());
}

#[test]
fn a_service_is_left_only_when_nothing_of_it_reaches_the_change() {
    let own = vec!["orders".to_string()];
    let reach = names(&["features/orders/api.py", "features/users/api.py"]);
    let edit = |name: &str| [change(name, How::Modified)];
    assert!(can_leave(&edit("features/mail/service.py"), &own, &reach));
    assert!(!can_leave(&edit("features/users/api.py"), &own, &reach));
    assert!(!can_leave(&edit("features/orders/new.py"), &own, &reach));
    assert!(!can_leave(&edit("core/db.py"), &own, &reach));
    assert!(!can_leave(&edit("app.py"), &own, &reach));
    assert!(!can_leave(&edit("features/mail/service.py"), &own, &HashSet::new()));
}

#[test]
fn changes_add_up_until_a_version_has_seen_them() {
    let batch = |changes: Vec<Change>| Batch {
        changes,
        noticed: Instant::now(),
    };
    let mut pending = None;
    merge(&mut pending, batch(vec![change("a.py", How::Added)]));
    merge(&mut pending, batch(vec![change("a.py", How::Modified), change("b.py", How::Modified)]));
    let found = pending.expect("there are changes").changes;
    assert_eq!(found, [change("a.py", How::Added), change("b.py", How::Modified)]);
}

#[test]
fn the_lines() {
    let changes = [change("features/orders/api.py", How::Modified)];
    let took = Duration::from_millis(84);
    assert_eq!(reloaded(&changes, 3, took), "reloaded orders (3 files) in 84 ms");
    assert_eq!(restarted("vector.toml changed", took), "restarted in 84 ms: vector.toml changed");
}
