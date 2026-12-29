//! `--json`: one line for a program that reads it, such as the Studio.

use std::path::{Component, Path};

use serde::Serialize;

use crate::samples::{Function, Samples};

const MOST: usize = 20;

#[derive(Serialize)]
struct One {
    name: String,
    /// From the folder of the app when it is under it.
    file: String,
    line: u32,
    own: u64,
    library: bool,
}

/// The environment of the app is often inside its folder, and is not its code.
/// A name such as `<frozen os>` or `~` is no file.
fn library(file: &str, inside: bool) -> bool {
    !inside
        || file.starts_with(['<', '~'])
        || file.split(['/', '\\']).any(|part| matches!(part, "site-packages" | "dist-packages" | ".venv" | "venv"))
}

fn one(function: &Function, app: &Path) -> One {
    let file = Path::new(&function.file);
    let under = file.strip_prefix(app).ok();
    // A name without a folder is not a file of the app.
    let inside = under.is_some_and(|rest| rest.components().all(|part| matches!(part, Component::Normal(_))));
    let shown = under.unwrap_or(file).display().to_string();
    One {
        name: function.name.chars().filter(|sign| !sign.is_control()).take(200).collect(),
        library: library(&shown, inside),
        file: shown,
        line: function.line,
        own: function.own,
    }
}

/// The functions with the most own time, those of the app first.
pub(crate) fn line(samples: &Samples, app: &Path) -> String {
    let mut own: Vec<&Function> = samples.functions.iter().filter(|one| one.own > 0).collect();
    own.sort_by(|a, b| b.own.cmp(&a.own).then_with(|| (&a.file, a.line).cmp(&(&b.file, b.line))));
    let mut found: Vec<One> = own.iter().take(MOST).map(|function| one(function, app)).collect();
    // Stable: within each group the most own time stays first.
    found.sort_by_key(|one| one.library);
    serde_json::json!({"slow": {"samples": samples.total, "functions": found}}).to_string()
}
