//! The exact versions of a project, read from the first source that is there:
//! `uv.lock`, `pylock.toml`, `requirements.txt`, then what `.venv` holds. Only
//! a package that comes from the public index is ever asked about.

use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use toml::{Table, Value};

const FILE_LIMIT: u64 = 16 * 1024 * 1024;
pub(crate) const MOST_PACKAGES: usize = 10_000;
const PUBLIC: &str = "https://pypi.org/simple";
const PUBLIC_FILES: &str = "https://files.pythonhosted.org/";

/// A name in its normal form, and a version.
pub(crate) type Package = (String, String);

#[derive(Debug, Default)]
pub(crate) struct Project {
    /// Where the versions were read.
    pub from: &'static str,
    pub public: BTreeSet<Package>,
    /// Not from the public index: named, never sent.
    pub private: BTreeSet<String>,
    /// Lines and entries without an exact version: the audit is not complete.
    pub unclear: Vec<String>,
}

pub(crate) fn read(folder: &Path) -> Result<Project, String> {
    let mut project = if folder.join("uv.lock").is_file() {
        uv_lock(&folder.join("uv.lock"))?
    } else if folder.join("pylock.toml").is_file() {
        pylock(&folder.join("pylock.toml"))?
    } else if folder.join("requirements.txt").is_file() {
        requirements(&text(&folder.join("requirements.txt"))?)
    } else if folder.join(".venv").is_dir() {
        installed(&folder.join(".venv"))?
    } else {
        return Err("no uv.lock, pylock.toml, requirements.txt or .venv here. Run `uv lock` in the \
                    folder of the app, or give --app FILE"
            .into());
    };
    if project.public.len() > MOST_PACKAGES {
        return Err(format!("more than {MOST_PACKAGES} packages. Audit each part of the project alone"));
    }
    project.unclear.sort();
    Ok(project)
}

pub(super) fn text(path: &Path) -> Result<String, String> {
    let shown = path.display();
    let file = fs::File::open(path).map_err(|error| format!("cannot read {shown}: {error}"))?;
    let mut text = String::new();
    file.take(FILE_LIMIT + 1)
        .read_to_string(&mut text)
        .map_err(|error| format!("cannot read {shown}: {error}"))?;
    if text.len() as u64 > FILE_LIMIT {
        return Err(format!("{shown} is larger than {} MiB", FILE_LIMIT >> 20));
    }
    Ok(text)
}

fn table(path: &Path) -> Result<Table, String> {
    text(path)?
        .parse()
        .map_err(|_| format!("{} is not valid TOML. Make it again", path.display()))
}

impl Project {
    /// Takes one pinned package, or says why it cannot be asked about.
    fn take(&mut self, name: &str, version: &str) {
        let name = normal(name);
        let plain = |text: &str, extra: &str| {
            !text.is_empty()
                && text.len() <= 128
                && text.bytes().all(|b| b.is_ascii_alphanumeric() || extra.as_bytes().contains(&b))
        };
        if plain(&name, "-") && plain(version, "_.+!-") {
            self.public.insert((name, version.to_owned()));
        } else {
            // Not said: it may be an address with a login in it.
            self.unclear.push("a package has a name or version that is not plain".to_owned());
        }
    }
}

/// PEP 503: lowercase, and `-`, `_`, `.` are one `-`.
fn normal(name: &str) -> String {
    let parts = name.split(['-', '_', '.']).filter(|part| !part.is_empty());
    parts.collect::<Vec<_>>().join("-").to_ascii_lowercase()
}

fn string<'a>(table: &'a Table, key: &str) -> Option<&'a str> {
    table.get(key).and_then(Value::as_str)
}

fn entries<'a>(table: &'a Table, key: &str, path: &Path) -> Result<Vec<&'a Table>, String> {
    let damaged = || format!("{} has no list of packages. Make it again", path.display());
    let list = table.get(key).and_then(Value::as_array).ok_or_else(damaged)?;
    list.iter().map(|item| item.as_table().ok_or_else(damaged)).collect()
}

fn uv_lock(path: &Path) -> Result<Project, String> {
    let lock = table(path)?;
    let mut project = Project { from: "uv.lock", ..Project::default() };
    for item in entries(&lock, "package", path)? {
        let name = string(item, "name").ok_or("uv.lock has a package without a name")?;
        let source = item.get("source").and_then(Value::as_table);
        // The project itself. Any other folder is named as not checked.
        if source.is_some_and(|s| string(s, "virtual").or_else(|| string(s, "editable")) == Some(".")) {
            continue;
        }
        let registry = source.and_then(|s| string(s, "registry"));
        match (registry.map(|url| url.trim_end_matches('/')), string(item, "version")) {
            (Some(PUBLIC), Some(version)) => project.take(name, version),
            _ => {
                project.private.insert(normal(name));
            }
        }
    }
    Ok(project)
}

