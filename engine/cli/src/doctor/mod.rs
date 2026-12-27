//! `vector2 doctor`: whether this computer can run the app of this folder. It
//! changes nothing: no file, no certificate, no database. The app is not imported.
//! It runs only as a command, never in a served app. Exit code 1: a fault.

mod certs;
mod modules;
mod network;
mod report;
mod system;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::time::Duration;

use v2_config::{Config, EntryKind, EventLoop, ServerSettings};

use crate::args_checks::Doctor;
use certs::Use;
use report::Report;

/// What only the running Python knows.
pub struct Facts {
    /// `sys.version_info`, major and minor.
    pub python: (u8, u8),
    /// The error of `import uvloop`.
    pub uvloop: Result<(), String>,
    /// The `vector2` package folder of that Python.
    pub package: PathBuf,
}

/// Runs the checks, prints them and gives the exit code.
#[must_use]
pub fn doctor(asked: &Doctor, facts: &Facts) -> i32 {
    let report = examine(asked, facts);
    match asked.json {
        true => print!("{}", report.json()),
        false => print!("{}", report.text()),
    }
    report.code()
}

fn examine(asked: &Doctor, facts: &Facts) -> Report {
    let mut report = Report::default();
    system::runtime(&mut report, facts);
    let folder = asked.target.folder();
    let source = &asked.target.source;
    if source != "app.py" && source.ends_with(".py") && !Path::new(source).is_file() {
        report.fault("app", format!("no such file: {source}"), "Give --app the file of the app");
        return report;
    }
    system::limits(&mut report, &folder);
    let read = settings(&folder, &asked.flavor);
    let (server, used, entries, cache) = match read {
        Ok(read) => {
            let text = match folder.join(v2_config::FILE).is_file() {
                true => "readable; `vector2 check` looks at every setting",
                false => "none here, the defaults are used",
            };
            report.ok("vector.toml", text);
            read
        }
        Err(error) => {
            report.fault("vector.toml", error, "Correct it; vector2 check says more");
            report.warning("port", "not checked, and no database and certificate", "Correct vector.toml first");
            modules::check(&mut report, facts, &folder, &[]);
            return report;
        }
    };
    system::event_loop(&mut report, facts, server.event_loop == EventLoop::Uvloop);
    modules::check(&mut report, facts, &folder, &used);
    network::port(&mut report, &server);
    certificates(&mut report, &folder, &asked.flavor, &server);
    network::databases(&mut report, &folder, &entries, network::WAIT);
    if let Some(pairs) = cache {
        network::cache(&mut report, &pairs, network::WAIT);
    }
    for entry in &entries {
        if let Some(ca) = entry.table.get("ca").and_then(toml::Value::as_str) {
            let name = format!("certificate of {}", entry.path());
            certs::check(&mut report, &name, &folder.join(ca), Use::Trusted);
        }
    }
    report
}

/// The server, the modules in use, the database entries and `[cache]`.
type Settings = (ServerSettings, Vec<String>, Vec<EntryKind>, Option<Vec<(String, String)>>);

fn settings(folder: &Path, flavor: &str) -> Result<Settings, String> {
    let text = |error: v2_core::StartupError| error.to_string();
    // Sealed: no secret is opened.
    let mut config = Config::open(folder, flavor, true).map_err(text)?;
    let server = config.server().map_err(text)?;
    let used = config.module_names().map_err(text)?;
    let cache = config.shared_server().map_err(text)?;
    Ok((server, used, config.entry_kinds(), cache))
}

fn certificates(report: &mut Report, folder: &Path, flavor: &str, server: &ServerSettings) {
    match (&server.cert, &server.key) {
        (Some(cert), Some(key)) => {
            certs::check(report, "certificate", cert, Use::Chain);
            if !key.is_file() {
                report.fault("certificate key", format!("no file {}", key.display()), "Set key in [server]");
            }
        }
        (None, None) if flavor == "dev" => {
            let made = folder.join(".vector").join("cert.pem");
            if !made.is_file() {
                report.ok("certificate", "dev makes its own at the first start");
            } else if renewed_at_start(&made) {
                report.ok("certificate", "the next start of dev makes a new one");
            } else {
                certs::check(report, "certificate (dev)", &made, Use::Chain);
            }
        }
        (None, None) => report.fault(
            "certificate",
            format!("the flavor {flavor} needs one"),
            "Set cert and key in [server]",
        ),
        _ => report.fault("certificate", "cert and key go together", "Set both in [server], or neither"),
    }
}

/// The rule of `v2-server` (`dev_cert.rs`): a pair without its key, or a file
/// older than 300 days, is made again.
fn renewed_at_start(cert: &Path) -> bool {
    const KEPT: Duration = Duration::from_secs(300 * 24 * 60 * 60);
    let age = std::fs::metadata(cert).and_then(|meta| meta.modified()).ok();
    let old = age.and_then(|made| made.elapsed().ok()).is_some_and(|age| age >= KEPT);
    old || !cert.with_file_name("key.pem").is_file()
}
