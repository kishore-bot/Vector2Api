//! The whole job, in order: pick the module, collect its Python files, build its
//! library, write the metadata and RECORD, and write the wheel. Every check that
//! can fail on the sources runs before cargo, so a typo fails in milliseconds.

use crate::build;
use crate::layout::{self, File};
use crate::manifest::{self, Manifest};
use crate::metadata::{self, Metadata};
use crate::module::{self, State};
use crate::platform;
use crate::target::Target;
use crate::record;
use crate::version;
use crate::wheel;
use std::path::{Path, PathBuf};

pub struct Request {
    pub repo_root: PathBuf,
    pub name: String,
    pub out_dir: PathBuf,
}

/// A cdylib to build: the cargo package and the library name cargo writes.
struct LibraryPlan {
    package: String,
    lib_name: String,
}

/// Packs the module and returns the path of the wheel written.
pub fn pack(req: &Request) -> Result<PathBuf, String> {
    validate_name(&req.name)?;
    let modules = module::scan(&req.repo_root.join("modules"))?;
    let target = module::find(&modules, &req.name)?;
    match target.state {
        Some(State::Planned) => return Err(format!("{} is planned, not built yet", req.name)),
        Some(State::Trial | State::Ready) => {}
        None => return Err(format!("{} has no state", req.name)),
    }
    let about = target.about.trim();
    if about.is_empty() || about.contains('\n') {
        return Err(format!(
            "{} needs a one-line about in its module.toml",
            target.toml_path.display()
        ));
    }
    let root_manifest = req.repo_root.join("Cargo.toml");
    let version = version::module_version(&target.dir, &root_manifest)?;
    let needs = module::installable_needs(target, &modules)?;
    let mut files = layout::python_files(target, &req.name)?;
    let planned = library_plan(&target.dir)?;
    if !target.library && planned.is_some() {
        return Err(format!(
            "{} sets library = false, but its Cargo.toml builds a library. Remove the cdylib, or remove library = false.",
            target.toml_path.display()
        ));
    }
    if target.library && planned.is_none() && !target.programs.is_empty() {
        return Err(format!(
            "{} has programs and builds no library. Set library = false, so no app looks for one.",
            target.toml_path.display()
        ));
    }
    if !target.library && !target.gives.is_empty() {
        return Err(format!(
            "{} sets library = false and gives services. A module without a library gives none; remove gives.",
            target.toml_path.display()
        ));
    }
    let library = if target.library { planned } else { None };
    let system = Target::read()?;
    let tag = platform::compatibility_tag(library.is_some() || !target.programs.is_empty())?;

    if let Some(plan) = &library {
        build::build_library(&req.repo_root, &plan.package)?;
        let bytes = build::read_library(&req.repo_root, &plan.lib_name)?;
        layout::add_library(&mut files, &req.name, &system.os, bytes)?;
    }

    if !target.programs.is_empty() {
        let package = package_name(&target.dir)?;
        // An installer copies this folder of a wheel into the `bin` of the environment.
        let scripts = format!("vector2api_{}-{version}.data/scripts", req.name.replace('-', "_"));
        for program in &target.programs {
            let bytes = build::build_program(&req.repo_root, &package, program)?;
            let file = format!("{scripts}/{program}{}", system.exe());
            layout::insert(&mut files, file, File { bytes, executable: true })?;
        }
    }

    let dist_info = metadata::dist_info_dir(&req.name, &version);
    let meta = metadata::metadata_text(&Metadata {
        module: &req.name,
        version: &version,
        about,
        needs: &needs,
    });
    let license = std::fs::read(req.repo_root.join("LICENSE"))
        .map_err(|e| format!("cannot read the repo LICENSE to copy it into the wheel: {e}"))?;
    let info = [
        ("METADATA", meta.into_bytes()),
        ("WHEEL", metadata::wheel_text(&tag).into_bytes()),
        ("licenses/LICENSE", license),
    ];
    for (name, bytes) in info {
        layout::insert(
            &mut files,
            format!("{dist_info}/{name}"),
            File { bytes, executable: false },
        )?;
    }
    if req.name == "testing" {
        layout::insert(
            &mut files,
            format!("{dist_info}/entry_points.txt"),
            File {
                bytes: b"[pytest11]\nvector2.testing.plugin = vector2.testing.plugin\n".to_vec(),
                executable: false,
            },
        )?;
    }
    let record_path = format!("{dist_info}/RECORD");
    let record_text = record::render(&files, &record_path);
    layout::insert(
        &mut files,
        record_path,
        File { bytes: record_text.into_bytes(), executable: false },
    )?;

    let archive = wheel::zip(&files)?;
    let file_name = wheel::file_name(&req.name, &version, &tag);
    wheel::write_atomic(&req.out_dir, &file_name, &archive)
}

/// The cargo package of a module that has programs.
fn package_name(module_dir: &Path) -> Result<String, String> {
    let manifest_path = module_dir.join("Cargo.toml");
    let Manifest { package, .. } = manifest::read(&manifest_path)?;
    package
        .and_then(|p| p.name)
        .ok_or_else(|| format!("{} has no [package] name", manifest_path.display()))
}

/// The cdylib plan of the module, or `None` for a pure Python module.
fn library_plan(module_dir: &Path) -> Result<Option<LibraryPlan>, String> {
    let manifest_path = module_dir.join("Cargo.toml");
    if !manifest_path.is_file() {
        return Ok(None);
    }
    let Manifest { package, lib, .. } = manifest::read(&manifest_path)?;
    let Some(lib) = lib.filter(manifest::Lib::is_cdylib) else {
        return Ok(None);
    };
    let package = package
        .and_then(|p| p.name)
        .ok_or_else(|| format!("{} has no [package] name", manifest_path.display()))?;
    let lib_name = lib
        .name
        .unwrap_or_else(|| package.replace('-', "_"));
    Ok(Some(LibraryPlan { package, lib_name }))
}

/// Module names are lower-case letters, digits, `-` and `_`, starting with a letter.
fn validate_name(name: &str) -> Result<(), String> {
    let mut chars = name.chars();
    let starts_well = chars.next().is_some_and(|c| c.is_ascii_lowercase());
    let rest_well = chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
    if starts_well && rest_well {
        Ok(())
    } else {
        Err(format!(
            "{name:?} is not a module name: use lower-case letters, digits, '-' and '_', starting with a letter"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_checked() {
        assert!(validate_name("csv").is_ok());
        assert!(validate_name("my-mod_2").is_ok());
        assert!(validate_name("").is_err());
        assert!(validate_name("2csv").is_err());
        assert!(validate_name("../csv").is_err());
        assert!(validate_name("Csv").is_err());
    }
}
