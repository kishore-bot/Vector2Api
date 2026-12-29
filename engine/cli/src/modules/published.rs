//! The files of the modules that belong to this release. A released engine has the
//! list in its package: one address, then the SHA-256 and the name of each wheel, as
//! `sha256sum` writes them. uv and pip refuse a file with another hash.
//!
//! The names `vector2api-NAME` are not all ours on the public index, so a module is
//! named by its address, never by its name alone.

use std::path::Path;

use super::env::dist_of;
use crate::edit::file;

pub const LIST: &str = "_modules.txt";

/// The end of a wheel name, and for which computers it is. Empty: for all.
const SYSTEMS: [(&str, &str); 3] = [
    ("-any.whl", ""),
    ("win_amd64.whl", "sys_platform == 'win32' and platform_machine == 'AMD64'"),
    ("_x86_64.whl", "sys_platform == 'linux' and platform_machine == 'x86_64'"),
];

/// The place of this computer in `SYSTEMS`.
const HERE: usize = if cfg!(windows) { 1 } else { 2 };

#[derive(Debug, PartialEq, Eq)]
struct Wheel {
    name: String,
    version: String,
    system: usize,
    /// `ADDRESS#sha256=HASH`.
    address: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Published {
    wheels: Vec<Wheel>,
}

impl Published {
    /// The list in the `vector2` folder. `None`: this engine is not a released one.
    ///
    /// # Errors
    /// The list is there and cannot be read, or a line of it is wrong.
    pub fn read(package: &Path) -> Result<Option<Self>, String> {
        let text = file::read_optional(&package.join(LIST))?;
        text.map(|text| Self::parse(&text)).transpose()
    }

    fn parse(text: &str) -> Result<Self, String> {
        let wrong = |line: &str| format!("the list of the modules of this release is damaged ({line:?}). Install vector2api again");
        let mut lines = text.lines();
        let base = lines.next().unwrap_or_default();
        // The second one is for tests on one computer.
        let good = base.starts_with("https://") || base.starts_with("http://127.0.0.1:");
        if !good || !base.ends_with('/') || base.contains(|c: char| c.is_whitespace() || "'\"#\\".contains(c)) {
            return Err(wrong(base));
        }
        let mut wheels = Vec::new();
        for line in lines.filter(|line| !line.is_empty()) {
            wheels.push(Self::wheel(base, line).ok_or_else(|| wrong(line))?);
        }
        Ok(Self { wheels })
    }

    fn wheel(base: &str, line: &str) -> Option<Wheel> {
        let (hash, file) = line.split_once("  ")?;
        let hex = |c: char| c.is_ascii_digit() || ('a'..='f').contains(&c);
        let plain = |c: char| c.is_ascii_alphanumeric() || "._-+".contains(c);
        if hash.len() != 64 || !hash.chars().all(hex) || !file.chars().all(plain) {
            return None;
        }
        let mut parts = file.split('-');
        let name = parts.next()?.strip_prefix("vector2api_")?.to_owned();
        let version = parts.next()?.to_owned();
        let system = SYSTEMS.iter().position(|(end, _)| file.ends_with(end))?;
        Some(Wheel { name, version, system, address: format!("{base}{file}#sha256={hash}") })
    }

    fn of<'a>(&'a self, name: &str) -> impl Iterator<Item = &'a Wheel> {
        let name = name.replace('-', "_");
        self.wheels.iter().filter(move |wheel| wheel.name == name)
    }

    /// The version of the module, when it has a file for this computer.
    pub fn version(&self, name: &str) -> Option<&str> {
        self.of(name).find(|wheel| wheel.system == 0 || wheel.system == HERE).map(|wheel| wheel.version.as_str())
    }

    /// What uv or pip is given to install the module here.
    ///
    /// # Errors
    /// The release has no file of it for this computer.
    pub fn here(&self, name: &str) -> Result<String, String> {
        let found = self.of(name).find(|wheel| wheel.system == 0 || wheel.system == HERE);
        let wheel = found.ok_or_else(|| format!("{name} has no file for this computer in this release"))?;
        Ok(format!("{} @ {}", dist_of(name), wheel.address))
    }

    /// The lines for `pyproject.toml`: one for each kind of computer, so the same
    /// file works on all of them.
    pub fn lines(&self, name: &str) -> Vec<String> {
        self.of(name)
            .map(|wheel| match SYSTEMS[wheel.system].1 {
                "" => format!("{} @ {}", dist_of(name), wheel.address),
                when => format!("{} @ {} ; {when}", dist_of(name), wheel.address),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::{HERE, Published};
    use crate::modules::env::is_dep_of;

    const HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn list(files: &[&str]) -> String {
        let lines: String = files.iter().map(|file| format!("{HASH}  {file}\n")).collect();
        format!("https://example.org/v2/\n{lines}")
    }

    #[test]
    fn a_module_is_named_by_its_address_for_each_system() {
        let text = list(&[
            "vector2api_db-2.0.0b1-py3-none-any.whl",
            "vector2api_mcp_client-2.0.0b1-py3-none-win_amd64.whl",
            "vector2api_mcp_client-2.0.0b1-py3-none-manylinux_2_28_x86_64.whl",
        ]);
        let found = Published::parse(&text).unwrap();
        assert_eq!(found.version("db"), Some("2.0.0b1"));
        assert_eq!(found.lines("db"), [format!("vector2api-db @ https://example.org/v2/vector2api_db-2.0.0b1-py3-none-any.whl#sha256={HASH}")]);
        let lines = found.lines("mcp_client");
        assert_eq!(lines.len(), 2);
        assert!(lines[0].ends_with("; sys_platform == 'win32' and platform_machine == 'AMD64'"), "{lines:?}");
        assert!(lines.iter().all(|line| is_dep_of(line, "mcp_client") && !line.contains('"')));
        let here = found.here("mcp_client").unwrap();
        assert!(here.contains(if HERE == 1 { "win_amd64" } else { "manylinux" }) && !here.contains(';'));
        assert!(found.here("kafka").is_err() && found.version("kafka").is_none() && found.lines("kafka").is_empty());
    }

    #[test]
    fn a_damaged_list_is_an_error_and_never_an_empty_one() {
        let good = "vector2api_db-2.0.0b1-py3-none-any.whl";
        for bad in [
            String::new(),
            format!("http://example.org/\n{HASH}  {good}\n"),
            format!("https://example.org\n{HASH}  {good}\n"),
            format!("https://example.org/\nabc  {good}\n"),
            format!("https://example.org/\n{HASH} {good}\n"),
            list(&["vector2api_db-2.0.0b1-py3-none-any.whl\" ; x"]),
            list(&["other_db-2.0.0b1-py3-none-any.whl"]),
            list(&["vector2api_db-2.0.0b1.tar.gz"]),
        ] {
            assert!(Published::parse(&bad).is_err(), "{bad}");
        }
    }
}
