//! What `vector2` does with Python: imports the app, then serves it, checks it,
//! or serves it as the child of `vector2 dev`. The arguments and the dev
//! supervisor are in the `v2-cli` crate.

mod call;
mod check;
mod commands;
mod explain;
mod jobs;
mod load;
mod scaffold;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use pyo3::exceptions::{PySyntaxError, PySystemExit};
use pyo3::prelude::*;
use pyo3::types::{PyCFunction, PyDict, PyTuple};
use v2_cli::{Child, Command, Gate, Serve, Target, texts};
use v2_config::FLAVOR_VARIABLE;
use v2_server::seats::SEAT;

use self::call::call_app;
use self::check::check_app;
use self::commands::{before_serving, help_text, named_command, run_dev_commands};
use self::explain::explain_app;
use self::load::load;
use self::scaffold::{container_command, feature_command, new_command, reshape_command};
use crate::checking;
use crate::circles::import_circle;
use crate::errors::StartupError;
use crate::host::Server;

/// What a command ends with: an exit code, or a failure to print.
type Outcome = Result<i32, Failed>;

enum Failed {
    /// Printed as `error: ...`, without a traceback.
    Say(String),
    /// Printed as the app's traceback; a `StartupError` as `error: ...`.
    Raise(PyErr),
}

impl From<PyErr> for Failed {
    fn from(error: PyErr) -> Self {
        Failed::Raise(error)
    }
}

/// `vector2._engine.main()`: reads `sys.argv[1:]` and gives the exit code.
#[pyfunction]
pub(crate) fn main(py: Python<'_>) -> i32 {
    // Before anything else, with the arguments as they are.
    if let Some(code) = program(py) {
        return code;
    }
    let argv: PyResult<Vec<String>> = py
        .import("sys")
        .and_then(|sys| sys.getattr("argv")?.extract());
    let argv = match argv {
        Ok(argv) => argv,
        Err(error) => {
            error.print(py);
            return 1;
        }
    };
    let command = match v2_cli::parse(argv.get(1..).unwrap_or_default()) {
        Ok(command) => command,
        Err(message) => {
            eprintln!("error: {message}");
            return 2;
        }
    };
    let folder = folder_of(&command);
    let outcome = match command {
        Command::Help => return print_text(&help_text(py)),
        Command::Version => return print_text(&format!("{}\n", texts::version_line())),
        Command::Dev(serve) => dev(py, serve),
        Command::Run(serve) => run(py, serve),
        Command::Check(check) => check_app(py, check),
        Command::Explain(asked) => explain_app(py, asked),
        Command::Call(asked) => call_app(py, asked),
        Command::Child(child) => child_process(py, child),
        Command::New(asked) => new_command(py, &asked),
        Command::NewFeature(asked) => feature_command(py, &asked),
        Command::NewContainer(target) => container_command(&target),
        Command::Reshape(asked) => reshape_command(py, &asked),
        Command::Modules(job) => return modules_command(py, &job),
        Command::Secrets(action) => return secrets_command(&action),
        Command::Named(named) => named_command(py, named),
    };
    match outcome {
        Ok(code) => code,
        Err(Failed::Say(text)) => {
            eprintln!("error: {text}");
            1
        }
        Err(Failed::Raise(error)) => raised(py, error, folder.as_deref()),
    }
}

/// `vector2 NAME ARGS` for a program of a module. `None`: the word is no program.
fn program(py: Python<'_>) -> Option<i32> {
    let sys = py.import("sys").ok()?;
    let argv: Vec<OsString> = sys.getattr("argv").ok()?.extract().ok()?;
    let (module, found) = v2_cli::programs::find(argv.get(1)?.to_str()?)?;
    let result = sys
        .getattr("executable")
        .and_then(|python| python.extract::<PathBuf>())
        .map_err(|error| error.to_string())
        .and_then(|python| v2_cli::programs::run(&python, module, found, argv.get(2..).unwrap_or_default()));
    Some(result.unwrap_or_else(|text| {
        eprintln!("error: {text}");
        1
    }))
}

/// `vector2 install|remove|list|info`: the Python that runs the command is the
/// one that gets the wheels.
fn modules_command(py: Python<'_>, job: &v2_cli::Job) -> i32 {
    let result = module_env(py)
        .map_err(|error| error.to_string())
        .and_then(|env| v2_cli::modules::run(&env, job));
    finish_text(result)
}

