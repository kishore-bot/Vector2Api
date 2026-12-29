//! `vector2 explain`: what the app is made of, read from the app as the engine
//! read it. No port, no module is opened, so no database. `--json` answers in the
//! shape of `v2-studio-format`; no value of a secret is in it.

use pyo3::exceptions::PyKeyboardInterrupt;
use pyo3::prelude::*;
use v2_cli::Explain as Asked;
use v2_studio_format::{Explain, FORMAT};

use super::check::{of_failure, redacted};
use super::load::load;
use super::{Failed, Outcome, set_flavor};
use crate::host::{seal, want_atlas};

pub(super) fn explain_app(py: Python<'_>, asked: Asked) -> Outcome {
    seal();
    want_atlas();
    let folder = asked.target.folder();
    let folder = std::path::absolute(&folder).unwrap_or(folder);
    set_flavor(py, &asked.flavor)?;
    let explain = match load(py, &asked.target) {
        Ok(app) => match &app.get().atlas {
            Some(atlas) => (**atlas).clone(),
            None => failed("the app was made before explain began".into()),
        },
        Err(Failed::Raise(error)) if error.is_instance_of::<PyKeyboardInterrupt>(py) => {
            return Err(Failed::Raise(error));
        }
        Err(error) if !asked.json => return Err(error),
        Err(error) => {
            let why = of_failure(py, &error, &folder);
            failed(match why.at {
                Some(at) => format!("{}:{}: {}", at.file, at.line, why.text),
                None => why.text,
            })
        }
    };
    // What the app printed while it was imported comes first.
    let flushed = py.import("sys").and_then(|sys| sys.getattr("stdout")?.call_method0("flush"));
    if let Err(error) = flushed {
        error.print(py);
    }
    if !asked.json {
        print!("{}", text(&explain));
        return Ok(i32::from(explain.error.is_some()));
    }
    let answer = serde_json::to_string(&explain).map_err(|error| Failed::Say(error.to_string()))?;
    println!("\n{answer}");
    Ok(i32::from(explain.error.is_some()))
}

fn failed(error: String) -> Explain {
    Explain { format: FORMAT, error: Some(redacted(&error)), ..Explain::default() }
}

/// The short form for a terminal.
fn text(explain: &Explain) -> String {
    let mut out = String::new();
    let mut line = |text: String| {
        out.push_str(&text);
        out.push('\n');
    };
    if let Some(error) = &explain.error {
        line(format!("error: {error}"));
    }
    line(format!("app {} ({})", explain.app, explain.shape));
    for feature in &explain.features {
        line(format!("feature {}", feature.name));
    }
    line(format!("\nways into the app ({}):", explain.ways.len()));
    for way in &explain.ways {
        let handler = way.handler.as_ref().map_or(String::new(), |handler| format!(" -> {handler}"));
        let at = way.at.as_ref().map_or(String::new(), |at| format!("  ({}:{})", at.file, at.line));
        line(format!("  {:<8} {}{handler}\n           {}{at}", way.kind, way.name, way.who));
    }
    if !explain.routes.is_empty() {
        line("\nroutes:".into());
        for route in &explain.routes {
            // The first note says whether Python runs for it.
            let speed = route.notes.first().map_or("", String::as_str);
            line(format!("  {} {}: {speed}", route.method, route.path));
        }
    }
    if !explain.tables.is_empty() {
        line("\ntables:".into());
        for table in &explain.tables {
            line(format!("  {}: {}", table.name, table.used_by.join(", ")));
        }
    }
    if !explain.events.is_empty() {
        line("\nevents:".into());
        for event in &explain.events {
            let durable = if event.durable { " (durable)" } else { "" };
            line(format!(
                "  {}{durable}: sent by [{}], read by [{}]",
                event.id,
                event.sent_by.join(", "),
                event.received_by.join(", ")
            ));
        }
    }
    if !explain.open_reads.is_empty() {
        line("\nreads that see every row, past a rule of only:".into());
        for read in &explain.open_reads {
            line(format!(
                "  {} can reach {} through {} (rule for {})",
                read.entry,
                read.model,
                read.through,
                read.permissions.join(", ")
            ));
        }
    }
    out
}
