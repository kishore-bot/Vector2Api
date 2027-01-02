//! Everything the new process needs, made before it starts: after the clone of a
//! process with threads, nothing may be allocated, so all texts are ready here.

use std::ffi::{CString, c_char};
use std::fs::{self, File};
use std::io::{Seek, Write};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use v2_sdk::Error;

use super::{refused, watch};
use crate::outcome::Limits;

/// The system folders that the interpreter needs, shown read-only.
const SYSTEM: [&str; 5] = ["/usr", "/lib", "/lib64", "/bin", "/sbin"];
/// Single files shown inside; a device that is missing is left out.
const FILES: [&str; 5] = ["/etc/ld.so.cache", "/dev/null", "/dev/zero", "/dev/random", "/dev/urandom"];

/// A folder or file of the system that appears at the same path inside.
pub(super) struct Bind {
    pub(super) source: CString,
    pub(super) target: CString,
    pub(super) folder: bool,
}

/// The folder on the host on which the private root is mounted. It stays empty.
pub(super) struct Root(PathBuf);

impl Drop for Root {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}

pub(super) struct Plan {
    pub(super) root: CString,
    /// Folders to make inside the root, parents first.
    pub(super) folders: Vec<CString>,
    /// `(target of the link, path inside the root)`.
    pub(super) links: Vec<(CString, CString)>,
    pub(super) binds: Vec<Bind>,
    /// Folders covered with an empty one: the app and installed packages.
    pub(super) masks: Vec<CString>,
    pub(super) work: CString,
    pub(super) uid_map: CString,
    pub(super) gid_map: CString,
    pub(super) python: CString,
    /// The code, which the interpreter reads as its input.
    pub(super) code: OwnedFd,
    _args: Vec<CString>,
    pub(super) argv: Vec<*const c_char>,
    pub(super) envp: Vec<*const c_char>,
    pub(super) memory: u64,
    pub(super) cpu: u64,
    _made: Root,
}

fn text(bytes: &[u8]) -> Result<CString, Error> {
    CString::new(bytes).map_err(|_| refused("a path or the code has a NUL byte"))
}

fn path(path: &Path) -> Result<CString, Error> {
    text(path.as_os_str().as_bytes())
}

fn inside(root: &Path, path: &Path) -> PathBuf {
    root.join(path.strip_prefix("/").unwrap_or(path))
}

/// The code as a file in memory that nobody can change. Not an argument: every
/// user of the host can read the arguments of a process.
fn script(code: &str) -> Result<OwnedFd, Error> {
    // SAFETY: the name ends in NUL.
    let fd = unsafe { libc::memfd_create(c"v2-code".as_ptr(), libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING) };
    if fd < 0 {
        return Err(refused("no file in memory for the code"));
    }
    // SAFETY: the descriptor was just made and nothing else owns it.
    let mut file = unsafe { File::from_raw_fd(fd) };
    file.write_all(code.as_bytes()).and_then(|()| file.rewind()).map_err(|_| refused("no file in memory for the code"))?;
    let seals = libc::F_SEAL_WRITE | libc::F_SEAL_GROW | libc::F_SEAL_SHRINK | libc::F_SEAL_SEAL;
    // SAFETY: only adds seals to our own descriptor.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_ADD_SEALS, seals) } < 0 {
        return Err(refused("no file in memory for the code"));
    }
    watch::high(file.into_raw_fd())
}

/// Reads the code from the input and runs it. The bytes are made text first: text
/// is compiled as it reads, also when a line of it names another coding.
const LOADER: &str = "exec(compile(__import__('sys').stdin.buffer.read().decode(),'<string>','exec'))";

/// The interpreter as a real path: the given one, the one of the server, or the
/// first `python3` of PATH.
fn interpreter(given: Option<&Path>) -> Result<PathBuf, Error> {
    let found = match given {
        Some(given) => Some(given.to_owned()),
        None => fs::read_link("/proc/self/exe")
            .ok()
            .filter(|exe| exe.file_name().is_some_and(|name| name.as_bytes().starts_with(b"python")))
            .or_else(|| {
                let paths = std::env::var_os("PATH")?;
                std::env::split_paths(&paths).map(|folder| folder.join("python3")).find(|one| one.is_file())
            }),
    };
    let found = found.ok_or_else(|| refused("no python3 was found; set [sandbox] python"))?;
    fs::canonicalize(&found).map_err(|error| refused(format!("python {}: {error}", found.display())))
}

/// The folders of an interpreter that is not below the system folders: only its
/// `bin` and `lib`, never the whole prefix, which may be a home folder.
fn own_folders(python: &Path) -> Result<Vec<PathBuf>, Error> {
    if SYSTEM.iter().any(|system| python.starts_with(system)) {
        return Ok(Vec::new());
    }
    let prefix = python.parent().filter(|bin| bin.ends_with("bin")).and_then(Path::parent);
    let prefix = prefix.filter(|prefix| *prefix != Path::new("/"));
    let prefix = prefix.ok_or_else(|| refused("the interpreter is not in a folder PREFIX/bin"))?;
    Ok(["bin", "lib"].map(|one| prefix.join(one)).into_iter().filter(|one| one.is_dir()).collect())
}

/// Whether the folder that the server runs from can be a project with secrets,
/// and not a part of the system that the code needs.
fn is_project(current: &Path) -> bool {
    const PARTS: [&str; 8] = ["bin", "sbin", "lib", "lib64", "libexec", "include", "share", "local"];
    let part_of_usr = current.parent() == Some(Path::new("/usr"))
        && PARTS.iter().any(|part| current.ends_with(part));
    current.components().count() > 2 && !part_of_usr && !SYSTEM.iter().any(|system| Path::new(system) == current)
}

