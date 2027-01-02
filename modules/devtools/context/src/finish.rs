//! The tool `finish`: is the change done? The guard, `vector2 check` and the tests of
//! what changed, in one answer. It runs code of the app.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde_json::Value;
use v2_devtools_core::{Level, Options, review};

use crate::asked::real;
use crate::program::{beside, run};
use crate::tools::{Project, told};

const CHECK_TIME: Duration = Duration::from_secs(60);
const TEST_TIME: Duration = Duration::from_secs(150);
const MOST_TESTS: usize = 60;
const LAST_LINES: usize = 25;

pub(crate) fn answer(project: &Project) -> Result<String, String> {
    let found = review(&project.root, &project.home, &Options::default()).map_err(|error| error.to_string())?;
    let mut out = Vec::new();
    let open: Vec<String> = found
        .findings
        .iter()
        .filter(|one| one.rule.level >= Level::Ask)
        .map(v2_devtools_core::Finding::line)
        .collect();
    let refused = found.level() == Some(Level::Refuse);
    let asks = found.level() == Some(Level::Ask);
    out.push(format!("guard: {}", if open.is_empty() { "ok".to_owned() } else { open.join("\n  ") }));

    let program = beside(&project.app).ok_or("there is no vector2 in .venv. Run: vector2 install context")?;
    let mut check = Command::new(&program);
    check.args(["check", "--json"]).current_dir(&project.app);
    let (text, _) = run(check, CHECK_TIME)?;
    let answer = text.lines().rev().find_map(|line| serde_json::from_str::<Value>(line).ok());
    let errors = answer.as_ref().map(|answer| {
        let problems = answer["problems"].as_array().map(Vec::as_slice).unwrap_or_default();
        problems.iter().filter(|one| one["level"] == "error").count()
    });
    out.push(match (errors, &answer) {
        (Some(0), _) => "vector2 check: ok".to_owned(),
        (Some(_), Some(answer)) => format!("vector2 check:\n{}", told(answer, "")),
        _ => "vector2 check: gave no answer. Run it in a terminal to see why".to_owned(),
    });

    let tests = tests_of(&project.root, &project.app, &found.files);
    let green = if tests.is_empty() {
        out.push("tests: none belongs to what changed. Write one".to_owned());
        found.files.iter().all(|file| !file.ends_with(".py"))
    } else {
        let python = program.with_file_name(format!("python{}", std::env::consts::EXE_SUFFIX));
        let mut pytest = Command::new(python);
        pytest.args(["-m", "pytest", "-q", "-x", "--tb=short", "-p", "no:cacheprovider"]).args(&tests).current_dir(&project.app);
        let (text, passed) = run(pytest, TEST_TIME)?;
        let lines: Vec<&str> = text.lines().collect();
        let last = lines[lines.len().saturating_sub(if passed { 1 } else { LAST_LINES })..].join("\n");
        out.push(format!("tests ({} files): {last}", tests.len()));
        passed
    };
    let done = !refused && errors == Some(0) && green;
    out.push(match (done, asks) {
        (true, false) => "DONE. Tell the person what you changed.".to_owned(),
        (true, true) => "Done, but a person must allow what stands under `ask`. Show it to them.".to_owned(),
        _ => "NOT DONE. Repair what stands above, then call finish again.".to_owned(),
    });
    Ok(out.join("\n"))
}

/// The tests that were changed, those of each changed feature, and all when a file
/// changed that every feature uses.
pub(crate) fn tests_of(root: &Path, app: &Path, changed: &[String]) -> Vec<PathBuf> {
    let mut all = Vec::new();
    walk(&real(app), 0, &mut all);
    let (root, app) = (&real(root), &real(app));
    let mut out: Vec<PathBuf> = Vec::new();
    for file in changed.iter().filter(|file| file.ends_with(".py") || file.ends_with("vector.toml")) {
        let path = root.join(file);
        let Ok(inside) = path.strip_prefix(app) else { continue };
        let mut parts = inside.iter();
        let feature = (parts.next().is_some_and(|one| one == "features")).then(|| parts.next()).flatten();
        match feature {
            Some(feature) => {
                let folder = app.join("features").join(feature);
                let named = feature.to_string_lossy().into_owned();
                let of = |one: &&PathBuf| {
                    let name = one.file_name().unwrap_or_default().to_string_lossy();
                    one.starts_with(&folder) || name.contains(&named)
                };
                out.extend(all.iter().filter(of).cloned());
            }
            None if is_test(&path) => out.push(path),
            None => out.extend(all.iter().cloned()),
        }
    }
    out.retain(|path| path.is_file());
    out.sort();
    out.dedup();
    out.truncate(MOST_TESTS);
    out
}

fn is_test(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    name.ends_with(".py") && (name.starts_with("test_") || name.ends_with("_test.py"))
}

fn walk(folder: &Path, deep: usize, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let (path, name) = (entry.path(), entry.file_name());
        let name = name.to_string_lossy();
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() && deep < 6 && !name.starts_with('.') && !matches!(&*name, "node_modules" | "__pycache__") {
            walk(&path, deep + 1, out);
        } else if kind.is_file() && is_test(&path) && out.len() < 2000 {
            out.push(path);
        }
    }
}
