//! Python, the engine and uvloop, and what the system gives: disk and open files.

use std::path::Path;

use v2_config::EventLoop;

use super::Facts;
use super::report::Report;
use crate::pythons;

pub(super) fn runtime(report: &mut Report, facts: &Facts) {
    match facts.python {
        (major, minor) if pythons::is_known(facts.python) => report.ok("python", format!("{major}.{minor}")),
        (major, minor) => report.fault(
            "python",
            format!("{major}.{minor}, the engine is built for {}", pythons::named()),
            "Make the environment again: uv venv --python 3.15, then uv sync",
        ),
    }
    let version = engine_version(&facts.package);
    report.ok("engine", format!("loaded, version {}", version.as_deref().unwrap_or(crate::texts::VERSION)));
}

/// The version of the installed engine wheel, from its `.dist-info` folder.
pub(super) fn engine_version(package: &Path) -> Option<String> {
    let entries = std::fs::read_dir(package.parent()?).ok()?;
    entries.flatten().find_map(|entry| {
        let name = entry.file_name();
        let version = name.to_str()?.strip_prefix("vector2api-")?.strip_suffix(".dist-info")?;
        Some(version.to_owned())
    })
}

pub(super) fn event_loop(report: &mut Report, facts: &Facts, wanted: EventLoop) {
    match (&facts.uvloop, wanted) {
        (_, EventLoop::Vector2loop) => report.ok("event loop", "vector2loop, part of the engine"),
        (_, EventLoop::Asyncio) => report.ok("event loop", "asyncio: vector.toml says so"),
        (Ok(()), EventLoop::Uvloop) => report.ok("event loop", "uvloop, can be imported"),
        (Err(_), EventLoop::Uvloop) if !cfg!(unix) => {
            report.ok("event loop", "uvloop does not run on this system, asyncio is used");
        }
        (Err(error), EventLoop::Uvloop) => report.warning(
            "event loop",
            format!("uvloop cannot be imported ({error}), asyncio is used, which is slower"),
            "Run: uv sync, or take out loop in [server]",
        ),
    }
}

#[cfg(target_os = "linux")]
pub(super) fn limits(report: &mut Report, folder: &Path) {
    use rustix::process::{Resource, getrlimit};

    const MIB: u64 = 1 << 20;
    match rustix::fs::statvfs(folder) {
        Ok(disk) => {
            let free = disk.f_bavail.saturating_mul(disk.f_frsize) / MIB;
            let text = format!("{free} MiB free in the folder of the app");
            match free {
                0..100 => report.fault("disk", text, "Free space on this disk"),
                100..1024 => report.warning("disk", text, "Free space before it runs out"),
                _ => report.ok("disk", text),
            }
        }
        Err(error) => report.warning("disk", format!("not checked: {error}"), "Look with df -h"),
    }
    match getrlimit(Resource::Nofile).current {
        Some(limit) if limit < 4096 => report.warning(
            "open files",
            format!("the limit is {limit}, too low for many connections"),
            "Run: ulimit -n 65535, or set LimitNOFILE in the service file",
        ),
        Some(limit) => report.ok("open files", format!("the limit is {limit}")),
        None => report.ok("open files", "no limit"),
    }
}

#[cfg(not(target_os = "linux"))]
pub(super) fn limits(report: &mut Report, _folder: &Path) {
    report.ok("disk", "not checked on this system");
    report.ok("open files", "not checked on this system");
}