/// Where packages are installed below a `lib` folder.
fn packages(lib: &Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(lib) else { return };
    for entry in entries.flatten() {
        if entry.file_name().as_bytes().starts_with(b"python") {
            for name in ["site-packages", "dist-packages"] {
                found.push(entry.path().join(name));
            }
        }
    }
}

impl Plan {
    pub(super) fn new(python: Option<&Path>, app: &Path, code: &str, limits: &Limits) -> Result<Self, Error> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let python = interpreter(python)?;
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        let root = std::env::temp_dir()
            .join(format!("v2-sandbox-{}-{number}-{}", std::process::id(), now.subsec_nanos()));
        fs::create_dir(&root).map_err(|error| refused(format!("no folder in the temp folder: {error}")))?;
        let made = Root(root.clone());

        let mut shown = Vec::new();
        let mut links = Vec::new();
        for system in SYSTEM.map(Path::new) {
            match fs::read_link(system) {
                Ok(target) => links.push((path(&target)?, path(&inside(&root, system))?)),
                Err(_) if system.is_dir() => shown.push(system.to_owned()),
                Err(_) => {}
            }
        }
        shown.extend(own_folders(&python)?);

        // What must not be seen although it lies in a folder that is shown.
        let mut hidden = Vec::new();
        for lib in shown.iter().filter(|one| one.ends_with("lib")) {
            packages(lib, &mut hidden);
        }
        for lib in ["/usr/lib", "/usr/lib64", "/usr/local/lib", "/usr/local/lib64"] {
            packages(Path::new(lib), &mut hidden);
        }
        // Where apps and their settings are often put below /usr.
        hidden.extend(["/usr/src", "/usr/local/src", "/usr/local/etc"].map(PathBuf::from));
        // The server may run from the project while the app file lies deeper in it.
        if let Ok(current) = std::env::current_dir()
            && is_project(&current)
        {
            hidden.push(current);
        }
        if !app.as_os_str().is_empty() {
            let app = fs::canonicalize(app).map_err(|error| refused(format!("the folder of the app: {error}")))?;
            // `/lib` is a link to `/usr/lib` on most systems; both were made real.
            if shown.iter().any(|one| one.starts_with(&app)) {
                return Err(refused("the app lies above the system folders, so it cannot be hidden"));
            }
            hidden.push(app);
        }
        // Real paths: a link such as /usr/lib64 would lead out of the new root.
        let mut masked: Vec<PathBuf> = hidden
            .into_iter()
            .filter_map(|one| fs::canonicalize(one).ok())
            .filter(|one| one.is_dir() && shown.iter().any(|shown| one.starts_with(shown)))
            .collect();
        // Parents first; what lies in a hidden folder is hidden with it.
        masked.sort();
        masked.dedup_by(|inner, outer| inner.starts_with(outer));

        let mut folders: Vec<PathBuf> = Vec::new();
        let mut binds = Vec::new();
        let files = FILES.map(Path::new).into_iter().filter(|one| one.exists()).map(Path::to_owned);
        for (source, folder) in shown.into_iter().map(|one| (one, true)).chain(files.map(|one| (one, false))) {
            let target = inside(&root, &source);
            let mut parents: Vec<&Path> = target
                .ancestors()
                .skip(usize::from(!folder))
                .take_while(|one| *one != root)
                .collect();
            parents.reverse();
            folders.extend(parents.into_iter().map(Path::to_owned));
            binds.push(Bind { source: path(&source)?, target: path(&target)?, folder });
        }
        folders.push(root.join("work"));

        let masks = masked.iter().map(|one| path(&inside(&root, one))).collect::<Result<_, _>>()?;
        let mut args = vec![path(&python)?];
        for arg in ["-I", "-S", "-B", "-c", LOADER] {
            args.push(text(arg.as_bytes())?);
        }
        args.push(text(b"PYTHONIOENCODING=utf-8")?);
        let mut argv: Vec<*const c_char> = args[..args.len() - 1].iter().map(|one| one.as_ptr()).collect();
        argv.push(std::ptr::null());
        let envp = vec![args[args.len() - 1].as_ptr(), std::ptr::null()];
        // SAFETY: both calls only read the ids of this process.
        let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
        Ok(Self {
            root: path(&root)?,
            folders: folders.iter().map(|one| path(one)).collect::<Result<_, _>>()?,
            links,
            binds,
            masks,
            work: path(&root.join("work"))?,
            // Never 0 inside, so that the exec drops every capability.
            uid_map: text(format!("1000 {uid} 1").as_bytes())?,
            gid_map: text(format!("1000 {gid} 1").as_bytes())?,
            python: path(&python)?,
            code: script(code)?,
            _args: args,
            argv,
            envp,
            memory: limits.memory_mb << 20,
            // One more than the clock, so that the clock is what says `timed_out`.
            cpu: limits.seconds + 1,
            _made: made,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::is_project;

    #[test]
    fn a_project_of_two_names_below_usr_is_hidden_and_the_system_is_not() {
        for project in ["/usr/app", "/srv/app", "/usr/app/api"] {
            assert!(is_project(Path::new(project)), "{project}");
        }
        for system in ["/", "/usr", "/lib", "/usr/local", "/usr/lib", "/usr/share", "/usr/lib64"] {
            assert!(!is_project(Path::new(system)), "{system}");
        }
    }
}
