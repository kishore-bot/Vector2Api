//! `vector2 pulse` as a child: it loads the app, this program does not.

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;

use crate::read::{self, MOST_LINE, MOST_REPORT};

/// Importing a large app and reading the files takes less than this.
const REPORT_TIME: Duration = Duration::from_secs(30);

/// Which app, as the developer named it.
#[derive(Debug, Clone, Default)]
pub(crate) struct App {
    pub target: Option<String>,
    pub flavor: Option<String>,
}

/// `vector2` of the environment of this program.
fn vector2() -> PathBuf {
    let beside = std::env::current_exe()
        .ok()
        .and_then(|own| own.parent().map(|bin| bin.join(format!("vector2{}", std::env::consts::EXE_SUFFIX))));
    beside.filter(|file| file.is_file()).unwrap_or_else(|| "vector2".into())
}

fn command(app: &App, follow: bool) -> Command {
    let mut command = Command::new(vector2());
    command.arg("pulse").arg("--json");
    if follow {
        command.arg("--follow");
    }
    if let Some(target) = &app.target {
        command.arg("--app").arg(target);
    }
    if let Some(flavor) = &app.flavor {
        command.arg("--flavor").arg(flavor);
    }
    command.stdin(Stdio::null()).stdout(Stdio::piped()).kill_on_drop(true);
    command
}

/// The next line, cut at the limit; the rest of a long line is thrown away.
pub(crate) async fn line(input: &mut (impl AsyncBufRead + Unpin)) -> Option<String> {
    let mut bytes = Vec::new();
    let most = MOST_LINE as u64;
    if (&mut *input).take(most).read_until(b'\n', &mut bytes).await.ok()? == 0 {
        return None;
    }
    let mut rest = Vec::new();
    let mut whole = bytes.ends_with(b"\n") || bytes.len() < MOST_LINE;
    while !whole {
        rest.clear();
        let read = (&mut *input).take(most).read_until(b'\n', &mut rest).await.ok()?;
        whole = read == 0 || rest.ends_with(b"\n");
    }
    Some(String::from_utf8_lossy(&bytes).trim_end().to_owned())
}

/// Sends every line of `from`. A full queue drops the line and counts it.
fn pass(from: impl tokio::io::AsyncRead + Unpin + Send + 'static, to: mpsc::Sender<String>, dropped: Arc<AtomicU64>) {
    tokio::spawn(async move {
        let mut input = BufReader::new(from);
        while let Some(found) = line(&mut input).await {
            if let Err(mpsc::error::TrySendError::Full(_)) = to.try_send(found) {
                dropped.fetch_add(1, Relaxed);
            }
        }
    });
}

/// Starts `--follow`. `lines` closes when both outputs of the child have ended.
pub(crate) fn follow(app: &App, lines: mpsc::Sender<String>, dropped: &Arc<AtomicU64>) -> Result<Child, String> {
    let mut child = command(app, true)
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("cannot start vector2 pulse: {error}. Run this in the environment of the app."))?;
    if let Some(out) = child.stdout.take() {
        pass(out, lines.clone(), dropped.clone());
    }
    if let Some(errors) = child.stderr.take() {
        pass(errors, lines, dropped.clone());
    }
    Ok(child)
}

/// One `vector2 pulse --json`, with a limit of time and of size.
pub(crate) async fn report(app: App) -> Result<read::Report, String> {
    let mut child = command(&app, false)
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("cannot start vector2 pulse: {error}"))?;
    let (Some(out), Some(errors)) = (child.stdout.take(), child.stderr.take()) else {
        return Err("vector2 pulse gave no output".to_owned());
    };
    let mut bytes = Vec::new();
    let mut limited = out.take(MOST_REPORT as u64);
    // Read beside the answer: a command that fails says why on this output.
    let both = async { tokio::join!(limited.read_to_end(&mut bytes), why(errors)) };
    let why = match tokio::time::timeout(REPORT_TIME, both).await {
        Ok((Ok(_), why)) => why,
        Ok((Err(error), _)) => return Err(format!("cannot read vector2 pulse: {error}")),
        Err(_) => return Err("vector2 pulse --json did not answer in 30 s".to_owned()),
    };
    // The child is killed when it is dropped, if it still runs.
    read::report(&String::from_utf8_lossy(&bytes)).map_err(|missing| why.unwrap_or(missing))
}

/// The last line that names an error, read to the end so the child never waits.
async fn why(errors: impl tokio::io::AsyncRead + Unpin) -> Option<String> {
    let mut input = BufReader::new(errors);
    let mut found = None;
    while let Some(text) = line(&mut input).await {
        if text.starts_with("error") {
            found = Some(crate::clean::text(&text));
        }
    }
    found
}
