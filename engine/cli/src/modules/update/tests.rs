//! What can be known without an installer: what is refused, and the lines.

use std::fs;
use std::path::Path;

use super::*;
use crate::modules::install::install;
use crate::modules::remove::remove;

const HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// An environment with these packages, and a Python that cannot start.
fn place(packages: &[(&str, &str)]) -> (Env, tempfile::TempDir) {
    let top = tempfile::tempdir().expect("folder");
    let package = top.path().join("site/vector2");
    fs::create_dir_all(&package).expect("package");
    for (name, version) in packages {
        let dist = if name.is_empty() { "vector2api".to_owned() } else { format!("vector2api_{name}") };
        fs::create_dir(top.path().join(format!("site/{dist}-{version}.dist-info"))).expect("dist-info");
        if !name.is_empty() {
            fs::create_dir(package.join(name)).expect("module");
            fs::write(package.join(name).join("module.toml"), "").expect("module.toml");
        }
    }
    let env = Env { python: "/no/such/python".into(), version: (3, 15), folder: top.path().join("app"), package };
    fs::create_dir(&env.folder).expect("app");
    (env, top)
}

fn wheels(top: &Path, names: &[&str]) -> std::path::PathBuf {
    let folder = top.join("wheels");
    fs::create_dir(&folder).expect("wheels");
    for name in names {
        fs::write(folder.join(format!("{name}-py3-none-any.whl")), "").expect("wheel");
    }
    folder
}

#[test]
fn a_version_has_one_way_to_be_written() {
    for good in ["2.0.0", "2.0.0b4", "2.10.0rc12", "2.0.0a1", "2.0.0.post1"] {
        assert!(is_version(good), "{good}");
    }
    for bad in ["", "2.0", "latest", "2.0.0beta4", "2.0.0-b4", "2.0.0b", "2.0.0b04", "2.0.0b4 --index x", "2.0.0;x", "==2.0.0", "2..0", "02.0.0", "2.0.0B4", "-r"] {
        assert!(!is_version(bad), "{bad}");
    }
}

#[test]
fn an_older_version_and_a_foreign_engine_are_refused_before_anything() {
    let (env, top) = place(&[("", "2.0.0b3"), ("csv", "2.0.0b3")]);
    let folder = wheels(top.path(), &["vector2api-2.0.0b2"]);
    for (version, from, why) in [
        (Some("2.0.0b2"), Some(folder.as_path()), "older than the engine, 2.0.0b3"),
        (None, Some(&folder), "older than the engine, 2.0.0b3"),
        (Some("2.0"), Some(&folder), "is no version"),
        (None, Some(Path::new("/no/such")), "not a folder"),
        (None, Some(&env.folder), "has no wheel of vector2api"),
        (None, None, "--from FOLDER"),
        (Some("2.0.0b4"), None, "--from FOLDER"),
    ] {
        let said = update(&env, version, from).expect_err(why);
        assert!(said.contains(why) && said.ends_with("Nothing was changed"), "{said}");
    }
    fs::write(env.pyproject(), "[project\n").expect("written");
    let said = update(&env, Some("2.0.0b4"), Some(&folder)).expect_err("no TOML");
    assert!(said.contains("pyproject.toml") && said.ends_with("Nothing was changed"), "{said}");
}

#[test]
fn a_failed_install_of_the_engine_changes_nothing() {
    let (env, top) = place(&[("", "2.0.0b3")]);
    let folder = wheels(top.path(), &["vector2api-2.0.0b4"]);
    fs::write(env.pyproject(), "[project]\ndependencies = [\"vector2api==2.0.0b3\"]\n").expect("written");
    let said = update(&env, None, Some(&folder)).expect_err("no Python");
    assert!(said.contains("nothing was changed"), "{said}");
    assert!(fs::read_to_string(env.pyproject()).is_ok_and(|text| text.contains("==2.0.0b3")));
}

