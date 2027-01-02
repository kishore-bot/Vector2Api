//! `pyproject.toml` and `requirements.lock`: the name of the app, and where each
//! package comes from. What is downloaded has a hash, or the build stops.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use toml::{Table, Value};

pub const LOCK: &str = "requirements.lock";
const FILE: &str = "pyproject.toml";
const ENGINE: &str = "vector2api";

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Project {
    pub name: String,
    pub version: String,
    /// The lines of each package, by its plain name. One that comes by address may
    /// have a line for each kind of computer.
    pub packages: BTreeMap<String, Vec<String>>,
    /// Those of `[dependency-groups] dev` only.
    pub dev: BTreeSet<String>,
    /// The packages that `requirements.lock` names.
    pub locked: BTreeSet<String>,
}

/// `Typing_Extensions` is `typing-extensions`.
pub fn plain_name(text: &str) -> String {
    let parts = text.split(['-', '_', '.']).filter(|part| !part.is_empty());
    parts.collect::<Vec<_>>().join("-").to_lowercase()
}

/// The name at the start of a requirement.
fn name_of(line: &str) -> String {
    let end = line.find(|c: char| !(c.is_ascii_alphanumeric() || "._-".contains(c))).unwrap_or(line.len());
    plain_name(&line[..end])
}

/// Whether the line names an address, and not only a version.
pub fn has_address(line: &str) -> bool {
    line.split(';').next().is_some_and(|head| head.contains('@'))
}

/// An address must be HTTPS and carry the hash of its file.
fn check_address(name: &str, line: &str) -> Result<(), String> {
    let address = line.split_once('@').map_or("", |(_, rest)| rest.trim()).split_whitespace().next().unwrap_or_default();
    let (place, mark) = address.split_once('#').unwrap_or((address, ""));
    let hash = mark.split('&').find_map(|part| part.strip_prefix("sha256=")).unwrap_or_default();
    // The second one is for tests on one computer.
    if !(place.starts_with("https://") || place.starts_with("http://127.0.0.1:")) {
        return Err(format!("{FILE}: {name} must come from an https:// address, or by its version from {LOCK} or wheels/"));
    }
    if hash.len() != 64 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(format!("{FILE}: the address of {name} has no hash. End it with #sha256= and the SHA-256 of the file"));
    }
    Ok(())
}

impl Project {
    /// # Errors
    /// A file is missing or wrong. The text says what to write.
    pub fn read(folder: &Path) -> Result<Self, String> {
        let text = |name: &str| match std::fs::read_to_string(folder.join(name)) {
            Ok(text) => Ok(Some(text)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!("cannot read {name}: {error}")),
        };
        let Some(own) = text(FILE)? else {
            return Err(format!("there is no {FILE} here. Run vector2 build in the folder of the app"));
        };
        Self::parse(&own, text(LOCK)?.as_deref())
    }

