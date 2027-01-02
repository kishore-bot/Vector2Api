//! One version of the app, as the parent sees it: a child process of its own,
//! or one that a template forked.

use std::collections::HashSet;
use std::time::Duration;

use tokio::process::{Child, Command};
use v2_config::{FLAVOR_VARIABLE, SERVICE_VARIABLE};

use crate::dev::Plan;
use crate::link::{Listen, Peer, VARIABLE};
use crate::process::Forked;
use crate::report::{MOST, Record};

/// How long a version may take to stop after one `stop` line.
const GRACE: Duration = Duration::from_secs(1);
/// Names the features of a service of a split app, so its version tells which
/// files they reach.
pub const REACH_VARIABLE: &str = "VECTOR_DEV_REACH";

#[cfg_attr(
    not(target_os = "linux"),
    allow(clippy::large_enum_variant, reason = "a forked process is an empty type there")
)]
enum Process {
    Child(Child),
    #[cfg_attr(not(target_os = "linux"), expect(dead_code, reason = "a template needs fork"))]
    Forked(Forked),
}

pub struct Version {
    process: Process,
    /// None when the child died before it said hello.
    peer: Option<Peer>,
}

/// The command of a child of `dev`. `word`: `_child` or `_template`.
pub fn command(plan: &Plan, word: &str, link: &str) -> Command {
    let mut command = Command::new(&plan.python);
    command.args(["-m", "vector2", word]).arg(&plan.target);
    if let Some(host) = &plan.host {
        command.arg("--host").arg(host);
    }
    if let Some(debug) = plan.debug {
        // The debugger would warn that Python's own frozen modules hide breakpoints.
        command.args(debug.words()).env("PYDEVD_DISABLE_FILE_VALIDATION", "1");
    }
    command.env(VARIABLE, link).env(FLAVOR_VARIABLE, "dev");
    if let Some(service) = &plan.service {
        command
            .env(SERVICE_VARIABLE, service)
            .env(REACH_VARIABLE, plan.features.join(","));
    }
    command
}

/// A listener and the value the child must send back.
pub async fn listen() -> Result<(Listen, String), String> {
    let failed = |error| format!("cannot open the link: {error}");
    let listen = Listen::bind().await.map_err(failed)?;
    let value = listen.variable().map_err(failed)?;
    Ok((listen, value))
}

impl Version {
    /// Starts the child and waits for its hello. The child keeps the terminal,
    /// so `breakpoint()` in the app works.
    pub async fn start(plan: &Plan) -> Result<Self, String> {
        let (listen, value) = listen().await?;
        let mut command = command(plan, "_child", &value);
        command.kill_on_drop(true);
        let mut child = command
            .spawn()
            .map_err(|error| format!("cannot start {}: {error}", plan.python))?;
        let peer = tokio::select! {
            peer = listen.accept() => peer,
            _ = child.wait() => None,
        };
        Ok(Self {
            process: Process::Child(child),
            peer,
        })
    }

    /// A version that a template forked and that was told to go on.
    #[cfg_attr(not(target_os = "linux"), expect(dead_code, reason = "a template needs fork"))]
    pub fn forked(process: Forked, peer: Peer) -> Self {
        Self {
            process: Process::Forked(process),
            peer: Some(peer),
        }
    }

    /// The text after `word`, or None when the child died or said something else.
    pub async fn says(&mut self, word: &str) -> Option<String> {
        match &mut self.peer {
            Some(peer) => peer.says(word).await,
            None => None,
        }
    }

    /// Reads what was loaded, up to `started`: the start hooks have run. None: one
    /// failed, or something else did.
    pub async fn started(&mut self, record: &mut Record) -> Option<()> {
        self.up_to("started", record).await.map(drop)
    }

    /// Reads up to `ready URL TIME`. Gives the address and the time of day.
    pub async fn ready(&mut self, record: &mut Record) -> Option<(String, String)> {
        let said = self.up_to("ready", record).await?;
        let (url, time) = said.trim().split_once(' ').unwrap_or((said.trim(), ""));
        Some((url.to_string(), time.to_string()))
    }

    /// Keeps what was loaded, until a line that starts with `word`. Gives its rest.
    async fn up_to(&mut self, word: &str, record: &mut Record) -> Option<String> {
        let peer = self.peer.as_mut()?;
        for _ in 0..MOST * 2 {
            let line = peer.line().await?;
            if let Some(rest) = line.strip_prefix(word).filter(|rest| rest.is_empty() || rest.starts_with(' ')) {
                return Some(rest.to_string());
            }
            if line != "end" && !record.take(&line) {
                return None;
            }
        }
        None
    }

    /// The files that a service reaches. Empty when they cannot be read, which
    /// keeps the service from being left as it is.
    pub async fn reach(&mut self) -> HashSet<String> {
        let mut found = HashSet::new();
        let Some(peer) = &mut self.peer else {
            return found;
        };
        for _ in 0..MOST {
            match peer.line().await {
                Some(line) if line == "end" => return found,
                Some(line) => match line.strip_prefix("reach\t") {
                    Some(path) => found.insert(path.to_string()),
                    None => break,
                },
                None => break,
            };
        }
        HashSet::new()
    }

    pub async fn tell(&mut self, line: &str) {
        if let Some(peer) = &mut self.peer {
            peer.tell(line).await;
        }
    }

    pub fn is_running(&mut self) -> bool {
        match &mut self.process {
            Process::Child(child) => matches!(child.try_wait(), Ok(None)),
            Process::Forked(process) => process.is_running(),
        }
    }

    /// Ends when the version has exited.
    pub async fn exited(&mut self) {
        match &mut self.process {
            Process::Child(child) => {
                let _ = child.wait().await;
            }
            Process::Forked(process) => process.exited().await,
        }
    }

    /// Asks twice to stop: the first drains the requests, the second cuts them
    /// off. Then kills the process.
    pub async fn stop(&mut self) {
        if !self.is_running() {
            return;
        }
        for _ in 0..2 {
            self.tell("stop").await;
            if tokio::time::timeout(GRACE, self.exited()).await.is_ok() {
                return;
            }
        }
        match &mut self.process {
            Process::Child(child) => {
                let _ = child.start_kill();
            }
            Process::Forked(process) => process.kill(),
        }
        self.exited().await;
    }
}
