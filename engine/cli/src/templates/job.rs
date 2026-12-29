//! Making a template, and asking one for a fork.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::process::Child;
use tokio::sync::Mutex;

use crate::dev::Plan;
use crate::link::Peer;
use crate::process::{Forked, Reaps, taken};
use crate::report::{MOST, Record};
use crate::version::{command, listen};
use crate::watch::{Stamp, stamp};

/// How long a copy may take to appear and say its number.
const FORK_WAIT: Duration = Duration::from_secs(3);
/// How long the imports of a template may take.
const IMPORT_WAIT: Duration = Duration::from_secs(120);

/// The environment variable that tells a template the number of `vector2 dev`.
pub const PARENT_VARIABLE: &str = "VECTOR_DEV_PARENT";

/// The template with the libraries and no file of the app.
pub struct Zero {
    pub peer: Peer,
    pub reaps: Reaps,
    child: Option<Child>,
    /// The files and `site-packages` folders of its libraries, as they were.
    pub stamps: Vec<(PathBuf, Option<Stamp>)>,
    /// The top names of its modules.
    pub names: HashSet<String>,
}

impl Drop for Zero {
    /// The link closes with the peer, and the template ends when its children
    /// have. It is only waited for here, never killed.
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn(async move { child.wait().await });
        }
    }
}

/// The template that also has the files of the app that are not hot.
pub struct One {
    pub peer: Peer,
    pub reaps: Reaps,
    pid: u32,
    zero: Reaps,
    /// The files of the app that it has imported.
    pub held: HashSet<String>,
    /// The other files of the app that it read while it imported.
    pub data: Vec<(PathBuf, Stamp)>,
}

impl Drop for One {
    fn drop(&mut self) {
        // Zero reaps it once it has ended.
        self.zero.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(self.pid);
    }
}

/// Asks a template for a copy of itself with a link of its own. It is short, and
/// it must not be given up half way, or a process would be lost.
pub async fn fork(template: &mut Peer, reaps: &Reaps) -> Result<(Forked, Peer), String> {
    for pid in taken(reaps) {
        template.tell(&format!("reap {pid}")).await;
    }
    let (listen, value) = listen().await?;
    template.tell(&format!("fork {value}")).await;
    let made = async {
        let mut peer = listen.accept().await?;
        let line = peer.line().await?;
        Some((peer, line))
    };
    let Ok(Some((mut peer, line))) = tokio::time::timeout(FORK_WAIT, made).await else {
        return Err("the template gave no copy of itself".into());
    };
    if let Some(why) = line.strip_prefix("no ") {
        return Err(why.to_string());
    }
    let pid = line.strip_prefix("pid ").and_then(|pid| pid.parse().ok());
    let pid: u32 = pid.ok_or("the copy of the template did not say its number")?;
    let process = Forked::hold(pid, reaps.clone())
        .map_err(|error| format!("cannot hold the new process: {error}"))?;
    peer.tell("held").await;
    Ok((process, peer))
}

/// Gives a template what it needs to import, then `word`.
async fn ask(peer: &mut Peer, record: &Record, hot: &[String], word: &str) {
    let mut lines = record.lines();
    lines.extend(hot.iter().map(|path| format!("hot\t{path}")));
    lines.push(word.into());
    peer.tell(&lines.join("\n")).await;
}

/// The lines of a template up to `ready`. `no REASON` is the error.
async fn answer(peer: &mut Peer, mut take: impl FnMut(&str)) -> Result<(), String> {
    let read = async {
        for _ in 0..MOST * 2 {
            let line = peer.line().await.ok_or("the template ended while it imported")?;
            if line == "ready" {
                return Ok(());
            }
            if let Some(why) = line.strip_prefix("no ") {
                return Err(why.to_string());
            }
            take(&line);
        }
        Err("the template said too much".to_string())
    };
    tokio::time::timeout(IMPORT_WAIT, read)
        .await
        .unwrap_or_else(|_| Err("the imports of the template took too long".into()))
}

pub async fn build_zero(plan: Arc<Plan>, record: Record) -> Result<Zero, String> {
    let (listen, value) = listen().await?;
    let mut command = command(&plan, "_template", &value);
    command.env(PARENT_VARIABLE, std::process::id().to_string());
    let mut child = command
        .spawn()
        .map_err(|error| format!("cannot start {}: {error}", plan.python))?;
    let hello = tokio::select! {
        peer = listen.accept() => peer,
        _ = child.wait() => None,
    };
    let Some(mut peer) = hello else {
        let _ = child.start_kill();
        return Err("the template did not start".into());
    };
    ask(&mut peer, &record, &[], "libraries").await;
    let (mut stamps, mut names) = (Vec::new(), HashSet::new());
    let answered = answer(&mut peer, |line| match line.split_once('\t') {
        Some(("path", path)) => {
            let path = PathBuf::from(path);
            let now = stamp(&path);
            stamps.push((path, now));
        }
        Some(("name", name)) => {
            names.insert(name.to_string());
        }
        _ => {}
    })
    .await;
    if let Err(why) = answered {
        // It has no children yet.
        let _ = child.start_kill();
        let _ = child.wait().await;
        return Err(why);
    }
    Ok(Zero {
        peer,
        reaps: Reaps::default(),
        child: Some(child),
        stamps,
        names,
    })
}

pub async fn build_one(zero: Arc<Mutex<Zero>>, record: Record, hot: Vec<String>) -> Result<One, String> {
    let (process, mut peer, zero) = {
        let mut zero = zero.lock().await;
        let reaps = zero.reaps.clone();
        let (process, peer) = fork(&mut zero.peer, &reaps).await?;
        (process, peer, reaps)
    };
    ask(&mut peer, &record, &hot, "cold").await;
    let (mut held, mut data) = (HashSet::new(), Vec::new());
    let mut read = Record::default();
    answer(&mut peer, |line| {
        if let Some(rest) = line.strip_prefix("data\t") {
            let mut parts = rest.splitn(3, '\t');
            let at = parts.next().and_then(|one| one.parse().ok());
            let size = parts.next().and_then(|one| one.parse().ok());
            if let (Some(at), Some(size), Some(path)) = (at, size, parts.next()) {
                data.push((PathBuf::from(path), (at, size)));
            }
        } else {
            read.take(line);
        }
    })
    .await?;
    held.extend(read.files.into_iter().map(|one| one.path));
    Ok(One {
        peer,
        reaps: Reaps::default(),
        pid: process.release(),
        zero,
        held,
        data,
    })
}
