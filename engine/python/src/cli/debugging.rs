//! `--debug` in one version of the app: opens the port of the debugger. The only
//! Python in it are the calls of `debugpy`, the debugger of VS Code.

use std::time::Duration;

use pyo3::prelude::*;
use pyo3::types::PyDict;
use v2_cli::debug::{Debug, NEEDS_PACKAGE, PATH_VARIABLE};

use super::Failed;
use crate::host::debugged_routes;

/// How often it is asked whether a debugger has come.
const LOOK: Duration = Duration::from_millis(250);

/// Whether the package can be imported. It is not imported here. The one of an
/// editor (`PATH_VARIABLE`) comes last in `sys.path`, so it hides no package of
/// the app, and only when the app has none.
pub(super) fn installed(py: Python<'_>) -> Result<(), Failed> {
    let there = || Ok::<_, PyErr>(!py.import("importlib.util")?.call_method1("find_spec", ("debugpy",))?.is_none());
    if there()? {
        return Ok(());
    }
    if let Some(folder) = std::env::var_os(PATH_VARIABLE).filter(|folder| !folder.is_empty()) {
        py.import("sys")?.getattr("path")?.call_method1("append", (folder,))?;
        if there()? {
            return Ok(());
        }
    }
    Err(Failed::Say(NEEDS_PACKAGE.into()))
}

/// Opens the port. With `wait` it comes back when a debugger is there.
pub(super) fn open(py: Python<'_>, debug: Debug) -> Result<(), Failed> {
    py.detach(|| debug.free()).map_err(Failed::Say)?;
    let debugpy = py.import("debugpy")?;
    // A process that the app starts is no part of it: it would wait for a debugger.
    let options = PyDict::new(py);
    options.set_item("subProcess", false)?;
    debugpy.call_method("configure", (), Some(&options))?;
    debugpy
        .call_method1("listen", (("127.0.0.1", debug.port),))
        .map_err(|error| Failed::Say(format!("cannot open the debugger on port {}: {error}", debug.port)))?;
    let before = if debug.wait { ", before the app is loaded" } else { "" };
    println!("debugger  waiting on 127.0.0.1:{} (this computer only){before}", debug.port);
    println!("debugger  request_deadline and slow_step are off while you debug");
    if debug.wait {
        debugpy.call_method0("wait_for_client")?;
        println!("debugger  connected");
        return Ok(());
    }
    let debugpy = debugpy.unbind();
    // Without the thread only one line is missing.
    let _ = std::thread::Builder::new().name("vector2-debugger".into()).spawn(move || told(&debugpy));
    Ok(())
}

/// Says when the first debugger has come, then ends.
fn told(debugpy: &Py<PyModule>) {
    loop {
        std::thread::sleep(LOOK);
        let come = Python::try_attach(|py| {
            debugpy.call_method0(py, "is_client_connected").and_then(|come| come.is_truthy(py)).unwrap_or(false)
        });
        match come {
            Some(false) => {}
            Some(true) => return println!("debugger  connected"),
            // Python has ended.
            None => return,
        }
    }
}

/// Which routes run in Python only now, so that a breakpoint in them stops.
pub(super) fn say_routes() {
    let routes = debugged_routes();
    if !routes.is_empty() {
        println!("debugger  run in Python only while you debug: {}", routes.join(", "));
    }
}
