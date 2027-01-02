//! The engine, the modules in use and the libraries, put in by uv. No source is ever
//! built, and a file from the network comes only with its hash.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use super::{Stage, remove};
use crate::environment::{Environment, TOOLS};
use crate::platform::Platform;
use crate::project::{LOCK, Project, has_address, plain_name};
use crate::tools;

pub struct Asked<'a> {
    pub folder: &'a Path,
    pub project: &'a Project,
    pub environment: &'a Environment,
    pub platform: Platform,
    /// The modules that go in, with what they need.
    pub modules: &'a BTreeSet<String>,
    pub uvloop: bool,
    pub dev: bool,
}

/// One installed package, as its `METADATA` says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Installed {
    pub name: String,
    pub version: String,
    pub license: String,
    /// The packages it always needs.
    pub needs: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Outcome {
    pub packages: Vec<Installed>,
    /// Libraries of `wheels/`. Nobody said their hash.
    pub unproven: Vec<String>,
    /// Packages of the dev group that are not locked: they stay out.
    pub skipped: Vec<String>,
    /// The newest glibc that a file asks for, above 2.28, or that is not known.
    pub glibc: Option<String>,
}

/// How a set of packages is found.
#[derive(Clone, Copy, PartialEq, Eq)]
enum From {
    /// By address, each with its hash.
    Address,
    /// From `wheels/` of the app.
    Folder,
    /// From the index, and every file has a hash in the list.
    Index,
}

struct Installer<'a> {
    asked: &'a Asked<'a>,
    temp: &'a Path,
    site: PathBuf,
}

/// # Errors
/// A package has no hash, no ready file for the server, or a need that nobody names.
pub fn add(stage: &Stage, temp: &Path, asked: &Asked) -> Result<Outcome, String> {
    let installer = Installer { asked, temp, site: temp.join("site") };
    let mut outcome = Outcome::default();
    installer.libraries(&mut outcome)?;
    installer.own(&mut outcome)?;
    installer.move_to(stage)?;
    let site = stage.at(&format!("{}/site-packages", asked.platform.library(asked.environment.short())));
    outcome.packages = installed(&site)?;
    needs_are_there(&outcome.packages)?;
    outcome.glibc = glibc(&site)?;
    for name in asked.modules.iter().filter(|name| TOOLS.contains(&name.as_str()) && !asked.dev) {
        let from = asked.environment.package.join(name).join("module.toml");
        let text = fs::read(&from).map_err(|error| format!("cannot read {}: {error}", from.display()))?;
        let to = site.join("vector2").join(name);
        fs::create_dir_all(&to).and_then(|()| fs::write(to.join("module.toml"), text)).map_err(|error| error.to_string())?;
    }
    Ok(outcome)
}

