//! Runs `check` and `explain` of the engine as programs of their own, also in a copy.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use v2_studio_format::{Check, Explain, Problem};

const TIME: Duration = Duration::from_secs(120);
const MOST_OUTPUT: u64 = 8 << 20;
/// What a check in a copy may see of this computer. No key and no password.
const KEPT: [&str; 12] = [
    "PATH", "PYTHONPATH", "PYTHONHOME", "VIRTUAL_ENV", "LD_LIBRARY_PATH", "LANG", "LC_ALL",
    "SystemRoot", "SystemDrive", "TEMP", "TMP", "TMPDIR",
];

pub(crate) struct Engine<'a> {
    pub python: &'a Path,
    pub target: &'a str,
    pub flavor: &'a str,
}

impl Engine<'_> {
    /// The last line of the output, as JSON.
    fn run<T: DeserializeOwned>(&self, words: &[&str], folder: &Path, copy: bool) -> Result<T, String> {
        let mut command = Command::new(self.python);
        command
            .args(["-B", "-m", "vector2"])
            .args(words)
            .args(["--flavor", self.flavor, "--json"])
            .current_dir(folder)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if copy {
            command.env_clear();
            for name in KEPT {
                if let Some(value) = std::env::var_os(name) {
                    command.env(name, value);
                }
            }
            command.env("HOME", folder).env("USERPROFILE", folder);
        }
        let failed = |error| format!("`vector2 {}` cannot run: {error}", words[0]);
        let mut child = command.spawn().map_err(failed)?;
        let out = child.stdout.take().ok_or("no output")?;
        let reader = std::thread::spawn(move || {
            let mut text = Vec::new();
            let _ = out.take(MOST_OUTPUT).read_to_end(&mut text);
            String::from_utf8_lossy(&text).into_owned()
        });
        let until = Instant::now() + TIME;
        while child.try_wait().map_err(failed)?.is_none() {
            if Instant::now() > until {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("`vector2 {}` took more than {} s", words[0], TIME.as_secs()));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let text = reader.join().unwrap_or_default();
        let last = text.lines().rev().find(|line| !line.trim().is_empty()).unwrap_or_default();
        serde_json::from_str(last).map_err(|_| format!("`vector2 {}` gave no answer. Run it in a terminal", words[0]))
    }

    pub fn check(&self, folder: &Path, copy: bool) -> Result<Vec<Problem>, String> {
        let found: Check = self.run(&["check", self.target], folder, copy)?;
        Ok(found.problems)
    }

    /// None when the app cannot be read: the question goes without its routes.
    pub fn explain(&self, folder: &Path) -> Option<Explain> {
        self.run(&["explain", "--app", self.target], folder, false).ok()
    }
}

/// A folder of our own in the temporary folder, gone when this is dropped.
pub(crate) struct Scratch(pub PathBuf);

impl Scratch {
    pub fn new() -> Result<Self, String> {
        let made = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        let name = format!("vector2-advise-{}-{made}", std::process::id());
        let path = std::env::temp_dir().join(name);
        #[cfg_attr(not(unix), expect(unused_mut, reason = "only Unix has the mode"))]
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        // Fails when it is there already: nobody can have put it there for us.
        builder.create(&path).map_err(|error| format!("cannot make a folder for the copy: {error}"))?;
        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
