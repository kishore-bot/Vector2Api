//! A template of `vector2 dev`: it imports ahead, starts nothing, and forks.
//! It may fork only while it has one thread, and only what it has imported may
//! be in the copy: no open socket, database or file.

mod prepare;

use std::collections::HashSet;
use std::io::Write;
use std::time::Duration;

use pyo3::prelude::*;
use rustix::process::{Pid, Signal, WaitOptions, getppid, set_parent_process_death_signal, waitpid};
use v2_cli::report::Record;
use v2_cli::{Child, Heard, Reader, Writer};

use self::prepare::{cold, libraries, threads};
use super::child::{open_link, version};
use super::{Outcome, set_flavor};

/// How often a template looks for copies that have ended.
const IDLE: Duration = Duration::from_millis(200);
/// The signals that Ctrl+C and a stop send to the whole group. A template
/// ignores them and ends when its link does.
const QUIET: [&str; 2] = ["SIGINT", "SIGTERM"];

/// Ends without the `atexit` calls of what was imported: nothing was started.
fn leave(py: Python<'_>) -> ! {
    let flushed = py.import("sys").and_then(|sys| {
        sys.getattr("stdout")?.call_method0("flush")?;
        sys.getattr("stderr")?.call_method0("flush")
    });
    drop(flushed);
    let left = py.import("os").and_then(|os| os.call_method1("_exit", (0,)));
    drop(left);
    std::process::exit(0)
}

/// Dies with its parent. False when the parent is gone already.
fn die_with(parent: Option<i32>) -> bool {
    let set = set_parent_process_death_signal(Some(Signal::KILL)).is_ok();
    set && getppid().map(|pid| pid.as_raw_nonzero().get()) == parent
}

/// Ignores the signals of the group, and gives what handled them before.
fn ignore_signals(py: Python<'_>) -> PyResult<Vec<Py<PyAny>>> {
    let signal = py.import("signal")?;
    let ignored = signal.getattr("SIG_IGN")?;
    QUIET
        .iter()
        .map(|name| {
            let old = signal.call_method1("signal", (signal.getattr(*name)?, &ignored))?;
            Ok(old.unbind())
        })
        .collect()
}

/// Gives a version its signals back, unless an import set one of its own.
fn restore_signals(py: Python<'_>, before: &[Py<PyAny>]) -> PyResult<()> {
    let signal = py.import("signal")?;
    let ignored = signal.getattr("SIG_IGN")?;
    for (name, old) in QUIET.iter().zip(before) {
        let number = signal.getattr(*name)?;
        if signal.call_method1("getsignal", (&number,))?.eq(&ignored)? {
            signal.call_method1("signal", (&number, old))?;
        }
    }
    Ok(())
}

fn say(writer: &mut Writer, lines: &[String]) -> bool {
    writer.say(&lines.join("\n")).is_ok()
}

pub(super) fn template_process(py: Python<'_>, child: &Child) -> Outcome {
    let before = ignore_signals(py)?;
    let parent = std::env::var(v2_cli::PARENT_VARIABLE).ok();
    if !die_with(parent.and_then(|pid| pid.parse().ok())) {
        leave(py);
    }
    let (mut reader, mut writer) = open_link(py)?;
    set_flavor(py, "dev")?;
    let mut record = Record::default();
    let mut hot = Vec::new();
    let mut copies: HashSet<i32> = HashSet::new();
    loop {
        reap(&mut copies);
        let line = match py.detach(|| reader.heard(IDLE)) {
            Heard::Line(line) => line,
            Heard::Idle => continue,
            Heard::End => break,
        };
        if record.take(&line) {
            continue;
        }
        if let Some(path) = line.strip_prefix("hot\t") {
            hot.push(path.to_string());
        } else if line == "libraries" || line == "cold" {
            let made = match line.as_str() {
                "libraries" => libraries(py, &child.target, &record),
                _ => cold(py, &child.target, &record, &hot),
            };
            let (mut lines, last) = match made {
                Ok(lines) => (lines, "ready".to_string()),
                Err(why) => (Vec::new(), format!("no {}", why.replace('\n', " "))),
            };
            let failed = last != "ready";
            lines.push(last);
            if !say(&mut writer, &lines) || failed {
                leave(py);
            }
        } else if line == "version" {
            // Before the signals: on Python 3.14 it imports, and Ctrl+C would show a traceback.
            py.import("importlib")?.call_method0("invalidate_caches")?;
            restore_signals(py, &before)?;
            return version(py, child, reader, writer);
        } else if let Some(pid) = line.strip_prefix("reap ") {
            copies.extend(pid.parse::<i32>().ok());
        } else if let Some(value) = line.strip_prefix("fork ")
            && let Some((new_reader, new_writer)) = fork(py, value)?
        {
            // This is the copy. The link of the template closes here, and only here.
            (reader, writer) = (new_reader, new_writer);
            copies.clear();
            hot.clear();
            record = Record::default();
        }
    }
    drop((reader, writer));
    // A copy would get the signal of this process's death, so it waits for all.
    py.detach(|| while matches!(waitpid(None, WaitOptions::empty()), Ok(Some(_))) {});
    leave(py)
}

/// Forgets the copies that have ended. The parent says which may be reaped, so
/// it never holds a number that another process got.
fn reap(copies: &mut HashSet<i32>) {
    copies.retain(|pid| {
        matches!(waitpid(Pid::from_raw(*pid), WaitOptions::NOHANG), Ok(None))
    });
}

/// Some in the copy, with its own link.
fn fork(py: Python<'_>, value: &str) -> PyResult<Option<(Reader, Writer)>> {
    let sys = py.import("sys")?;
    // What is in a buffer now would be printed twice.
    sys.getattr("stdout")?.call_method0("flush")?;
    sys.getattr("stderr")?.call_method0("flush")?;
    drop(std::io::stdout().flush());
    if threads() != 1 {
        if let Ok((_, mut writer)) = v2_cli::connect_child(value) {
            drop(writer.say("no the template has more than one thread"));
        }
        return Ok(None);
    }
    let template = std::process::id();
    let os = py.import("os")?;
    if os.call_method0("fork")?.extract::<i32>()? != 0 {
        return Ok(None);
    }
    let parent = i32::try_from(template).ok();
    let link = v2_cli::connect_child(value).ok().filter(|_| die_with(parent));
    let Some((mut reader, mut writer)) = link else {
        leave(py);
    };
    let said = writer.say(&format!("pid {}", std::process::id()));
    if said.is_err() || py.detach(|| reader.line()).as_deref() != Some("held") {
        leave(py);
    }
    Ok(Some((reader, writer)))
}