impl Installer<'_> {
    fn wheels(&self) -> PathBuf {
        self.asked.folder.join("wheels")
    }

    /// Whether `wheels/` has a file of the package.
    fn has_wheel(&self, name: &str) -> bool {
        let files = fs::read_dir(self.wheels()).into_iter().flatten().flatten();
        files.filter_map(|one| one.file_name().into_string().ok()).any(|file| {
            file.ends_with(".whl") && file.split('-').next().is_some_and(|start| plain_name(start) == name)
        })
    }

    /// The libraries of the developer: the lock, then what comes by address or from `wheels/`.
    fn libraries(&self, outcome: &mut Outcome) -> Result<(), String> {
        let project = self.asked.project;
        if !project.locked.is_empty() {
            self.install(From::Index, &self.asked.folder.join(LOCK))?;
        }
        let (mut by_address, mut from_folder) = (Vec::new(), Vec::new());
        for (name, lines) in project.libraries().filter(|(name, _)| !project.locked.contains(*name)) {
            if project.dev.contains(name) && !self.asked.dev {
                continue;
            }
            if lines.iter().any(|line| has_address(line)) {
                by_address.extend(lines.iter().cloned());
            } else if self.has_wheel(name) {
                from_folder.extend(lines.iter().cloned());
                outcome.unproven.push(name.clone());
            } else if project.dev.contains(name) {
                outcome.skipped.push(name.clone());
            } else {
                return Err(format!(
                    "pyproject.toml names {name}, and {LOCK} has no hash for it. List your libraries in requirements.in, then:\n  \
                     uv pip compile requirements.in --generate-hashes --only-binary :all: --python-version {} --python-platform {} -o {LOCK}",
                    self.asked.environment.short(),
                    self.asked.platform.wheels()
                ));
            }
        }
        self.install_lines(From::Address, "addresses", &by_address)?;
        self.install_lines(From::Folder, "folder", &from_folder)
    }

    /// The engine and the modules in use.
    fn own(&self, outcome: &mut Outcome) -> Result<(), String> {
        let asked = self.asked;
        let engine = asked.project.engine(&asked.environment.engine);
        let (mut by_address, mut from_folder, mut from_index) = (Vec::new(), Vec::new(), Vec::new());
        if has_address(&engine) {
            by_address.push(engine);
        } else if self.has_wheel("vector2api") {
            from_folder.push(engine);
        } else {
            from_index.push(engine);
        }
        for module in asked.modules.iter().filter(|name| asked.dev || !TOOLS.contains(&name.as_str())) {
            let name = Project::package_of(module);
            match asked.project.packages.get(&name) {
                Some(lines) if lines.iter().any(|line| has_address(line)) => by_address.extend(lines.iter().cloned()),
                Some(lines) if self.has_wheel(&name) => from_folder.extend(lines.iter().cloned()),
                Some(_) => {
                    return Err(format!(
                        "pyproject.toml names {name} without an address. Put its wheel for {} into the folder wheels/, \
                         or run: vector2 remove {module}, then vector2 install {module}",
                        asked.platform.name()
                    ));
                }
                None => return Err(format!("the module {module} is in use, but pyproject.toml does not name it. Run: vector2 install {module}")),
            }
        }
        self.install_lines(From::Address, "own-addresses", &by_address)?;
        self.install_lines(From::Folder, "own-folder", &from_folder)?;
        self.index(&from_index)?;
        if asked.uvloop && asked.platform == Platform::Linux && !asked.project.locked.contains("uvloop") {
            let line = self.uvloop()?;
            match self.has_wheel("uvloop") {
                true => {
                    outcome.unproven.push("uvloop".into());
                    self.install_lines(From::Folder, "uvloop", &[line])?;
                }
                false => self.index(&[line])?,
            }
        }
        Ok(())
    }

    /// The uvloop that this engine is made for.
    fn uvloop(&self) -> Result<String, String> {
        let engine = installed(&self.site)?.into_iter().find(|one| one.name == "vector2api").unwrap_or_default();
        let text = fs::read_to_string(self.site.join(format!("vector2api-{}.dist-info/METADATA", engine.version))).unwrap_or_default();
        let line = text.lines().filter_map(|line| line.strip_prefix("Requires-Dist: ")).find(|line| line.starts_with("uvloop=="));
        let line = line.and_then(|line| line.split(';').next()).ok_or("[server] loop is uvloop, and this engine names none")?;
        Ok(line.trim().to_owned())
    }

    /// A package of a fixed version from the index, whose hashes are asked first. The
    /// name must be ours or the one of the engine.
    fn index(&self, lines: &[String]) -> Result<(), String> {
        for line in lines {
            if !line.contains("==") {
                return Err(format!("pyproject.toml must name one version of the engine, such as {line}==2.0.0"));
            }
        }
        if lines.is_empty() {
            return Ok(());
        }
        let list = self.list("index", lines)?;
        let hashed = list.with_extension("locked");
        let mut uv = tools::uv(&["pip", "compile", "--no-deps", "--generate-hashes", "--only-binary", ":all:", "--no-header", "--no-annotate"]);
        uv.args(["--python-platform", self.asked.platform.wheels(), "--python-version", &self.asked.environment.version]);
        uv.arg("--python").arg(&self.asked.environment.python).arg("-o").arg(&hashed).arg(&list);
        tools::output(&mut uv).map_err(|why| format!("{} could not be found. Without a network put its wheel into wheels/.\n{why}", lines.join(", ")))?;
        self.install(From::Index, &hashed)
    }

    fn list(&self, name: &str, lines: &[String]) -> Result<PathBuf, String> {
        let path = self.temp.join(format!("{name}.txt"));
        fs::write(&path, lines.join("\n") + "\n").map_err(|error| format!("cannot write {}: {error}", path.display()))?;
        Ok(path)
    }

    fn install_lines(&self, from: From, name: &str, lines: &[String]) -> Result<(), String> {
        if lines.is_empty() {
            return Ok(());
        }
        self.install(from, &self.list(name, lines)?)
    }

    fn install(&self, from: From, list: &Path) -> Result<(), String> {
        let asked = self.asked;
        let mut uv = tools::uv(&["pip", "install", "--no-deps", "--only-binary", ":all:", "--link-mode", "copy"]);
        uv.arg("--target").arg(&self.site).arg("--python").arg(&asked.environment.python);
        // A file that was made on this computer may ask for its newer glibc, which
        // `glibc` below then says. Everything else must run on every server.
        if from != From::Folder || Platform::here() != Some(asked.platform) {
            uv.args(["--python-platform", asked.platform.wheels()]);
        }
        match from {
            From::Address => drop(uv.arg("--no-index")),
            // uv knows a file of a folder by its version: without this, a wheel that was
            // made again with the same version would be the old one.
            From::Folder => drop(uv.args(["--no-cache", "--no-index", "--find-links"]).arg(self.wheels())),
            From::Index => drop(uv.arg("--require-hashes")),
        }
        uv.arg("-r").arg(list).current_dir(asked.folder);
        tools::output(&mut uv).map(drop).map_err(|why| {
            format!(
                "a package could not be put in for {} with Python {}. vector2 build compiles nothing: each one needs a ready file (a wheel).\n{why}",
                asked.platform.name(),
                asked.environment.short()
            )
        })
    }

    /// Moves everything to its place: programs of modules beside Python. Other
    /// programs name the Python of this computer in their first line, so they stay out.
    fn move_to(&self, stage: &Stage) -> Result<(), String> {
        let asked = self.asked;
        for folder in ["bin", "Scripts"] {
            let from = self.site.join(folder);
            for entry in fs::read_dir(&from).into_iter().flatten().flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with("v2-") {
                    fs::rename(entry.path(), stage.at(asked.platform.programs()).join(&name)).map_err(|error| format!("cannot move {name}: {error}"))?;
                }
            }
            remove(&from)?;
        }
        let site = stage.at(&format!("{}/site-packages", asked.platform.library(asked.environment.short())));
        remove(&site)?;
        fs::rename(&self.site, &site).map_err(|error| format!("cannot move the packages: {error}"))?;
        for entry in fs::read_dir(&site).map_err(|error| error.to_string())?.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                remove(&entry.path())?;
            } else if name.ends_with(".dist-info") {
                // They name folders of this computer, or files that moved.
                for one in ["RECORD", "INSTALLER", "REQUESTED", "direct_url.json", "uv_cache.json", "uv_build.json"] {
                    remove(&entry.path().join(one))?;
                }
            }
        }
        Ok(())
    }
}

