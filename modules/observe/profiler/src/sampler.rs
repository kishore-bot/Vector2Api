//! `python -m profiling.sampling attach`, with a limit of time.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// What the sampler gets on top of the asked time to start and to write.
const GRACE: Duration = Duration::from_secs(30);

/// The Python of the environment of this program: the same version as the app.
fn python() -> PathBuf {
    let beside = std::env::current_exe()
        .ok()
        .and_then(|own| own.parent().map(|bin| bin.join(if cfg!(windows) { "python.exe" } else { "python" })));
    beside.filter(|file| file.exists()).unwrap_or_else(|| if cfg!(windows) { "python" } else { "python3" }.into())
}

/// The words of the sampler. CPU time of all threads; the answer as JSON lines,
/// which keep the whole path of each file.
pub(crate) fn words(pid: u32, seconds: u32, rate: u32, out: &Path) -> Vec<String> {
    let mut words: Vec<String> = [
        "-I",
        "-m",
        "profiling.sampling",
        "attach",
        "-a",
        "--mode",
        "cpu",
        "--jsonl",
    ]
    .map(str::to_owned)
    .into();
    words.extend(["-d".to_owned(), seconds.to_string(), "-r".to_owned(), rate.to_string()]);
    words.extend(["-o".to_owned(), out.display().to_string(), pid.to_string()]);
    words
}

fn ended_in_time(child: &mut Child, limit: Duration) -> Result<bool, String> {
    let until = Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait().map_err(|error| format!("the sampler: {error}"))? {
            return Ok(status.success());
        }
        if Instant::now() >= until {
            let _ = child.kill();
            let _ = child.wait();
            return Err("the sampler did not end in time and was stopped".to_owned());
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// The sampler came with Python 3.15.
fn too_old() -> bool {
    let asked = Command::new(python())
        .args(["-I", "-c", "import sys; sys.exit(3 if sys.version_info < (3, 15) else 0)"])
        .stdin(Stdio::null())
        .status();
    asked.is_ok_and(|status| status.code() == Some(3))
}

/// Samples `pid` into `out`, which is there already and only its owner reads.
pub(crate) fn run(pid: u32, seconds: u32, rate: u32, out: &Path) -> Result<(), String> {
    if too_old() {
        return Err("the profiler needs Python 3.15, and the environment of the app has an older one. \
                    The app itself runs on it as before."
            .to_owned());
    }
    let mut child = Command::new(python())
        .args(words(pid, seconds, rate, out))
        .stdin(Stdio::null())
        .spawn()
        .map_err(|error| format!("cannot start Python: {error}. Run this in the environment of the app."))?;
    if ended_in_time(&mut child, Duration::from_secs(seconds.into()) + GRACE)? {
        return Ok(());
    }
    Err(
        "the sampler failed, see its message above. When it is not allowed to read the process: \
         Linux lets one process read another only with kernel.yama.ptrace_scope = 0 or with the \
         right CAP_SYS_PTRACE. The same Python version as the app is needed."
            .to_owned(),
    )
}
