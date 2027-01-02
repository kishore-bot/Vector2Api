//! Reads every `modules/**/module.toml` and writes `catalog.rs` into OUT_DIR.
//! The list is sorted, so the output does not change when the file system
//! lists the folders in another order. A broken file stops the build and says
//! which file it is.

use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("..")
        .join("..")
        .join("modules");
    println!("cargo:rerun-if-changed={}", root.display());
    let mut files = Vec::new();
    collect(&root, &root, &mut files);
    files.sort();
    check_program_names(&files);
    let mut rows: Vec<(String, String)> = Vec::new();
    for (folder, file) in &files {
        let text = fs::read_to_string(file)
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", file.display()));
        rows.push((sort_key(&text, file), row(&text, folder, file)));
    }
    rows.sort();
    let mut out = String::from("pub static MODULES: &[Module] = &[\n");
    for (_, line) in &rows {
        out.push_str(line);
    }
    out.push_str("];\n");
    let target = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("catalog.rs");
    fs::write(target, out).expect("cannot write catalog.rs");
}

/// Every folder and every module.toml, so that a change of either reruns the build.
fn collect(root: &Path, dir: &Path, files: &mut Vec<(String, PathBuf)>) {
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", dir.display()))
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect(root, &path, files);
        } else if path.file_name().is_some_and(|name| name == "module.toml") {
            println!("cargo:rerun-if-changed={}", path.display());
            let folder = dir.strip_prefix(root).unwrap_or(dir);
            let folder = folder.to_string_lossy().replace('\\', "/");
            files.push((folder, path));
        }
    }
}

fn module_table(text: &str, file: &Path) -> toml::Table {
    let table: toml::Table = text
        .parse()
        .unwrap_or_else(|error| panic!("{} is not valid TOML: {error}", file.display()));
    match table.get("module").and_then(|value| value.as_table()) {
        Some(module) => module.clone(),
        None => panic!("{} needs a [module] table", file.display()),
    }
}

fn sort_key(text: &str, file: &Path) -> String {
    let module = module_table(text, file);
    let key = module
        .get("name")
        .or_else(|| module.get("part"))
        .and_then(|value| value.as_str())
        .unwrap_or("");
    key.to_string()
}

fn strings(module: &toml::Table, key: &str, file: &Path) -> Vec<String> {
    let Some(value) = module.get(key) else {
        return Vec::new();
    };
    let Some(items) = value.as_array() else {
        panic!("{}: {key} must be a list of strings", file.display());
    };
    items
        .iter()
        .map(|item| {
            item.as_str()
                .unwrap_or_else(|| panic!("{}: {key} must be a list of strings", file.display()))
                .to_string()
        })
        .collect()
}

fn row(text: &str, folder: &str, file: &Path) -> String {
    let module = module_table(text, file);
    let text_of = |key: &str| -> Option<String> {
        module.get(key).map(|value| {
            value
                .as_str()
                .unwrap_or_else(|| panic!("{}: {key} must be a string", file.display()))
                .to_string()
        })
    };
    let name = text_of("name");
    let part = text_of("part");
    if name.is_some() == part.is_some() {
        panic!("{}: set exactly one of name or part", file.display());
    }
    let about = text_of("about")
        .unwrap_or_else(|| panic!("{}: about is missing", file.display()));
    let state = match text_of("state").as_deref() {
        Some("planned") => "State::Planned",
        Some("trial") => "State::Trial",
        Some("ready") => "State::Ready",
        _ => panic!("{}: state must be planned, trial or ready", file.display()),
    };
    let needs = strings(&module, "needs", file);
    let gives = strings(&module, "gives", file);
    let quote = |items: &[String]| -> String {
        let inner: Vec<String> = items.iter().map(|item| format!("{item:?}")).collect();
        format!("&[{}]", inner.join(", "))
    };
    let option = |value: &Option<String>| match value {
        Some(text) => format!("Some({text:?})"),
        None => "None".to_string(),
    };
    format!(
        "    Module {{ name: {}, part: {}, about: {:?}, state: {state}, needs: {}, gives: {}, folder: {:?}, commands: {}, programs: {} }},\n",
        option(&name),
        option(&part),
        about,
        quote(&needs),
        quote(&gives),
        folder,
        commands(text, file),
        programs(text, file),
    )
}