/// The folders `NAME-VERSION.dist-info` of `site`.
fn dist_infos(site: &Path) -> Result<Vec<PathBuf>, String> {
    let entries = fs::read_dir(site).map_err(|error| format!("cannot read {}: {error}", site.display()))?;
    let mut found: Vec<PathBuf> = entries.flatten().map(|one| one.path()).filter(|path| path.extension().is_some_and(|end| end == "dist-info")).collect();
    found.sort();
    Ok(found)
}

fn installed(site: &Path) -> Result<Vec<Installed>, String> {
    dist_infos(site)?.iter().map(|folder| Ok(about(&fs::read_to_string(folder.join("METADATA")).map_err(|error| format!("{}: {error}", folder.display()))?))).collect()
}

/// Reads the head of a `METADATA`.
fn about(text: &str) -> Installed {
    let head = text.split("\n\n").next().unwrap_or_default();
    let mut found = Installed::default();
    let mut old_license = String::new();
    for (key, value) in head.lines().filter_map(|line| line.split_once(": ")) {
        match key {
            "Name" => found.name = plain_name(value),
            "Version" => found.version = value.trim().to_owned(),
            "License-Expression" => found.license = value.trim().to_owned(),
            "License" if value.len() < 64 => old_license = value.trim().to_owned(),
            // A need with a condition is not judged here.
            "Requires-Dist" if !value.contains(';') => {
                let end = value.find(|c: char| !(c.is_ascii_alphanumeric() || "._-".contains(c))).unwrap_or(value.len());
                found.needs.push(plain_name(&value[..end]));
            }
            _ => {}
        }
    }
    if found.license.is_empty() {
        found.license = old_license;
    }
    found
}

