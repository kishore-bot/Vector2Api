//! Chooses the files of a module wheel. A module wheel may hold only its own
//! files under `vector2/NAME/`: `vector2/__init__.py` belongs to the core package,
//! and a second wheel's files would be overwritten on install.

use crate::module::Module;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// One file of the wheel. `executable` gives mode 0755 instead of 0644.
#[derive(Debug, Clone)]
pub struct File {
    pub bytes: Vec<u8>,
    pub executable: bool,
}

/// Wheel paths (with `/`) to files. The order is the sorted order of the archive.
pub type Files = BTreeMap<String, File>;

/// The Python files of the module, plus its module.toml copy.
pub fn python_files(module: &Module, name: &str) -> Result<Files, String> {
    let python = module.dir.join("python");
    let own_prefix = format!("vector2/{name}/");
    // A module may have no Python at all, such as `s3` or `guard`: its wheel holds
    // its module.toml, which says that it is installed, and its library or programs.
    let without = !python.is_dir() && (module.library || !module.programs.is_empty());
    if !without && !python.join("vector2").join(name).is_dir() {
        return Err(format!(
            "{name} has no Python files: create {}/__init__.py",
            module.dir.join("python").join("vector2").join(name).display()
        ));
    }
    let mut paths = Vec::new();
    if !without {
        collect(&python, &mut paths)?;
    }
    let mut files = Files::new();
    for path in paths {
        let rel = portable(&path, &python)?;
        if rel == "vector2/__init__.py" {
            return Err(format!(
                "{} must not hold vector2/__init__.py: that file belongs to the core package. Remove it",
                module.dir.display()
            ));
        }
        if !rel.starts_with(&own_prefix) {
            return Err(format!(
                "{rel} is outside {own_prefix}: a module wheel may hold only its own files. Move it under {own_prefix}"
            ));
        }
        let bytes = fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        insert(&mut files, rel, File { bytes, executable: false })?;
    }
    if files.is_empty() && !without {
        return Err(format!("{name} has no Python files: create {own_prefix}__init__.py"));
    }
    let toml = fs::read(&module.toml_path)
        .map_err(|e| format!("cannot read {}: {e}", module.toml_path.display()))?;
    insert(
        &mut files,
        format!("{own_prefix}module.toml"),
        File { bytes: toml, executable: false },
    )?;
    Ok(files)
}

/// The name of the library in the wheel, the one that the loader of the engine opens.
pub fn stored_library(os: &str) -> &'static str {
    match os {
        "windows" => "module.dll",
        "macos" => "module.dylib",
        _ => "module.so",
    }
}

/// Adds the compiled library as `vector2/NAME/module.so`, with mode 0755.
pub fn add_library(files: &mut Files, name: &str, os: &str, bytes: Vec<u8>) -> Result<(), String> {
    insert(
        files,
        format!("vector2/{name}/{}", stored_library(os)),
        File { bytes, executable: true },
    )
}

/// Adds a file, refusing a path that is already in the wheel.
pub fn insert(files: &mut Files, path: String, file: File) -> Result<(), String> {
    if files.contains_key(&path) {
        return Err(format!(
            "{path} would be in the wheel twice; remove the copy that is not the packer's"
        ));
    }
    files.insert(path, file);
    Ok(())
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    for entry in entries {
        let path = entry
            .map_err(|e| format!("cannot read an entry of {}: {e}", dir.display()))?
            .path();
        // Left behind by Python, for one version of it only.
        if path.ends_with("__pycache__") {
            continue;
        }
        if path.is_dir() {
            collect(&path, out)?;
        } else if path.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

/// The path of `path` below `base`, with `/` as the separator on every OS.
fn portable(path: &Path, base: &Path) -> Result<String, String> {
    let rel = path
        .strip_prefix(base)
        .map_err(|_| format!("{} is not under {}", path.display(), base.display()))?;
    let parts = rel
        .components()
        .map(|c| {
            c.as_os_str()
                .to_str()
                .ok_or_else(|| format!("{} has a file name that is not UTF-8", path.display()))
        })
        .collect::<Result<Vec<&str>, String>>()?;
    Ok(parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_uses_slashes() {
        let base = Path::new("base");
        let path = Path::new("base").join("vector2").join("csv").join("__init__.py");
        assert_eq!(portable(&path, base).as_deref(), Ok("vector2/csv/__init__.py"));
    }

    #[test]
    fn only_a_module_with_a_library_or_a_program_may_have_no_python() {
        let dir = std::env::temp_dir().join(format!("v2-pack-layout-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("a folder");
        let toml_path = dir.join("module.toml");
        fs::write(&toml_path, "[module]\nname = \"s3\"\nabout = \"x\"\nstate = \"trial\"\n").expect("written");
        let mut module = crate::module::read(&toml_path).expect("valid");
        assert!(module.library && !dir.join("python").exists());
        let files = python_files(&module, "s3").expect("a library is enough");
        assert_eq!(files.keys().collect::<Vec<_>>(), ["vector2/s3/module.toml"]);
        module.library = false;
        assert!(python_files(&module, "s3").is_err(), "nothing would be in the wheel");
        fs::remove_dir_all(&dir).expect("removed");
    }

    #[test]
    fn insert_refuses_a_duplicate() {
        let mut files = Files::new();
        let file = || File { bytes: Vec::new(), executable: false };
        assert!(insert(&mut files, "a.py".into(), file()).is_ok());
        assert!(insert(&mut files, "a.py".into(), file()).is_err());
    }
}
