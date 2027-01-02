//! Windows does not delete a library or a program that runs, but it renames one. So
//! before the engine is replaced its running files are renamed to `NAME.old`, and a
//! copy takes the old name, which uv and pip can delete. What is left of an earlier
//! update goes at the next one.

use std::fs;
use std::path::{Path, PathBuf};

use super::env::Env;

/// Both start the engine: see `[project.scripts]` of the engine.
const LAUNCHERS: [&str; 2] = ["vector2.exe", "vector.exe"];

fn old_name(file: &Path) -> PathBuf {
    with_end(file, ".old")
}

fn with_end(file: &Path, end: &str) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(end);
    name.into()
}

/// The library of the engine and the launchers of this Python, those that are there.
/// Nothing on Linux, where a running file can be replaced.
fn running(env: &Env) -> Vec<PathBuf> {
    if !cfg!(windows) {
        return Vec::new();
    }
    let mut found = libraries(&env.package, ".pyd");
    found.extend(launchers(&env.python).into_iter().filter(|file| file.is_file()));
    found
}

/// The files `_engine*END` of the `vector2` folder.
fn libraries(package: &Path, end: &str) -> Vec<PathBuf> {
    let entries = fs::read_dir(package).into_iter().flatten().flatten().map(|entry| entry.path());
    let ours = |file: &PathBuf| {
        let name = file.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        name.starts_with("_engine") && name.ends_with(end)
    };
    entries.filter(ours).collect()
}

/// Beside the Python of an environment, or in `Scripts` under an installed one.
fn launchers(python: &str) -> Vec<PathBuf> {
    let Some(home) = Path::new(python).parent() else { return Vec::new() };
    [home.to_path_buf(), home.join("Scripts")].iter().flat_map(|folder| LAUNCHERS.map(|name| folder.join(name))).collect()
}

/// Deletes what an earlier update left. A file that still runs stays for the next one.
pub(super) fn clear(env: &Env) {
    if cfg!(windows) {
        let left = launchers(&env.python).into_iter().map(|file| old_name(&file));
        for file in libraries(&env.package, ".pyd.old").into_iter().chain(left) {
            let _ = fs::remove_file(file);
        }
    }
}

/// The running files that were put aside.
pub(super) struct Aside(Vec<PathBuf>);

impl Aside {
    /// # Errors
    /// A file could not be renamed or copied. Then everything is back in its place.
    pub(super) fn put(env: &Env) -> Result<Self, String> {
        Self::put_files(running(env))
    }

    fn put_files(files: Vec<PathBuf>) -> Result<Self, String> {
        let mut aside = Self(Vec::new());
        for file in files {
            // The copy first, so that the name is free only for a moment.
            let copy = with_end(&file, ".new");
            let moved = fs::copy(&file, &copy).and_then(|_| fs::rename(&file, old_name(&file)));
            if let Err(error) = moved {
                let _ = fs::remove_file(&copy);
                aside.back();
                return Err(format!(
                    "{} cannot be replaced: {error}. Stop every other vector2 of this environment, then run this again",
                    file.display()
                ));
            }
            aside.0.push(file.clone());
            if let Err(error) = fs::rename(&copy, &file) {
                let _ = fs::remove_file(&copy);
                aside.back();
                return Err(format!("cannot write {}: {error}", file.display()));
            }
        }
        Ok(aside)
    }

    /// Gives every file its name back: the engine was not replaced.
    pub(super) fn back(self) {
        for file in self.0 {
            let _ = fs::rename(old_name(&file), &file);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_put_aside_leaves_a_copy_and_comes_back() {
        let folder = tempfile::tempdir().expect("folder");
        let files = [folder.path().join("_engine.cp315-win_amd64.pyd"), folder.path().join("vector2.exe")];
        for file in &files {
            fs::write(file, "one").expect("written");
        }
        let aside = Aside::put_files(files.to_vec()).expect("put aside");
        assert!(files.iter().all(|file| file.is_file() && old_name(file).is_file()));
        assert_eq!(fs::read_dir(folder.path()).expect("read").count(), 4);
        assert_eq!(libraries(folder.path(), ".pyd"), [files[0].clone()]);
        assert_eq!(libraries(folder.path(), ".pyd.old"), [old_name(&files[0])]);
        // Also when the installer had taken one away already.
        fs::remove_file(&files[1]).expect("removed");
        aside.back();
        assert!(files.iter().all(|file| fs::read_to_string(file).is_ok_and(|text| text == "one")));
        assert_eq!(fs::read_dir(folder.path()).expect("read").count(), 2);
    }

    #[test]
    fn a_failure_puts_all_files_back() {
        let folder = tempfile::tempdir().expect("folder");
        let good = folder.path().join("_engine.pyd");
        fs::write(&good, "one").expect("written");
        assert!(Aside::put_files(vec![good.clone(), folder.path().join("none.exe")]).is_err());
        assert_eq!(fs::read_dir(folder.path()).expect("read").count(), 1);
        assert!(good.is_file());
    }

    /// A program that runs cannot be deleted; put aside, its name can.
    #[cfg(windows)]
    #[test]
    fn the_name_of_a_running_program_becomes_free() {
        let folder = tempfile::tempdir().expect("folder");
        let program = folder.path().join("vector2.exe");
        let ping = Path::new(&std::env::var("SystemRoot").expect("SystemRoot")).join("System32").join("PING.EXE");
        fs::copy(ping, &program).expect("copied");
        let mut child = std::process::Command::new(&program)
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("started");
        let direct = fs::remove_file(&program);
        let aside = Aside::put_files(vec![program.clone()]);
        let freed = fs::remove_file(&program);
        if let Ok(aside) = aside {
            aside.back();
        }
        let back = program.is_file();
        let _ = child.kill();
        let _ = child.wait();
        assert!(direct.is_err() && freed.is_ok() && back, "{direct:?} {freed:?} {back}");
    }
}