    fn parse(text: &str, lock: Option<&str>) -> Result<Self, String> {
        let table: Table = text.parse().map_err(|error: toml::de::Error| format!("{FILE} is not valid TOML: {}", error.message()))?;
        let project = table.get("project").and_then(Value::as_table).ok_or_else(|| format!("{FILE} has no [project]"))?;
        let word = |key: &str, more: &str| -> Result<String, String> {
            let text = project.get(key).and_then(Value::as_str).ok_or_else(|| format!("{FILE} [project] needs {key}: it is in the name of the package"))?;
            let good = text.len() <= 64
                && text.starts_with(|c: char| c.is_ascii_alphanumeric())
                && text.chars().all(|c| c.is_ascii_alphanumeric() || more.contains(c));
            good.then(|| text.to_owned()).ok_or_else(|| format!("{FILE} [project] {key}: use letters, digits and {more}, at most 64"))
        };
        let mut found = Self { name: plain_name(&word("name", "._-")?), version: word("version", "._+-")?, ..Self::default() };
        let lists = [
            (project.get("dependencies"), false),
            (table.get("dependency-groups").and_then(|groups| groups.get("dev")), true),
        ];
        for (list, dev) in lists {
            for line in list.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
                found.add(line.trim(), dev)?;
            }
        }
        for line in lock.unwrap_or_default().lines().map(str::trim) {
            if line.starts_with(|c: char| c.is_ascii_alphanumeric()) {
                let name = name_of(line);
                if name == ENGINE || name.starts_with("vector2api-") {
                    return Err(format!("{LOCK} names {name}. Take it out there: {FILE} says where it comes from"));
                }
                found.locked.insert(name);
            }
        }
        Ok(found)
    }

    fn add(&mut self, line: &str, dev: bool) -> Result<(), String> {
        let name = name_of(line);
        if name.is_empty() {
            return Err(format!("{FILE}: {line:?} names no package"));
        }
        if has_address(line) {
            check_address(&name, line)?;
        }
        if dev && !self.packages.contains_key(&name) {
            self.dev.insert(name.clone());
        }
        self.packages.entry(name).or_default().push(line.to_owned());
        Ok(())
    }

    /// The name of the package that holds the module.
    pub fn package_of(module: &str) -> String {
        format!("vector2api-{}", plain_name(module))
    }

    /// Libraries of the developer: neither the engine nor a module.
    pub fn libraries(&self) -> impl Iterator<Item = (&String, &Vec<String>)> {
        self.packages.iter().filter(|(name, _)| *name != ENGINE && !name.starts_with("vector2api-"))
    }

    /// The line of the engine, or the version that runs here.
    pub fn engine(&self, here: &str) -> String {
        match self.packages.get(ENGINE).and_then(|lines| lines.first()) {
            Some(line) => line.clone(),
            None => format!("{ENGINE}=={here}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn with(line: &str) -> Result<Project, String> {
        Project::parse(&format!("[project]\nname = \"My.Shop\"\nversion = \"1.4.0\"\ndependencies = ['{line}']\n"), None)
    }

    #[test]
    fn an_address_without_a_hash_or_without_https_is_refused() {
        let good = with(&format!("a @ https://x.org/a.whl#sha256={HASH} ; sys_platform == \"linux\"")).unwrap();
        assert_eq!((good.name.as_str(), good.version.as_str()), ("my-shop", "1.4.0"));
        for (line, says) in [
            ("a @ https://x.org/a.whl", "no hash"),
            ("a @ https://x.org/a.whl#sha256=abc", "no hash"),
            (&format!("a @ http://x.org/a.whl#sha256={HASH}"), "https://"),
            (&format!("a @ file:///tmp/a.whl#sha256={HASH}"), "https://"),
            (&format!("a @ git+https://x.org/a#sha256={HASH}"), "https://"),
            (&format!("a[x]@http://127.0.0.1.evil.org/a.whl#sha256={HASH}"), "https://"),
        ] {
            assert!(with(line).unwrap_err().contains(says), "{line}");
        }
    }

    #[test]
    fn a_name_that_could_leave_the_package_is_refused() {
        for (name, version) in [("../x", "1"), ("a b", "1"), ("a", "1/2"), ("a", "1;x"), ("a", "$(x)"), ("", "1"), ("a", "1\\n2")] {
            let text = format!("[project]\nname = \"{name}\"\nversion = \"{version}\"\n");
            assert!(Project::parse(&text, None).is_err(), "{text}");
        }
        assert!(Project::parse("[project]\nname = \"a\"\n", None).unwrap_err().contains("needs version"));
    }

    #[test]
    fn the_lock_names_libraries_and_never_the_engine() {
        let text = "[project]\nname = \"a\"\nversion = \"1\"\ndependencies = [\"Typing_Extensions>=4\", \"vector2api==2.0.0b3\"]\n[dependency-groups]\ndev = [\"pytest\"]\n";
        let lock = "# by uv\ntyping-extensions==4.1 \\\n    --hash=sha256:00\n    # via a\n";
        let found = Project::parse(text, Some(lock)).unwrap();
        assert_eq!(found.libraries().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["pytest", "typing-extensions"]);
        assert!(found.locked.contains("typing-extensions") && found.dev.contains("pytest") && found.locked.len() == 1);
        assert_eq!(found.engine("9"), "vector2api==2.0.0b3");
        assert!(Project::parse(text, Some("vector2api_csv==1 --hash=sha256:00\n")).unwrap_err().contains("names vector2api-csv"));
    }
}
