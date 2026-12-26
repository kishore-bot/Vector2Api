//! `vector2 dev`: the parent process. It runs no app code itself; every version
//! of the app runs in a child process of its own.

use std::path::{Path, PathBuf};

use tokio::runtime::Builder;
use v2_config::Config;
use v2_server::Signals;

use crate::supervise::{Events, supervise};
use crate::texts;
use crate::watch::{Watcher, run as watch};

/// What the parent needs to start the children.
pub struct Plan {
    /// The Python of this process, from `sys.executable`.
    pub python: String,
    /// The target as typed. The child splits it again.
    pub target: String,
    /// The folder that is watched.
    pub folder: PathBuf,
    pub host: Option<String>,
    pub port: Option<u16>,
}

/// Serves until Ctrl+C or SIGTERM. Gives the exit code.
pub fn run(plan: Plan) -> i32 {
    if !plan.folder.is_dir() {
        eprintln!(
            "error: {}",
            texts::no_folder(&plan.folder.display().to_string())
        );
        return 1;
    }
    let runtime = match Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("error: cannot start the dev loop: {error}");
            return 1;
        }
    };
    runtime.block_on(session(&plan))
}

async fn session(plan: &Plan) -> i32 {
    let signals = match Signals::listen() {
        Ok(signals) => signals,
        Err(error) => {
            eprintln!("error: cannot listen for Ctrl+C: {error}");
            return 1;
        }
    };
    let (sender, changes) = tokio::sync::mpsc::channel(16);
    // The first snapshot is taken before the first child starts.
    tokio::spawn(watch(Watcher::new(plan.folder.clone()), sender));
    let mut events = Events::new(changes, signals);
    match supervise(plan, &mut events).await {
        Ok(()) => {
            println!("stopped");
            0
        }
        Err(message) => {
            eprintln!("error: {message}");
            1
        }
    }
}

/// Whether `[server] http_tcp` is off in `vector.toml`. Dev always runs the
/// `dev` flavor. A file that cannot be read gives false: the child reports that
/// error itself, so no hint is needed here.
pub fn http_tcp_off(folder: &Path) -> bool {
    let Ok(mut config) = Config::open(folder, "dev", true) else {
        return false;
    };
    matches!(config.server(), Ok(server) if !server.http_tcp)
}
