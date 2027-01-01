//! Starts the finished package on this computer: how long it takes until it answers,
//! how much memory it has, and whether it stops when it is asked to.

use std::fs;
use std::io::{BufRead, BufReader};
use std::net::{Ipv4Addr, TcpListener};
use std::path::Path;
use std::process::{Child, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use crate::settings::{self, Settings};
use crate::stage::Stage;
use crate::tools;

const READY: Duration = Duration::from_secs(60);
const LINES: usize = 40;

/// Asks `/healthz` with the Python of the package. 404: the server answers, and
/// `[pulse] health` is off.
const ASK: &str = "import http.client, ssl, sys
c = http.client.HTTPSConnection('127.0.0.1', int(sys.argv[1]), timeout=5, context=ssl._create_unverified_context())
c.request('GET', '/healthz')
sys.exit(0 if c.getresponse().status in (200, 404) else 1)";

#[derive(Debug, Clone)]
pub enum Trial {
    Started { ready_ms: u64, memory_mb: Option<f64> },
    /// Not tried, and why.
    Skipped(String),
    /// Tried, and it did not run. The package is made: what the app asks for may be on
    /// the server only.
    Failed(String),
}

/// The server of the trial. It ends with this value, whatever happens.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        if let Ok(None) = self.0.try_wait() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

/// Starts the app of the stage. Only its copy is changed, and the package is made by
/// then: a certificate for this trial, one worker, an empty file for each SQLite database.
///
/// # Errors
/// The app does not start, does not answer or does not stop.
pub fn start(stage: &Stage, settings: &Settings, flavor: &str, python: &Path, temp: &Path, key: Option<&Path>) -> Result<Trial, String> {
    let folder = temp.join("trial");
    fs::create_dir(&folder).map_err(|error| format!("cannot make {}: {error}", folder.display()))?;
    certificate(&folder)?;
    let app = stage.at("app");
    let source = fs::read_to_string(app.join("vector.toml")).unwrap_or_default();
    let text = settings::for_trial(&source, flavor, &settings.sqlite, &folder)?;
    fs::write(app.join("vector.toml"), text).map_err(|error| format!("cannot write the vector.toml of the trial: {error}"))?;
    let port = free_port()?;
    let vector2 = |words: &[&str]| {
        let mut command = tools::python(python);
        command.args(["-I", "-B", "-u", "-m", "vector2"]).args(words).args(["--flavor", flavor]).current_dir(&app).stdin(Stdio::null());
        if let Some(key) = key {
            command.env("VECTOR_KEY_FILE", key);
        }
        command
    };
    if !settings.sqlite.is_empty() {
        // The empty files get their tables. When that fails, the start below says why.
        let _ = tools::output(&mut vector2(&["migrate"]));
    }
    let mut command = vector2(&["run", "--host", "127.0.0.1", "--port", &port.to_string()]);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let began = Instant::now();
    let mut running = Running(command.spawn().map_err(|error| format!("the package cannot be started here: {error}"))?);
    let lines = listen(&mut running.0);
    let mut said = Vec::new();
    while !said.last().is_some_and(|line: &String| line.starts_with("listening on ")) {
        match lines.recv_timeout(READY.saturating_sub(began.elapsed())) {
            Ok(line) => said.push(line),
            Err(why) => {
                let what = if why == RecvTimeoutError::Timeout { "did not listen within 60 seconds" } else { "ended at its start" };
                return Err(format!("it was started here and {what}:\n{}", tools::some_lines(&said.join("\n"), LINES)));
            }
        }
        if said.len() > 10_000 {
            return Err("it was started here, and it writes without an end before it listens".into());
        }
    }
    let ready_ms = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX);
    if settings.http_tcp {
        tools::output(tools::python(python).args(["-I", "-c", ASK, &port.to_string()]))
            .map_err(|why| format!("it was started here and does not answer /healthz:\n{why}"))?;
    }
    let memory_mb = memory(running.0.id());
    stop(&mut running.0, Duration::from_secs(settings.drain + 15))?;
    Ok(Trial::Started { ready_ms, memory_mb })
}

/// Every line of both outputs.
fn listen(child: &mut Child) -> mpsc::Receiver<String> {
    let (to, lines) = mpsc::channel();
    let read = |from: Box<dyn std::io::Read + Send>| {
        let to = to.clone();
        std::thread::spawn(move || {
            // Read to its end, so that the server never waits for a reader.
            for line in BufReader::new(from).split(b'\n').map_while(Result::ok) {
                let _ = to.send(String::from_utf8_lossy(&line).trim_end().to_owned());
            }
        });
    };
    if let Some(out) = child.stdout.take() {
        read(Box::new(out));
    }
    if let Some(errors) = child.stderr.take() {
        read(Box::new(errors));
    }
    lines
}

fn certificate(folder: &Path) -> Result<(), String> {
    let made = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).map_err(|error| error.to_string())?;
    let write = |name: &str, text: String| fs::write(folder.join(name), text).map_err(|error| format!("cannot write {name}: {error}"));
    write("trial.pem", made.cert.pem())?;
    write("trial.key", made.signing_key.serialize_pem())
}

fn free_port() -> Result<u16, String> {
    let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).and_then(|one| one.local_addr());
    Ok(socket.map_err(|error| format!("no free port: {error}"))?.port())
}

/// The memory that the process would free, in MB: its own, and its part of what it
/// shares (PSS).
fn memory(pid: u32) -> Option<f64> {
    let text = fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).ok()?;
    let line = text.lines().find_map(|line| line.strip_prefix("Pss:"))?;
    let kilobytes: f64 = line.trim().trim_end_matches("kB").trim().parse().ok()?;
    Some((kilobytes / 102.4).round() / 10.0)
}

#[cfg(unix)]
fn stop(child: &mut Child, patience: Duration) -> Result<(), String> {
    use rustix::process::{Pid, Signal, kill_process};
    let pid = i32::try_from(child.id()).ok().and_then(Pid::from_raw).ok_or("the server has no number")?;
    kill_process(pid, Signal::TERM).map_err(|error| format!("the server cannot be stopped: {error}"))?;
    let began = Instant::now();
    while began.elapsed() < patience {
        match child.try_wait().map_err(|error| error.to_string())? {
            Some(code) if code.success() => return Ok(()),
            Some(code) => return Err(format!("it was started here, and its stop ended with {code}")),
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    Err(format!("it was started here and did not stop within {} seconds", patience.as_secs()))
}

/// Windows sends no quiet stop to a program without a window of its own.
#[cfg(not(unix))]
fn stop(child: &mut Child, _patience: Duration) -> Result<(), String> {
    child.kill().and_then(|()| child.wait()).map(drop).map_err(|error| format!("the server cannot be stopped: {error}"))
}
