//! One version of the app, under `vector2 dev`: started for it, or forked from
//! a template. It says `loaded` and what it has loaded, and runs its start hooks
//! while the version before still serves. Then it says `started`, waits for `go`,
//! opens its port and says `ready URL TIME`. With `@on_start(alone=True)` or a
//! debugger it says `loaded alone` and waits for `go` before the hooks.

use std::sync::{Arc, Mutex, PoisonError, mpsc};

use pyo3::exceptions::PyKeyboardInterrupt;
use pyo3::prelude::*;
use pyo3::types::{PyCFunction, PyDict, PyTuple};
use v2_cli::{Child, Gate, Reader, Writer};

use super::commands::run_dev_commands;
use super::debugging;
use super::load::load;
use super::{Failed, Outcome, loaded, say_circle, set_flavor};
use crate::host::{Server, switch_debug_on};

/// The link to `vector2 dev` that the environment names. It is read once and
/// removed, so no program that the app starts gets it.
pub(super) fn open_link(py: Python<'_>) -> Result<(Reader, Writer), Failed> {
    let environ = py.import("os")?.getattr("environ")?;
    let value: Option<String> = environ
        .call_method1("pop", (v2_cli::LINK_VARIABLE, py.None()))?
        .extract()?;
    let Some(value) = value else {
        return Err(Failed::Say(
            "this is started by vector2 dev, not by hand".into(),
        ));
    };
    v2_cli::connect_child(&value)
        .map_err(|error| Failed::Say(format!("cannot reach vector2 dev: {error}")))
}

pub(super) fn child_process(py: Python<'_>, child: Child) -> Outcome {
    let (reader, writer) = open_link(py)?;
    version(py, &child, reader, writer)
}

/// One version from its import to its end. Ctrl+C reaches the whole group: a
/// version that does not serve yet ends without a traceback, as `dev` does.
pub(super) fn version(py: Python<'_>, child: &Child, reader: Reader, writer: Writer) -> Outcome {
    match started(py, child, reader, writer) {
        Err(Failed::Raise(error)) if error.is_instance_of::<PyKeyboardInterrupt>(py) => Ok(130),
        other => other,
    }
}

fn started(py: Python<'_>, child: &Child, mut reader: Reader, writer: Writer) -> Outcome {
    let writer = Arc::new(Mutex::new(writer));
    set_flavor(py, "dev")?;
    if let Some(debug) = child.debug {
        // Before the switch: without the package the old version stays.
        debugging::installed(py)?;
        switch_debug_on();
        if debug.wait {
            debugging::open(py, debug)?;
        }
    }
    let app = load(py, &child.target).inspect_err(|failed| say_circle(py, failed, &child.target))?;
    // Read before the dev commands, which may import more.
    let record = loaded::record(py, &child.target);
    // The dev commands run before the switch. A refusal keeps the old version.
    let code = run_dev_commands(py, &app, &child.target.folder())?;
    if code != 0 {
        return Ok(code);
    }
    let say = |writer: &Mutex<Writer>, line: &str| {
        writer.lock().unwrap_or_else(PoisonError::into_inner).say(line)
    };
    // `loaded` first, so the switch does not wait for the list.
    let alone = child.debug.is_some() || app.get().starts_alone();
    let mut lines = vec![if alone { "loaded alone".to_string() } else { "loaded".to_string() }];
    lines.extend(record.map(|record| record.lines()).unwrap_or_default());
    lines.push("end".into());
    if say(&writer, &lines.join("\n")).is_err() {
        return Ok(1);
    }
    let mut port = None;
    if alone {
        let Some(given) = py.detach(|| v2_cli::wait_go(&mut reader)) else {
            return Ok(0);
        };
        port = given;
    }
    // Now: the version before this one has ended and left the port.
    if let Some(debug) = child.debug.filter(|debug| !debug.wait) {
        match debugging::open(py, debug) {
            Ok(()) => {}
            // The version before this one is gone: better no debugger than no app.
            Err(Failed::Say(why)) => eprintln!("warning: {why}. This version runs without a debugger"),
            Err(other) => return Err(other),
        }
    }
    let gate: Arc<Gate<Py<Server>>> = Arc::new(Gate::default());
    let ready = {
        let (writer, gate) = (writer.clone(), gate.clone());
        let target = child.target.clone();
        PyCFunction::new_closure(
            py,
            None,
            None,
            move |args: &Bound<'_, PyTuple>, _: Option<&Bound<'_, PyDict>>| {
                let Some(server) = args
                    .get_item(0)
                    .ok()
                    .and_then(|found| found.cast_into::<Server>().ok())
                else {
                    return;
                };
                let Ok(url) = server
                    .getattr("url")
                    .and_then(|url| url.extract::<String>())
                else {
                    return;
                };
                debugging::say_routes();
                let now = args.py().import("time").and_then(|time| time.call_method1("strftime", ("%H:%M:%S",)));
                let now = now.map(|now| now.to_string()).unwrap_or_default();
                let _ = say(&writer, &format!("ready {url} {now}"));
                // A stop must reach the server while the rest is read.
                gate.attach(server.unbind(), stop_server);
                // A service of a split app also says what it reaches.
                if let Some(mut lines) = loaded::reach(args.py(), &target) {
                    lines.push("end".into());
                    let _ = say(&writer, &lines.join("\n"));
                }
            },
        )?
    };
    let stops = gate.clone();
    let (go, gone) = mpsc::channel();
    v2_cli::watch_link(
        reader,
        {
            let go = go.clone();
            move |port| {
                let _ = go.send(Some(port));
            }
        },
        move || {
            let _ = go.send(None);
            stops.request(stop_server);
        },
    );
    let turn = match alone {
        true => None,
        false => Some(turn(py, writer, gone)?),
    };
    let options = PyDict::new(py);
    options.set_item("turn", turn)?;
    let host = child.host.as_deref();
    py.import("vector2._loop")?
        .call_method("run", (&app, host, port, &ready), Some(&options))?;
    Ok(0)
}

/// Says that the start hooks have ended, and waits until the version before has too.
/// Gives `(port,)`, or None when this version is not needed any more.
fn turn(py: Python<'_>, writer: Arc<Mutex<Writer>>, go: mpsc::Receiver<Option<Option<u16>>>) -> PyResult<Bound<'_, PyCFunction>> {
    let go = Mutex::new(go);
    PyCFunction::new_closure(py, None, None, move |args: &Bound<'_, PyTuple>, _: Option<&Bound<'_, PyDict>>| {
        args.py().detach(|| {
            let _ = writer.lock().unwrap_or_else(PoisonError::into_inner).say("started");
            go.lock().unwrap_or_else(PoisonError::into_inner).recv().ok().flatten().map(|port| (port,))
        })
    })
}

/// First stop drains the requests, the second cuts them off.
fn stop_server(server: &Py<Server>) {
    server.get().stop(false);
}