/// The words of `vector2`, as `RESERVED` of the loader and `args.rs` have them.
const ENGINE_WORDS: [&str; 19] = [
    "_child", "advise", "audit", "call", "check", "dev", "doctor", "explain", "help", "info", "install", "join", "list", "new",
    "remove", "run", "secrets", "split", "update",
];

/// The text of `key` in every table of `list`.
fn words_of(text: &str, list: &str, key: &str, file: &Path) -> Vec<String> {
    let root: toml::Table = text
        .parse()
        .unwrap_or_else(|error| panic!("{} is not valid TOML: {error}", file.display()));
    let tables = root.get(list).and_then(|value| value.as_array()).cloned().unwrap_or_default();
    let word = |table: &toml::Value| table.get(key).and_then(|value| value.as_str()).map(str::to_owned);
    tables.iter().filter_map(word).collect()
}

/// A program name must not be a word of `vector2`, of a command or of another program.
fn check_program_names(files: &[(String, PathBuf)]) {
    let texts: Vec<(String, &PathBuf)> = files
        .iter()
        .map(|(_, file)| (fs::read_to_string(file).unwrap_or_default(), file))
        .collect();
    let commands: Vec<String> =
        texts.iter().flat_map(|(text, file)| words_of(text, "commands", "name", file)).collect();
    let mut seen: Vec<String> = Vec::new();
    for (text, file) in &texts {
        for name in words_of(text, "programs", "name", file) {
            if ENGINE_WORDS.contains(&name.as_str()) || commands.contains(&name) || seen.contains(&name) {
                panic!("{}: the program name {name} is taken by vector2, a command or another program", file.display());
            }
            seen.push(name);
        }
    }
}

/// The `[[programs]]` of the module, as a list of `ModuleProgram`.
fn programs(text: &str, file: &Path) -> String {
    let names = words_of(text, "programs", "name", file);
    let abouts = words_of(text, "programs", "about", file);
    let programs = words_of(text, "programs", "program", file);
    if abouts.len() != names.len() || programs.len() != names.len() {
        panic!("{}: each [[programs]] needs name, about and program as texts", file.display());
    }
    let rows = names.iter().zip(&abouts).zip(&programs).map(|((name, about), program)| {
        format!("ModuleProgram {{ name: {name:?}, about: {about:?}, program: {program:?} }}, ")
    });
    format!("&[{}]", rows.collect::<String>())
}

/// The `[[commands]]` of the module, as a list of `ModuleCommand`. The engine checks
/// the words when it loads the module; here only the shape is read.
fn commands(text: &str, file: &Path) -> String {
    let root: toml::Table = text
        .parse()
        .unwrap_or_else(|error| panic!("{} is not valid TOML: {error}", file.display()));
    let Some(value) = root.get("commands") else {
        return "&[]".to_string();
    };
    let tables = value
        .as_array()
        .unwrap_or_else(|| panic!("{}: commands must be [[commands]] tables", file.display()));
    let mut out = String::from("&[");
    for item in tables {
        let table = item
            .as_table()
            .unwrap_or_else(|| panic!("{}: each [[commands]] must be a table", file.display()));
        let text_of = |key: &str| -> String {
            table
                .get(key)
                .and_then(|value| value.as_str())
                .unwrap_or_else(|| panic!("{}: [[commands]] needs {key} as a text", file.display()))
                .to_string()
        };
        let entry = match table.get("entry").and_then(|value| value.as_str()) {
            Some(option) => format!("Some({option:?})"),
            None => "None".to_string(),
        };
        let dev: Vec<String> = table
            .get("dev")
            .and_then(|value| value.as_array())
            .map(|items| items.iter().filter_map(|item| item.as_str()).map(|word| format!("{word:?}")).collect())
            .unwrap_or_default();
        let needs = match table.get("needs").and_then(|value| value.as_str()) {
            Some(text) => format!("Some({text:?})"),
            None => "None".to_string(),
        };
        out.push_str(&format!(
            "ModuleCommand {{ name: {:?}, about: {:?}, service: {:?}, entry: {entry}, dev: &[{}], needs: {needs} }}, ",
            text_of("name"),
            text_of("about"),
            text_of("service"),
            dev.join(", "),
        ));
    }
    out.push(']');
    out
}