/// # Errors
/// A package needs one that is not there.
fn needs_are_there(all: &[Installed]) -> Result<(), String> {
    for one in all {
        if let Some(need) = one.needs.iter().find(|need| !all.iter().any(|other| other.name == **need)) {
            let advice = match need.strip_prefix("vector2api-") {
                Some(module) => format!("Run: vector2 install {module}"),
                None => format!("Make {LOCK} again with uv pip compile, which finds all of them"),
            };
            return Err(format!("{} needs {need}, which nothing brings. {advice}", one.name));
        }
    }
    Ok(())
}

/// The newest glibc above 2.28 that a wheel was made for. uv took those for 2.28 or
/// older from the network; only files of `wheels/` can ask for more.
fn glibc(site: &Path) -> Result<Option<String>, String> {
    let mut most: BTreeMap<u32, String> = BTreeMap::new();
    for folder in dist_infos(site)? {
        let text = fs::read_to_string(folder.join("WHEEL")).unwrap_or_default();
        let least = |tag: &str| {
            let platform = tag.rsplit('-').next().unwrap_or_default();
            let rest = platform.strip_prefix("manylinux_2_").and_then(|rest| rest.split('_').next()).and_then(|minor| minor.parse().ok());
            // `linux_x86_64` names no glibc: as new as this computer.
            rest.or_else(|| platform.starts_with("linux_").then_some(u32::MAX)).unwrap_or(0)
        };
        // A wheel with several tags runs where the oldest one does.
        if let Some(needs) = text.lines().filter_map(|line| line.strip_prefix("Tag: ")).map(least).min().filter(|minor| *minor > 28) {
            most.insert(needs, folder.file_stem().unwrap_or_default().to_string_lossy().into_owned());
        }
    }
    // A known number says more than "as this computer".
    let known = most.iter().rev().find(|(minor, _)| **minor != u32::MAX).or_else(|| most.iter().next_back());
    Ok(known.map(|(minor, name)| match *minor {
        u32::MAX => format!("the glibc of this computer ({name} was made here)"),
        minor => format!("glibc 2.{minor} ({name} was made with it)"),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_package_says_its_name_license_and_needs() {
        let one = about("Metadata-Version: 2.4\nName: Typing_Ext\nVersion: 4.1\nLicense-Expression: MIT\nRequires-Dist: a.b>=1\nRequires-Dist: c ; extra == 'x'\n\nName: not this\n");
        assert_eq!((one.name.as_str(), one.version.as_str(), one.license.as_str()), ("typing-ext", "4.1", "MIT"));
        let why = needs_are_there(std::slice::from_ref(&one)).unwrap_err();
        assert!(why.contains("typing-ext needs a-b"), "{why}");
        let other = Installed { name: "a-b".into(), ..Installed::default() };
        assert!(needs_are_there(&[one, other]).is_ok());
    }

    #[test]
    fn a_wheel_for_a_newer_system_is_said() {
        let folder = tempfile::tempdir().unwrap();
        let wheel = |name: &str, tags: &str| {
            let at = folder.path().join(format!("{name}-1.dist-info"));
            fs::create_dir(&at).unwrap();
            fs::write(at.join("WHEEL"), tags).unwrap();
        };
        wheel("a", "Tag: cp315-cp315-manylinux_2_17_x86_64\nTag: cp315-cp315-manylinux_2_44_x86_64\n");
        wheel("b", "Tag: py3-none-any\n");
        assert_eq!(glibc(folder.path()).unwrap(), None);
        wheel("c", "Tag: cp315-cp315-linux_x86_64\n");
        assert!(glibc(folder.path()).unwrap().unwrap().contains("this computer (c-1"));
        wheel("d", "Tag: py3-none-manylinux_2_44_x86_64\n");
        assert!(glibc(folder.path()).unwrap().unwrap().contains("2.44 (d-1"));
    }
}
