//! `vector2 report`: what the maker of the engine needs to find a fault or a loss
//! of speed. It is a text that the developer reads and sends, or not: only `--send`
//! opens a connection, after a typed yes. Nothing of the app is in it, not even the
//! name of a route.

mod send;
mod speed;
mod text;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;
use v2_config::Config;
use v2_faults::{Seen, Whose};

use crate::target::Target;

/// `report [--app FILE] [--flavor F] [--save FILE | --send | --clear]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trouble {
    pub target: Target,
    pub flavor: String,
    pub save: Option<PathBuf>,
    /// Forget the kept failures.
    pub clear: bool,
    /// Send it to the maker, after a yes.
    pub send: bool,
}

/// What only the running Python knows.
pub struct Here {
    pub python: PathBuf,
    /// Such as `3.15.3`.
    pub version: String,
    pub engine: String,
}

const WHERE: &str = "https://github.com/kishore-bot/Vector2Api/issues/new?template=report.yml";
const PULSE_TIME: Duration = Duration::from_secs(30);

pub(crate) struct Facts {
    pub engine: String,
    pub python: String,
    pub system: String,
    pub processors: usize,
    pub flavor: String,
    /// `workers = 4` and the like: numbers and fixed words only.
    pub settings: Vec<String>,
    /// Modules of ours that are in use.
    pub modules: Vec<String>,
    pub faults: Vec<Seen>,
    pub speed: Result<speed::Speed, String>,
}

/// Names that the catalog knows: another one is a module of the app.
fn known(name: &str) -> bool {
    crate::catalog::any(name).is_some()
}

fn settings(folder: &Path, flavor: &str) -> (Vec<String>, Vec<String>, bool) {
    let Ok(mut config) = Config::open(folder, flavor, true) else {
        return (vec!["vector.toml cannot be read".into()], Vec::new(), false);
    };
    let mut told = Vec::new();
    if let Ok(server) = config.server() {
        told.push(format!("event loop = {:?}", server.event_loop).to_lowercase());
        told.push(format!("over TCP too = {}", server.http_tcp));
    }
    let used = config.module_names().unwrap_or_default();
    let own = used.iter().filter(|name| !known(name)).count();
    let mut modules: Vec<String> = used.iter().filter(|name| known(name)).cloned().collect();
    if own > 0 {
        modules.push(format!("and {own} of the app"));
    }
    let pulse = used.iter().any(|name| name == "pulse");
    (told, modules, pulse)
}

/// `vector2 pulse --json` in a process of its own, as the dashboard does.
fn pulse(asked: &Trouble, here: &Here) -> Result<Value, String> {
    let mut command = Command::new(&here.python);
    command.args(["-m", "vector2", "pulse", "--json", "--app", &asked.target.text, "--flavor", &asked.flavor]);
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("vector2 pulse cannot be started: {error}"))?;
    let out = child.stdout.take();
    let reader = std::thread::spawn(move || out.and_then(|out| std::io::read_to_string(out).ok()).unwrap_or_default());
    let end = Instant::now() + PULSE_TIME;
    while matches!(child.try_wait(), Ok(None)) {
        if Instant::now() > end {
            let _ = child.kill();
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.wait();
    let text = reader.join().unwrap_or_default();
    let line = text.lines().rev().find(|line| line.starts_with('{'));
    line.and_then(|line| serde_json::from_str(line).ok())
        .ok_or_else(|| "no running app was found. Run this command while the app is running and slow".into())
}

fn gather(asked: &Trouble, here: &Here) -> Facts {
    let folder = asked.target.folder();
    let (settings, modules, has_pulse) = settings(&folder, &asked.flavor);
    let speed = match has_pulse {
        true => pulse(asked, here).map(|told| speed::of(&told)),
        false => Err("not measured. Run `vector2 install pulse`, set [pulse] enabled = true, and start the app again".into()),
    };
    Facts {
        engine: here.engine.clone(),
        python: here.version.clone(),
        system: format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
        processors: std::thread::available_parallelism().map_or(0, usize::from),
        flavor: asked.flavor.clone(),
        settings,
        modules,
        faults: v2_faults::read(&folder),
        speed,
    }
}

/// Prints the report, or writes it, and says how to send it.
#[must_use]
pub fn trouble(asked: &Trouble, here: &Here) -> i32 {
    let folder = asked.target.folder();
    if asked.clear {
        return match v2_faults::clear(&folder) {
            Ok(()) => {
                println!("The kept failures are forgotten.");
                0
            }
            Err(error) => {
                eprintln!("error: they cannot be removed: {error}");
                1
            }
        };
    }
    let facts = gather(asked, here);
    let report = text::report(&facts);
    let own = facts.faults.iter().any(|one| one.fault.whose == Whose::App || one.fault.whose == Whose::Library);
    match &asked.save {
        Some(path) => {
            if let Err(error) = std::fs::write(path, &report) {
                eprintln!("error: cannot write {}: {error}", path.display());
                return 1;
            }
            println!("Written: {}. Nothing was sent.", path.display());
        }
        None if asked.send => {
            println!("{report}");
            let config = Config::open(&folder, &asked.flavor, true).ok();
            let Some(address) = config.map(|config| config.maker_server()) else {
                eprintln!("error: vector.toml cannot be read, so nothing was sent. Paste the text here: {WHERE}");
                return 1;
            };
            if let Err(why) = send::send(&facts, &address) {
                eprintln!("error: {why}: {WHERE}");
                return 1;
            }
            return 0;
        }
        None => println!("{report}\nNothing was sent."),
    }
    println!("Read it. To help, paste it here: {WHERE}");
    if own {
        println!("Failures of your own code or of another library are only counted. Look at the log for them.");
    }
    0
}
