//! The sampler, with a limit of time: `python -m profiling.sampling` of Python
//! 3.15, and for an older one the program py-spy.

use std::ffi::OsStr;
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

/// The file of py-spy.
pub(crate) const SPY: &str = if cfg!(windows) { "py-spy.exe" } else { "py-spy" };

pub(crate) const SPY_MISSING: &str = "the profiler samples Python older than 3.15 with the program py-spy, \
    which is not installed. Install it in the environment of the app: python -m pip install py-spy  \
    (with uv: uv pip install py-spy)";

/// py-spy beside this program, where pip puts it, or in a folder of `PATH`. A
/// folder that depends on where this runs is not looked at.
pub(crate) fn find_spy(beside: Option<&Path>, path: &OsStr) -> Option<PathBuf> {
    let others = std::env::split_paths(path).filter(|folder| folder.is_absolute());
    beside
        .map(Path::to_path_buf)
        .into_iter()
        .chain(others)
        .map(|folder| folder.join(SPY))
        .find(|file| file.is_file())
}

/// The words of py-spy. Idle threads are left out, as the other sampler does.
pub(crate) fn spy_words(pid: u32, seconds: u32, rate: u32, out: &Path) -> Vec<String> {
    let mut words: Vec<String> = ["record", "--format", "raw", "--full-filenames"].map(str::to_owned).into();
    words.extend(["--pid".to_owned(), pid.to_string(), "--rate".to_owned(), rate.to_string()]);
    words.extend(["--duration".to_owned(), seconds.to_string()]);
    words.extend(["--output".to_owned(), out.display().to_string()]);
    words
}

/// Which sampler the environment of the app has.
pub(crate) enum Sampler {
    Own,
    Spy(PathBuf),
}

/// Asked before a file is made, so a missing sampler leaves nothing.
pub(crate) fn choose() -> Result<Sampler, String> {
    if !too_old() {
        return Ok(Sampler::Own);
    }
    let own = std::env::current_exe().ok();
    let path = std::env::var_os("PATH").unwrap_or_default();
    find_spy(own.as_deref().and_then(Path::parent), &path)
        .map(Sampler::Spy)
        .ok_or_else(|| SPY_MISSING.to_owned())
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

/// The sampler of Python came with 3.15.
fn too_old() -> bool {
    let asked = Command::new(python())
        .args(["-I", "-c", "import sys; sys.exit(3 if sys.version_info < (3, 15) else 0)"])
        .stdin(Stdio::null())
        .status();
    asked.is_ok_and(|status| status.code() == Some(3))
}

/// Samples `pid` into `out`, which is there already and only its owner reads.
pub(crate) fn run(sampler: &Sampler, pid: u32, seconds: u32, rate: u32, out: &Path) -> Result<(), String> {
    let (program, words) = match sampler {
        Sampler::Own => (python(), words(pid, seconds, rate, out)),
        Sampler::Spy(program) => (program.clone(), spy_words(pid, seconds, rate, out)),
    };
    let mut child = Command::new(&program)
        .args(words)
        .stdin(Stdio::null())
        // Python says its troubles there, as before. py-spy only talks about itself,
        // and what this program prints is the report or one JSON line.
        .stdout(match sampler {
            Sampler::Own => Stdio::inherit(),
            Sampler::Spy(_) => Stdio::null(),
        })
        .spawn()
        .map_err(|error| format!("cannot start {}: {error}. Run this in the environment of the app.", program.display()))?;
    if ended_in_time(&mut child, Duration::from_secs(seconds.into()) + GRACE)? {
        return Ok(());
    }
    Err(match sampler {
        Sampler::Own => REFUSED_OWN,
        Sampler::Spy(_) => REFUSED_SPY,
    }
    .to_owned())
}

const REFUSED_OWN: &str = "the sampler failed, see its message above. When it is not allowed to read the process: \
    Linux lets one process read another only with kernel.yama.ptrace_scope = 0 or with the \
    right CAP_SYS_PTRACE. The same Python version as the app is needed.";

const REFUSED_SPY: &str = "py-spy failed, see its message above. When it says that it is not allowed to read the \
    process: set kernel.yama.ptrace_scope = 0 while you measure (sudo sysctl kernel.yama.ptrace_scope=0), \
    or give the program the right once: sudo setcap cap_sys_ptrace+ep \"$(which py-spy)\". \
    Do not run vector2 with sudo: it samples only processes of your own user. On macOS py-spy needs root, \
    so it cannot be used there.";