fn module_env(py: Python<'_>) -> PyResult<v2_cli::ModuleEnv> {
    let python: String = py.import("sys")?.getattr("executable")?.extract()?;
    let file: String = py.import("vector2")?.getattr("__file__")?.extract()?;
    let package = PathBuf::from(file).parent().map(Path::to_path_buf).unwrap_or_default();
    Ok(v2_cli::ModuleEnv {
        python,
        folder: std::env::current_dir()?,
        package,
    })
}

/// `vector2 secrets set|list|remove`: the vault of the app folder.
fn secrets_command(action: &v2_config::vault_cli::Action) -> i32 {
    let result = std::env::current_dir()
        .map_err(|error| error.to_string())
        .and_then(|folder| match action {
            v2_config::vault_cli::Action::Services { flavor } => service_certificates(&folder, flavor),
            _ => v2_config::vault_cli::run(action, &folder),
        })
        .map(|text| {
            if !text.is_empty() {
                println!("{text}");
            }
        });
    finish_text(result)
}

/// `vector2 secrets services`: the authority and one certificate per service.
fn service_certificates(folder: &Path, flavor: &str) -> Result<String, String> {
    let mut config = v2_config::Config::open(folder, flavor, true).map_err(|e| e.to_string())?;
    let services = config.services().map_err(|error| error.to_string())?;
    if services.is_empty() {
        return Err("vector.toml has no [services.NAME] section".into());
    }
    let names: Vec<String> = services.into_iter().map(|one| one.name).collect();
    let made = v2_server::make_service_certificates(folder, flavor, &names).map_err(|e| e.to_string())?;
    Ok(format!(
        "certificates are in {}. Give each service ca.crt and its own NAME.crt and NAME.key; \
         ca.key stays with you",
        made.display()
    ))
}

/// Prints the error of a command as `error: ...` and gives the exit code.
fn finish_text(result: Result<(), String>) -> i32 {
    match result {
        Ok(()) => 0,
        Err(text) => {
            eprintln!("error: {text}");
            1
        }
    }
}

fn print_text(text: &str) -> i32 {
    print!("{text}");
    0
}

fn folder_of(command: &Command) -> Option<PathBuf> {
    match command {
        Command::Run(serve) | Command::Dev(serve) => Some(serve.target.folder()),
        Command::Check(check) => Some(check.target.folder()),
        Command::Explain(asked) => Some(asked.target.folder()),
        Command::Call(asked) => Some(asked.target.folder()),
        Command::Child(child) => Some(child.target.folder()),
        Command::Named(named) => Some(named.target.folder()),
        Command::NewFeature(asked) => Some(asked.target.folder()),
        Command::NewContainer(target) => Some(target.folder()),
        Command::Reshape(asked) => Some(asked.target.folder()),
        Command::Help
        | Command::Version
        | Command::New(_)
        | Command::Modules(_)
        | Command::Secrets(_) => None,
    }
}

/// The exit code of an error that reached the top. `SystemExit` keeps its code.
fn raised(py: Python<'_>, error: PyErr, folder: Option<&Path>) -> i32 {
    if error.is_instance_of::<PySystemExit>(py) {
        let code = error
            .value(py)
            .getattr("code")
            .ok()
            .and_then(|code| code.extract::<i32>().ok());
        return code.unwrap_or(0);
    }
    if error.is_instance_of::<StartupError>(py) {
        eprintln!("error: {}", error.value(py));
        return 1;
    }
    print_trace(py, &error, folder);
    1
}

/// Prints the traceback from the first frame of the app's own folder, with the
/// secrets removed. Other errors show the whole traceback.
fn print_trace(py: Python<'_>, error: &PyErr, folder: Option<&Path>) {
    let whole = error.traceback(py).map(|trace| trace.into_any());
    let own = folder.and_then(|folder| own_frame(whole.clone(), &folder.display().to_string()));
    let shown = if own.is_some() || error.is_instance_of::<PySyntaxError>(py) {
        own
    } else {
        whole
    };
    let printed = py.import("vector2._logs").and_then(|logs| {
        logs.call_method1(
            "print_exception",
            (error.get_type(py), error.value(py), shown),
        )
    });
    if printed.is_err() {
        error.print(py);
    }
}