#[test]
fn a_module_without_a_new_version_stops_before_the_others_change() {
    let (env, top) = place(&[("", "2.0.0b3"), ("csv", "2.0.0b2"), ("gone", "2.0.0b2")]);
    let folder = wheels(top.path(), &["vector2api_csv-2.0.0b3"]);
    let said = modules(&env, Some(&folder), true).expect_err("gone");
    assert!(said.contains("no module gone any more. Run: vector2 remove gone"), "{said}");
    assert!(said.contains("No module was changed: csv 2.0.0b2, gone 2.0.0b2"), "{said}");

    let (env, _top) = place(&[("", "2.0.0b3"), ("csv", "2.0.0b2"), ("http", "2.0.0b2")]);
    let said = modules(&env, Some(&folder), true).expect_err("no wheel");
    assert!(said.contains("has no wheel of http 2.0.0b3") && said.contains("vector2 remove http"), "{said}");

    let (env, _top) = place(&[("", "2.0.0b3"), ("csv", "2.0.0b4")]);
    let said = modules(&env, Some(&folder), true).expect_err("newer");
    assert!(said.contains("csv is 2.0.0b4, the engine is 2.0.0b3") && said.contains("Going back"), "{said}");
}

/// The advice of the test before works: `remove` knows what is installed.
#[test]
fn a_module_that_the_engine_has_no_more_can_be_removed() {
    let (env, _top) = place(&[("", "2.0.0b3"), ("gone", "2.0.0b2")]);
    let said = remove(&env, &["gone".into()]).expect_err("the fake Python");
    assert!(said.contains("uninstall failed"), "{said}");
    assert!(remove(&env, &["other".into()]).expect_err("unknown").contains("unknown module other"));
    assert!(remove(&env, &["../gone".into()]).expect_err("a path").contains("unknown module"));
}

#[test]
fn a_new_need_of_a_module_comes_with_it() {
    let (env, _top) = place(&[("", "2.0.0b3"), ("sqlite", "2.0.0b2")]);
    assert_eq!(new_needs(&env, "sqlite", &["sqlite"]), ["db"]);
    assert!(new_needs(&env, "sqlite", &["sqlite", "db"]).is_empty());
}

/// Also when nothing is left to install: an update that could not write the file, or
/// an engine and modules that came by hand.
#[test]
fn the_file_gets_the_lines_of_the_release() {
    let (env, _top) = place(&[("", "2.0.0b4"), ("csv", "2.0.0b4")]);
    let file = |name: &str, end: &str| format!("{HASH}  vector2api_{name}-2.0.0b4-py3-none-{end}.whl\n");
    let list = [file("csv", "manylinux_2_28_x86_64"), file("csv", "win_amd64"), file("db", "any"), file("pulse", "any")].concat();
    fs::write(env.package.join("_modules.txt"), format!("https://example.org/b4/\n{list}")).expect("list");
    // `pulse` stands in a group that is not installed here.
    let old = "[project]\ndependencies = [\n    \"vector2api==2.0.0b3\",\n    \"vector2api-csv==2.0.0b3\",\n]\n\
               [dependency-groups]\ndev = [\"vector2api-pulse==2.0.0b3\"]\n";
    fs::write(env.pyproject(), old).expect("written");
    modules(&env, None, false).expect("updated");
    let now = fs::read_to_string(env.pyproject()).expect("there");
    assert!(!now.contains("2.0.0b3") && now.contains("\"vector2api==2.0.0b4\""), "{now}");
    assert_eq!(now.matches("vector2api-csv @ https://example.org/b4/vector2api_csv-2.0.0b4-py3-none-").count(), 2, "{now}");
    assert_eq!(now.matches("vector2api-pulse @ https://example.org/b4/").count(), 1, "{now}");
    modules(&env, None, false).expect("again");
    assert_eq!(fs::read_to_string(env.pyproject()).expect("there"), now);

    fs::write(env.pyproject(), format!("{old}[tool.uv]\ndev-dependencies = [\"vector2api==2.0.0b3\"]\n")).expect("written");
    let said = modules(&env, None, false).expect_err("by hand");
    assert!(said.contains("by hand to 2.0.0b4:\n  tool.uv.dev-dependencies: vector2api==2.0.0b3"), "{said}");
}

#[test]
fn nothing_is_added_beside_an_old_module() {
    let (env, _top) = place(&[("", "2.0.0b3"), ("db", "2.0.0b2")]);
    for name in ["db", "sqlite"] {
        let said = install(&env, &[name.into()], None).expect_err("old");
        assert_eq!(said, "db is 2.0.0b2, the engine is 2.0.0b3. Run: vector2 update. Nothing was changed");
    }
}
