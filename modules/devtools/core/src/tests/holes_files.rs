//! Easy ways around the rules of settings, test files and package lists.

use super::rules;

fn changed(path: &str, before: &str, after: &str) -> Vec<&'static str> {
    rules(&[(path, Some(before), Some(after))])
}

#[test]
fn every_section_of_the_settings_counts() {
    let toml = |before, after| changed("vector.toml", before, after);
    let pay = "[payments]\npay_to = \"0xaaa\"\n";
    assert_eq!(toml(pay, "[payments]\npay_to = \"0xbbb\"\n"), ["setting.security"]);
    let api = "[openapi]\ntitle = \"Orders\"\n";
    assert!(toml(api, "[openapi]\ntitle = \"Shop\"\n").is_empty());
}

#[test]
fn a_skipped_test_class() {
    let class = "class TestTotal:\n    def test_total(self):\n        assert total() == 3\n";
    let test = |mark: &str| {
        changed("tests/test_total.py", class, &format!("import pytest\n@pytest.mark.{mark}\n{class}"))
    };
    assert_eq!(test("skip"), ["test.skipped"]);
    assert!(test("slow").is_empty());
}

#[test]
fn a_package_from_another_source() {
    let cargo = "[dependencies]\nserde = \"1\"\n";
    let git = "[dependencies]\nserde = { git = \"https://example.com/serde\" }\n";
    assert_eq!(changed("Cargo.toml", cargo, git), ["dependency.new"]);
    let patch = format!("{cargo}[patch.crates-io]\nserde = {{ path = \"../serde\" }}\n");
    assert_eq!(changed("Cargo.toml", cargo, &patch), ["dependency.new"]);
    assert!(changed("Cargo.toml", cargo, &cargo.replace("\"1\"", "\"1.2\"")).is_empty());

    let json = "{\"dependencies\":{\"left\":\"^1.0.0\"}}";
    let fork = json.replace("^1.0.0", "github:me/left");
    assert_eq!(changed("package.json", json, &fork), ["dependency.new"]);
    assert!(changed("package.json", json, &json.replace("^1.0.0", "^1.1.0")).is_empty());

    let build = "[build-system]\nrequires = [\"maturin>=1\"]\n";
    let more = build.replace("\"]", "\", \"leftpad\"]");
    assert_eq!(changed("pyproject.toml", build, &more), ["dependency.new"]);
    assert!(changed("pyproject.toml", build, &build.replace(">=1", ">=2")).is_empty());
}
