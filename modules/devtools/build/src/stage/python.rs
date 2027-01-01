//! The Python of the package: python-build-standalone, downloaded by uv, which checks
//! its hash. Always unpacked anew: one that is installed here may have been changed.

use std::fs;
use std::path::Path;

use super::{Stage, files_below, remove};
use crate::platform::Platform;
use crate::tools;

/// Where the makers of this Python say that it is installed.
const PLACE: &str = "/install";

/// Puts Python `version` into `python/`, without the links and the paths of this
/// computer.
///
/// # Errors
/// uv is missing, or the download failed.
pub fn add(stage: &mut Stage, temp: &Path, platform: Platform, version: &str) -> Result<(), String> {
    let folder = temp.join("python");
    let key = platform.python_key(version);
    let mut uv = tools::uv(&["python", "install", "--no-bin", "--install-dir"]);
    if std::env::var_os("UV_PYTHON_CACHE_DIR").is_none() {
        // The download stays in the cache of uv, so that the next build needs no network.
        // uv compares its hash each time it is unpacked (tried with a changed one).
        let cache = tools::output(&mut tools::uv(&["cache", "dir"]))?;
        uv.env("UV_PYTHON_CACHE_DIR", Path::new(cache.trim()).join("vector2-python"));
    }
    if cfg!(windows) {
        uv.env("UV_PYTHON_INSTALL_REGISTRY", "0");
    }
    tools::output(uv.arg(&folder).arg(&key)).map_err(|why| format!("Python {version} for {} could not be fetched:\n{why}", platform.name()))?;
    let made = folder.join(&key);
    links(stage, &made, platform, version)?;
    // uv writes the place of the installation into one file of the library.
    clean_paths(&made, &made.display().to_string())?;
    fs::rename(&made, stage.at("python")).map_err(|error| format!("cannot move Python: {error}"))?;
    if !stage.at(&format!("{}/os.py", platform.library(short(version)))).is_file() {
        return Err("the Python from uv has another form than vector2 build knows. Update the module build".into());
    }
    Ok(())
}

fn short(version: &str) -> &str {
    version.rsplit_once('.').map_or(version, |(short, _)| short)
}

/// Takes the links off the disk and keeps the two that are needed.
fn links(stage: &mut Stage, made: &Path, platform: Platform, version: &str) -> Result<(), String> {
    let mut open = vec![made.to_path_buf()];
    while let Some(folder) = open.pop() {
        for entry in fs::read_dir(&folder).map_err(|error| error.to_string())?.flatten() {
            let kind = entry.file_type().map_err(|error| error.to_string())?;
            if kind.is_symlink() {
                remove(&entry.path())?;
            } else if kind.is_dir() {
                open.push(entry.path());
            }
        }
    }
    if platform == Platform::Linux {
        let real = format!("python{}", short(version));
        for name in ["python", "python3"] {
            let at = made.join("bin").join(name);
            // Where the system makes no links, uv may have copied the file.
            remove(&at)?;
            stage.links.insert(format!("python/bin/{name}"), real.clone());
        }
    }
    Ok(())
}

/// Writes `PLACE` where a text file names the folder `here`.
fn clean_paths(folder: &Path, here: &str) -> Result<(), String> {
    let doubled = here.replace('\\', "\\\\");
    for (_, path) in files_below(folder)? {
        let plain = path.extension().is_some_and(|end| ["py", "json", "pc", "cfg"].iter().any(|one| end == *one));
        if !plain && !path.parent().is_some_and(|parent| parent.ends_with("bin")) {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else { continue };
        if text.contains(here) || text.contains(&doubled) {
            let clean = text.replace(&doubled, PLACE).replace(here, PLACE);
            fs::write(&path, clean).map_err(|error| format!("cannot write {}: {error}", path.display()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_of_this_computer_is_not_in_the_package() {
        let folder = tempfile::tempdir().unwrap();
        let here = folder.path().display().to_string();
        fs::write(folder.path().join("_sysconfigdata.py"), format!("x = {here:?} + '/lib'")).unwrap();
        fs::write(folder.path().join("a.so"), here.as_bytes()).unwrap();
        clean_paths(folder.path(), &here).unwrap();
        assert_eq!(fs::read_to_string(folder.path().join("_sysconfigdata.py")).unwrap(), "x = \"/install\" + '/lib'");
        assert_eq!(fs::read_to_string(folder.path().join("a.so")).unwrap(), here, "only texts");
    }
}