fn own_frame<'py>(start: Option<Bound<'py, PyAny>>, folder: &str) -> Option<Bound<'py, PyAny>> {
    let mut walk = start;
    while let Some(current) = walk {
        let file: Option<String> = current
            .getattr("tb_frame")
            .and_then(|frame| frame.getattr("f_code"))
            .and_then(|code| code.getattr("co_filename"))
            .and_then(|name| name.extract())
            .ok();
        if file.is_some_and(|file| file.starts_with(folder) && !file.contains("site-packages")) {
            return Some(current);
        }
        walk = current
            .getattr("tb_next")
            .ok()
            .filter(|next| !next.is_none());
    }
    None
}

/// Sets the flavor before the app is imported: the app reads it then.
fn set_flavor(py: Python<'_>, flavor: &str) -> PyResult<()> {
    py.import("os")?
        .getattr("environ")?
        .set_item(FLAVOR_VARIABLE, flavor)
}

fn run(py: Python<'_>, serve: Serve) -> Outcome {
    set_flavor(py, &serve.flavor)?;
    if let Some(service) = &serve.service {
        // Read when the app is made, and by every worker.
        let environ = py.import("os")?.getattr("environ")?;
        environ.set_item(v2_config::SERVICE_VARIABLE, service)?;
    }
    let app = load(py, &serve.target)?;
    // With several workers, each one runs this again with its seat in the
    // environment. The databases are looked at once, by the process that starts.
    if std::env::var_os(SEAT).is_none() {
        let code = before_serving(py, &app, &serve)?;
        if code != 0 {
            return Ok(code);
        }
    }
    app.call_method1("run", (serve.host, serve.port))?;
    Ok(0)
}

/// `vector2 dev`: the parent. It only runs the supervisor, without the GIL.
fn dev(py: Python<'_>, serve: Serve) -> Outcome {
    let python: String = py.import("sys")?.getattr("executable")?.extract()?;
    let plan = v2_cli::Plan {
        python,
        target: serve.target.text.clone(),
        folder: serve.target.folder(),
        host: serve.host,
        port: serve.port,
        service: None,
    };
    Ok(py.detach(move || v2_cli::dev::run(plan)))
}

/// An import circle that breaks `vector2 dev` is told with its path and the
/// ways out, as `vector2 check` tells it. The traceback follows.
fn say_circle(py: Python<'_>, failed: &Failed, target: &Target) {
    let Failed::Raise(error) = failed else {
        return;
    };
    // The frames of the error have whole paths.
    let folder = target.folder();
    let folder = std::path::absolute(&folder).unwrap_or(folder);
    if let Some(circle) = import_circle(py, error, &folder) {
        eprintln!("{}", checking::line_of(&circle));
    }
}

/// One version of the app, under `vector2 dev`. It says `loaded`, waits for
/// `go`, serves, and says `ready URL` once its port is open.
fn child_process(py: Python<'_>, child: Child) -> Outcome {
    // Read the link at once and remove it from the environment.
    let environ = py.import("os")?.getattr("environ")?;
    let value: Option<String> = environ
        .call_method1("pop", (v2_cli::LINK_VARIABLE, py.None()))?
        .extract()?;
    let Some(value) = value else {
        return Err(Failed::Say(
            "this is started by vector2 dev, not by hand".into(),
        ));
    };
    let (mut reader, writer) = v2_cli::connect_child(&value)
        .map_err(|error| Failed::Say(format!("cannot reach vector2 dev: {error}")))?;
    let writer = Arc::new(Mutex::new(writer));
    set_flavor(py, "dev")?;
    let app = load(py, &child.target).inspect_err(|failed| say_circle(py, failed, &child.target))?;
    // The dev commands run before the switch. A refusal keeps the old version.
    let code = run_dev_commands(py, &app, &child.target.folder())?;
    if code != 0 {
        return Ok(code);
    }
    if writer
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .say("loaded")
        .is_err()
    {
        return Ok(1);
    }
    let Some(port) = py.detach(|| v2_cli::wait_go(&mut reader)) else {
        return Ok(0);
    };
    let gate: Arc<Gate<Py<Server>>> = Arc::new(Gate::default());
    let ready = {
        let (writer, gate) = (writer.clone(), gate.clone());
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
                let _ = writer
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .say(&format!("ready {url}"));
                gate.attach(server.unbind(), stop_server);
            },
        )?
    };
    let stops = gate.clone();
    v2_cli::watch_stops(reader, move || stops.request(stop_server));
    let host = child.host.as_deref();
    py.import("vector2._loop")?
        .call_method1("run", (&app, host, port, &ready))?;
    Ok(0)
}

/// First stop drains the requests, the second cuts them off.
fn stop_server(server: &Py<Server>) {
    server.get().stop(false);
}