fn pylock(path: &Path) -> Result<Project, String> {
    let lock = table(path)?;
    let mut project = Project { from: "pylock.toml", ..Project::default() };
    for item in entries(&lock, "packages", path)? {
        let name = string(item, "name").ok_or("pylock.toml has a package without a name")?;
        let public = match string(item, "index") {
            Some(index) => index.trim_end_matches('/') == PUBLIC,
            None => public_files(item),
        };
        match string(item, "version") {
            Some(version) if public => project.take(name, version),
            _ => {
                project.private.insert(normal(name));
            }
        }
    }
    Ok(project)
}

/// Without an index: every file must be on the file server of the public index.
fn public_files(item: &Table) -> bool {
    let wheels = item.get("wheels").and_then(Value::as_array).into_iter().flatten();
    let mut files = wheels.chain(item.get("sdist")).peekable();
    files.peek().is_some()
        && files.all(|file| {
            let url = file.as_table().and_then(|file| string(file, "url"));
            url.is_some_and(|url| url.starts_with(PUBLIC_FILES))
        })
}

fn requirements(text: &str) -> Project {
    let mut project = Project { from: "requirements.txt", ..Project::default() };
    // A line that ends with `\` goes on, as before `--hash`.
    let joined = text.replace("\\\r\n", " ").replace("\\\n", " ");
    for line in joined.lines() {
        let line = line.split(" #").next().unwrap_or_default().trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("--hash") {
            continue;
        }
        if line.starts_with('-') {
            // Another index makes every name below doubtful.
            let public_index = ["--index-url", "-i"].iter().any(|option| {
                let value = line.strip_prefix(option).map(|v| v.trim_start_matches([' ', '=']));
                value.is_some_and(|url| url.trim_end_matches('/') == PUBLIC)
            });
            if !public_index {
                // Only the option is said: its value may hold a password.
                let option = line.split([' ', '=']).next().unwrap_or_default();
                project.unclear.push(format!("the option {option} is not followed"));
                if option.contains("index") || option == "-i" || option == "--find-links" || option == "-f" {
                    project.from = "requirements.txt with another index";
                }
            }
            continue;
        }
        let spec = line.split(';').next().unwrap_or_default();
        let spec = spec.split(" --").next().unwrap_or_default().trim();
        match spec.split_once("==") {
            Some((name, version)) if !version.contains(['*', ',', '=']) => {
                let name = name.split('[').next().unwrap_or_default().trim();
                project.take(name, version.trim());
            }
            _ => {
                let name: String = spec.chars().take_while(|c| c.is_ascii_alphanumeric() || "-_.".contains(*c)).collect();
                project.unclear.push(format!("a line has no exact version: {name}"));
            }
        }
    }
    if project.from != "requirements.txt" {
        project.private.extend(std::mem::take(&mut project.public).into_iter().map(|(name, _)| name));
    }
    project
}

fn site_packages(venv: &Path) -> Vec<PathBuf> {
    let mut found = vec![venv.join("Lib").join("site-packages")];
    for lib in ["lib", "lib64"] {
        let versions = fs::read_dir(venv.join(lib)).into_iter().flatten().flatten();
        found.extend(versions.map(|one| one.path().join("site-packages")));
    }
    found.retain(|path| path.is_dir());
    found
}

fn installed(venv: &Path) -> Result<Project, String> {
    let mut project = Project { from: ".venv", ..Project::default() };
    for site in site_packages(venv) {
        let folders = fs::read_dir(&site).map_err(|error| format!("cannot read {}: {error}", site.display()))?;
        for folder in folders {
            let folder = folder.map_err(|error| format!("cannot read {}: {error}", site.display()))?.path();
            if folder.extension().is_none_or(|end| end != "dist-info") {
                continue;
            }
            let shown = folder.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let Ok(metadata) = text(&folder.join("METADATA")) else {
                project.unclear.push(format!("{shown} has no readable METADATA"));
                continue;
            };
            // The head ends at the first empty line.
            let head = |key: &str| {
                let mut lines = metadata.lines().take_while(|line| !line.is_empty());
                lines.find_map(|line| line.strip_prefix(key)).map(str::trim)
            };
            let (Some(name), Some(version)) = (head("Name:"), head("Version:")) else {
                project.unclear.push(format!("{shown} names no package or version"));
                continue;
            };
            // Written by the installer when it did not come from an index.
            if folder.join("direct_url.json").is_file() {
                project.private.insert(normal(name));
            } else {
                project.take(name, version);
            }
        }
    }
    Ok(project)
}
