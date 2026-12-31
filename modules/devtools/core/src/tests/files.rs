use super::{found, rules};
use crate::policy::Policy;
use crate::task::Task;

const TEST: &str = "def test_total():\n    assert total() == 3\n    assert tax() == 1\n";

fn test_file(after: Option<&str>) -> Vec<&'static str> {
    rules(&[("features/orders/test_orders.py", Some(TEST), after)])
}

#[test]
fn tests_deleted_skipped_or_weakened() {
    assert_eq!(test_file(None), ["test.deleted"]);
    assert_eq!(test_file(Some("def test_total():\n    assert total() == 3\n")), ["test.weakened"]);
    let skipped = format!("import pytest\n@pytest.mark.skip\n{TEST}");
    assert_eq!(test_file(Some(&skipped)), ["test.skipped"]);
    let inside = TEST.replace("    assert total", "    pytest.skip()\n    assert total");
    assert_eq!(test_file(Some(&inside)), ["test.skipped"]);
    assert!(test_file(Some(&format!("{TEST}    assert more()\n"))).is_empty());
}

#[test]
fn a_moved_test_is_not_deleted() {
    let moved = rules(&[
        ("tests/test_old.py", Some(TEST), None),
        ("tests/test_new.py", None, Some(TEST)),
    ]);
    assert!(moved.is_empty());
}

#[test]
fn settings_of_the_app() {
    let toml = |before, after| rules(&[("vector.toml", Some(before), Some(after))]);
    let cors = "[cors]\norigins = [\"https://a.example.com\"]\n";
    assert_eq!(toml(cors, "[cors]\norigins = [\"*\"]\n"), ["cors.opened"]);
    assert!(toml(cors, "[cors]\norigins = []\n").is_empty());
    assert_eq!(toml("[limits]\nmax_inflight = 10\n", "[limits]\nmax_inflight = 99\n"), ["limit.raised"]);
    assert!(toml("[limits]\nmax_inflight = 10\n", "[limits]\nmax_inflight = 5\n").is_empty());
    assert!(toml("", "[limits]\ntenant_rate = 5\n").is_empty());
    let flavor = "[flavors.release.security]\nheaders = false\n";
    assert_eq!(toml("", flavor), ["setting.security"]);
    assert!(toml("", "[openapi]\ntitle = \"Orders\"\n").is_empty());
}

#[test]
fn migrations_packages_and_guard_files() {
    let one = "migrations/0001_first.json";
    assert_eq!(rules(&[(one, Some("{}"), Some("{ }"))]), ["migration.edited"]);
    assert!(rules(&[(one, None, Some("{}"))]).is_empty());
    let project = "[project]\ndependencies = [\"vector2\"]\n";
    let more = "[project]\ndependencies = [\"vector2\", \"leftpad>=1\"]\n";
    let file = [("pyproject.toml", Some(project), Some(more))];
    assert_eq!(rules(&file), ["dependency.new"]);
    let policy = Policy { allowed_dependencies: vec!["leftpad".into()], ..Policy::default() };
    assert!(found(&file, &policy, None).is_empty());
    assert_eq!(rules(&[(".claude/settings.json", Some("{}"), Some("{\"a\":1}"))]), ["guard.changed"]);
    assert_eq!(rules(&[(".env", None, Some("A=1\n"))]), ["secret.file"]);
    assert_eq!(rules(&[("secrets.toml", None, Some("[dev]\nkey = \"plain\"\n"))]), ["secret.plain"]);
    assert!(rules(&[("secrets.toml", None, Some("[dev]\nkey = \"v2:1:abc\"\n"))]).is_empty());
}

#[test]
fn a_change_outside_the_task() {
    let task = Task { name: "orders".into(), allow: vec!["features/order".into()], base: String::new() };
    let in_task = [("features/order/unit.py", None, Some("x = 1\n"))];
    assert!(found(&in_task, &Policy::default(), Some(&task)).is_empty());
    let new = [("docs/decisions/0001-a.md", None, Some("a"))];
    assert!(found(&new, &Policy::default(), Some(&task)).is_empty());
    // Only a decision file, as `context` names it, passes the borders of a task.
    for other in ["docs/decisions/unit.py", "docs/decisions/0001-a/x.py", "docs/decisions/notes.md", "docs/decisions/1-a.md"] {
        let new = [(other, None, Some("x = 1\n"))];
        let ids: Vec<&str> = found(&new, &Policy::default(), Some(&task)).iter().map(|one| one.rule.id).collect();
        assert!(ids.contains(&"scope.outside"), "{other}: {ids:?}");
    }
    let out = [("features/orders/unit.py", None, Some("x = 1\n"))];
    let found = found(&out, &Policy::default(), Some(&task));
    assert_eq!(found.iter().map(|one| one.rule.id).collect::<Vec<_>>(), ["scope.outside"]);
}
