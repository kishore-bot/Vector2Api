//! Runs a program of the project's own `.venv`, with a time limit.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const MOST_OUT: u64 = 1 << 20;

/// `vector2` beside this program, which `vector2 context` starts from the `.venv`,
/// else the one in the `.venv` of the project.
pub(crate) fn beside(root: &Path) -> Option<PathBuf> {
    let name = if cfg!(windows) { "vector2.exe" } else { "vector2" };
    let beside = std::env::current_exe().ok().and_then(|own| Some(own.parent()?.join(name)));
    let own = root.join(".venv").join(if cfg!(windows) { "Scripts" } else { "bin" }).join(name);
    beside.into_iter().chain([own]).find(|path| path.is_file())
}

/// What it printed, and whether it ended well.
pub(crate) fn run(mut command: Command, time: Duration) -> Result<(String, bool), String> {
    let name = command.get_program().to_string_lossy().rsplit(['/', '\\']).next().unwrap_or("").to_owned();
    let failed = |error| format!("{name} cannot be started: {error}");
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(failed)?;
    let out = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut text = Vec::new();
        // What cannot be read is a missing answer, which is told.
        let _ = out.map(|out| out.take(MOST_OUT).read_to_end(&mut text));
        String::from_utf8_lossy(&text).into_owned()
    });
    let end = Instant::now() + time;
    let mut ended = None;
    while ended.is_none() {
        ended = child.try_wait().map_err(failed)?;
        if ended.is_some() {
            break;
        }
        if Instant::now() > end {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{name} took too long"));
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    let text = reader.join().map_err(|_| format!("{name} cannot be read"))?;
    Ok((text, ended.is_some_and(|status| status.success())))
}
