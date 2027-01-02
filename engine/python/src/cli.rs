//! What `vector2` does with Python: imports the app, then serves it, checks it,
//! or serves it as the child of `vector2 dev`. The arguments and the dev
//! supervisor are in the `v2-cli` crate.

mod advise;
mod call;
mod check;
mod child;
mod debugging;
pub(crate) mod commands;
mod explain;
mod jobs;
mod load;
mod pointer;
mod loaded;
mod scaffold;
#[cfg(target_os = "linux")]
mod template;

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use pyo3::exceptions::{PyKeyboardInterrupt, PySyntaxError, PySystemExit};
use pyo3::prelude::*;
use v2_cli::{Command, Serve, Target, texts};
use v2_config::FLAVOR_VARIABLE;
use v2_server::seats::SEAT;

use self::advise::advise_command;
use self::call::call_app;
use self::check::check_app;
use self::child::child_process;
use self::commands::{before_serving, help_text, named_command};
use self::explain::explain_app;
use self::load::load;
use self::pointer::Pointer;
use self::scaffold::{container_command, feature_command, new_command, reshape_command};
use crate::checking;
use crate::circles::import_circle;
use crate::errors::StartupError;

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
        Command::Advise(asked) => return advise_command(py, asked),
        Command::Call(asked) => call_app(py, asked),
        // Its exit codes are its own: 2 is "could not check".
        Command::Audit(asked) => return v2_cli::audit(&asked),
        Command::Doctor(asked) => return doctor_command(py, &asked),
        Command::Trouble(asked) => return report_command(py, &asked),
        Command::Child(child) => child_process(py, child),
        #[cfg(target_os = "linux")]
        Command::Template(child) => template::template_process(py, &child),
        #[cfg(not(target_os = "linux"))]
        Command::Template(_) => Err(Failed::Say("this system has no templates".into())),
        Command::New(asked) => new_command(py, &asked),
        Command::NewFeature(asked) => feature_command(py, &asked),
        Command::NewContainer(target) => container_command(py, &target),
        Command::Reshape(asked) => reshape_command(py, &asked),
        Command::Modules(job) => return modules_command(py, &job),
        Command::Secrets(action) => return secrets_command(&action),
        Command::Config(action) => return config_command(&action),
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

/// `vector2 install|update|remove|list|info`: the Python that runs the command is the
/// one that gets the wheels.
fn modules_command(py: Python<'_>, job: &v2_cli::Job) -> i32 {
    let result = module_env(py)
        .map_err(|error| error.to_string())
        .and_then(|env| v2_cli::modules::run(&env, job));
    result.unwrap_or_else(|text| finish_text(Err(text)))
}

fn module_env(py: Python<'_>) -> PyResult<v2_cli::ModuleEnv> {
    let python: String = py.import("sys")?.getattr("executable")?.extract()?;
    let file: String = py.import("vector2")?.getattr("__file__")?.extract()?;
    let package = PathBuf::from(file).parent().map(Path::to_path_buf).unwrap_or_default();
    let version = py.version_info();
    Ok(v2_cli::ModuleEnv {
        python,
        version: (version.major, version.minor),
        folder: std::env::current_dir()?,
        package,
    })
}

/// `vector2 doctor`: hands over what only this Python knows.
fn doctor_command(py: Python<'_>, asked: &v2_cli::Doctor) -> i32 {
    let facts = module_env(py).map(|env| {
        v2_cli::Facts {
            python: env.version,
            uvloop: py.import("uvloop").map(drop).map_err(|error| error.to_string()),
            package: env.package,
        }
    });
    match facts {
        Ok(facts) => v2_cli::doctor(asked, &facts),
        Err(error) => {
            error.print(py);
            1
        }
    }
}

/// `vector2 report`. The app is not imported into this process.
fn report_command(py: Python<'_>, asked: &v2_cli::Trouble) -> i32 {
    let python = py.import("sys").and_then(|sys| sys.getattr("executable")?.extract());
    let python = match python {
        Ok(python) => python,
        Err(error) => {
            error.print(py);
            return 1;
        }
    };
    let version = py.version_info();
    let here = v2_cli::Here {
        python,
        version: format!("{}.{}.{}", version.major, version.minor, version.patch),
        engine: v2_cli::VERSION.into(),
    };
    py.detach(|| v2_cli::trouble(asked, &here))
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

/// `vector2 config`: the settings of the app folder, without the app.
fn config_command(action: &v2_config::shown::ConfigAction) -> i32 {
    let result = std::env::current_dir()
        .map_err(|error| error.to_string())
        .and_then(|folder| v2_config::shown::run(action, &folder));
    match result {
        // 1: `config check` found a broken rule.
        Ok((text, broken)) => {
            println!("{text}");
            i32::from(broken)
        }
        Err(text) => finish_text(Err(text)),
    }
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
        Command::Advise(asked) => Some(asked.target.folder()),
        Command::Call(asked) => Some(asked.target.folder()),
        Command::Child(child) | Command::Template(child) => Some(child.target.folder()),
        Command::Named(named) => Some(named.target.folder()),
        Command::NewFeature(asked) => Some(asked.target.folder()),
        Command::NewContainer(target) => Some(target.folder()),
        Command::Reshape(asked) => Some(asked.target.folder()),
        Command::Help
        | Command::Version
        | Command::Audit(_)
        | Command::Doctor(_)
        | Command::Trouble(_)
        | Command::New(_)
        | Command::Modules(_)
        | Command::Secrets(_)
        | Command::Config(_) => None,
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
        let text = error.value(py).to_string();
        let spot = folder.and_then(|folder| Pointer::new(py, Some(&error), folder, &[]).find(&text));
        eprintln!("{}", spot.map_or_else(|| format!("error: {text}"), |spot| spot.drawn(&text)));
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
    if serve.debug.is_some() {
        debugging::installed(py)?;
    }
    let python: String = py.import("sys")?.getattr("executable")?.extract()?;
    let plan = v2_cli::Plan {
        python,
        target: serve.target.text.clone(),
        folder: serve.target.folder(),
        host: serve.host,
        port: serve.port,
        service: None,
        features: Vec::new(),
        full: serve.full,
        debug: serve.debug,
    };
    let code = py.detach(move || v2_cli::dev::run(plan));
    // The supervisor has taken Ctrl+C and stopped. The signal also reached the
    // handler of Python, which would raise for it as soon as Python runs again.
    match py.check_signals() {
        Err(error) if !error.is_instance_of::<PyKeyboardInterrupt>(py) => Err(Failed::Raise(error)),
        _ => Ok(code),
    }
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
