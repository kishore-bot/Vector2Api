//! `vector2 dev`: the parent process. It runs no app code itself; every version
//! of the app runs in a child process of its own.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::runtime::Builder;
use v2_config::{Config, Shape};
use v2_server::Signals;

use crate::debug::Debug;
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
    /// The service of a split app that the children of this plan are.
    pub service: Option<String>,
    /// The features of that service.
    pub features: Vec<String>,
    /// `--full`: every change starts a fresh process.
    pub full: bool,
    /// `--debug`: a port for a debugger, in every version. A debugger has threads,
    /// so no version is a fork.
    pub debug: Option<Debug>,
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
    let split = match services(&plan) {
        Ok(split) => split,
        Err(why) => {
            eprintln!("error: {why}");
            return 1;
        }
    };
    // Before anything starts: a later version only takes the port of the one before.
    let ports = split.iter().map(|one| one.debug).chain([plan.debug.filter(|_| split.is_empty())]);
    for debug in ports.flatten() {
        if let Err(why) = debug.free() {
            eprintln!("error: {why}");
            return 1;
        }
    }
    if split.is_empty() {
        return one(&Arc::new(plan));
    }
    // Each service is an app of its own: its own children, reloads and port.
    let codes: Vec<i32> = std::thread::scope(|scope| {
        let running: Vec<_> = split.iter().map(|plan| scope.spawn(move || one(plan))).collect();
        running.into_iter().map(|one| one.join().unwrap_or(1)).collect()
    });
    codes.into_iter().max().unwrap_or(0)
}

/// A plan for each `[services.NAME]` of a split app, with public ports one after
/// the other from `[server] port`. Empty for every other app. A file that cannot
/// be read gives none too: the child reports that error itself.
fn services(plan: &Plan) -> Result<Vec<Arc<Plan>>, String> {
    let Ok(mut config) = Config::open(&plan.folder, "dev", true) else {
        return Ok(Vec::new());
    };
    if !matches!(config.shape(), Ok(Some(Shape::Services))) {
        return Ok(Vec::new());
    }
    let base = plan.port.or_else(|| config.server().ok().map(|server| server.port));
    let base = base.unwrap_or(8443);
    let services = config.services().unwrap_or_default().into_iter();
    services
        .zip(0u16..)
        .map(|(service, at)| {
            // Port 0 picks a free one for each.
            let port = if base == 0 { 0 } else { base.saturating_add(at) };
            println!("service {} on port {port}", service.name);
            let debug = plan.debug.map(|debug| debug.of_service(at)).transpose()?;
            Ok(Arc::new(Plan {
                python: plan.python.clone(),
                target: plan.target.clone(),
                folder: plan.folder.clone(),
                host: plan.host.clone(),
                port: Some(port),
                service: Some(service.name),
                features: service.features,
                full: plan.full,
                debug,
            }))
        })
        .collect()
}

/// The supervisor of one app, or of one service.
fn one(plan: &Arc<Plan>) -> i32 {
    let runtime = match Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("error: cannot start the dev loop: {error}");
            return 1;
        }
    };
    runtime.block_on(session(plan))
}

async fn session(plan: &Arc<Plan>) -> i32 {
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
