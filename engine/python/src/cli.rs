//! What `vector2` does with Python: imports the app, then serves it, checks it,
//! or serves it as the child of `vector2 dev`. The arguments and the dev
//! supervisor are in the `v2-cli` crate.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use pyo3::exceptions::{
    PyImportError, PyKeyboardInterrupt, PyModuleNotFoundError, PySyntaxError, PySystemExit,
};
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyCFunction, PyDict, PyTuple};
use v2_cli::{Check, Child, Command, Gate, Named, Serve, Target, texts};
use v2_config::{Config, FLAVOR_VARIABLE};
use v2_loader::CommandSpec;

use crate::errors::{StartupError, from_core};
use crate::host::{App, Server, installed_root, seal};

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
        Command::Child(child) => child_process(py, child),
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
        .and_then(|folder| v2_config::vault_cli::run(action, &folder))
        .map(|text| {
            if !text.is_empty() {
                println!("{text}");
            }
        });
    finish_text(result)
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
        Command::Child(child) => Some(child.target.folder()),
        Command::Named(named) => Some(named.target.folder()),
        Command::Help | Command::Version | Command::Modules(_) | Command::Secrets(_) => None,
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

/// Imports the app named by `target`. Errors leave nothing half loaded behind.
fn load<'py>(py: Python<'py>, target: &Target) -> Result<Bound<'py, App>, Failed> {
    let module = if target.is_file() {
        load_file(py, target)
    } else {
        load_module(py, target)
    };
    let module = module.map_err(|failed| match failed {
        Failed::Raise(error) => not_installed(py, error),
        said => said,
    })?;
    find_app(&module, target)
}

/// An import of `vector2.NAME` for a module of the catalog that is not installed
/// says how to install it. Any other error stays as it is.
fn not_installed(py: Python<'_>, error: PyErr) -> Failed {
    if !error.is_instance_of::<PyImportError>(py) {
        return Failed::Raise(error);
    }
    let text = |key: &str| {
        let value = error.value(py).getattr(key).ok()?;
        value.extract::<Option<String>>().ok().flatten()
    };
    // `import vector2.mail` names the module that was not found; `from vector2
    // import mail` names the package and, apart from it, what it did not have. A
    // wrong name from an installed module is neither, and keeps its traceback.
    let absent = error.is_instance_of::<PyModuleNotFoundError>(py);
    let name = match text("name") {
        Some(package) if package == "vector2" => text("name_from"),
        Some(full) if absent => full.strip_prefix("vector2.").map(str::to_owned),
        _ => None,
    };
    let known = name
        .as_deref()
        .and_then(v2_cli::catalog::installable)
        .is_some_and(|module| module.state != v2_cli::catalog::State::Planned);
    match name {
        Some(name) if known => Failed::Say(format!(
            "the app imports vector2.{name}, which is not installed. Run: vector2 install {name}"
        )),
        _ => Failed::Raise(error),
    }
}

fn load_file<'py>(py: Python<'py>, target: &Target) -> Result<Bound<'py, PyAny>, Failed> {
    let path = PathBuf::from(&target.source);
    if !path.is_file() {
        return Err(Failed::Say(format!("no such file: {}", target.source)));
    }
    let sys = py.import("sys")?;
    sys.getattr("path")?
        .call_method1("insert", (0, target.folder().display().to_string()))?;
    let stem = path
        .file_stem()
        .map_or_else(String::new, |stem| stem.to_string_lossy().into_owned());
    let origin = std::path::absolute(&path).map_err(|error| Failed::Say(error.to_string()))?;
    let origin = origin.display().to_string();
    let importlib = py.import("importlib.util")?;
    let spec = importlib.call_method1("spec_from_file_location", (&stem, &origin))?;
    if spec.is_none() {
        return Err(Failed::Say(format!("cannot load {}", target.source)));
    }
    let module = importlib.call_method1("module_from_spec", (&spec,))?;
    let modules = sys.getattr("modules")?;
    modules.set_item(&stem, &module)?;
    if let Err(error) = exec_file(py, &module, &path, &origin) {
        // A half loaded module must not be found by a later import.
        let _ = modules.del_item(&stem);
        return Err(Failed::Raise(error));
    }
    Ok(module)
}

/// Compiles the source each time. The bytecode cache compares whole seconds and
/// the size, so a quick edit of the same size would run the old code.
fn exec_file(py: Python<'_>, module: &Bound<'_, PyAny>, path: &Path, origin: &str) -> PyResult<()> {
    let bytes = std::fs::read(path)?;
    let builtins = py.import("builtins")?;
    let options = PyDict::new(py);
    options.set_item("dont_inherit", true)?;
    let code = builtins.call_method(
        "compile",
        (PyBytes::new(py, &bytes), origin, "exec"),
        Some(&options),
    )?;
    builtins
        .getattr("exec")?
        .call1((code, module.getattr("__dict__")?))?;
    Ok(())
}

fn load_module<'py>(py: Python<'py>, target: &Target) -> Result<Bound<'py, PyAny>, Failed> {
    py.import("sys")?
        .getattr("path")?
        .call_method1("insert", (0, ""))?;
    let importlib = py.import("importlib")?;
    match importlib.call_method1("import_module", (&target.source,)) {
        Ok(module) => Ok(module),
        Err(error) => {
            // The name of the module that is missing (a ModuleNotFoundError has it).
            let name = error
                .value(py)
                .getattr("name")
                .ok()
                .and_then(|name| name.extract::<Option<String>>().ok());
            let dotted = format!("{}.", target.source);
            if let Some(name) = name.flatten()
                && error.is_instance_of::<PyImportError>(py)
                && dotted
                    .strip_prefix(name.as_str())
                    .is_some_and(|rest| rest.starts_with('.'))
            {
                return Err(Failed::Say(format!("no such module: {}", target.source)));
            }
            Err(Failed::Raise(error))
        }
    }
}

/// The one App of the module, or the one named by `:name`.
fn find_app<'py>(module: &Bound<'py, PyAny>, target: &Target) -> Result<Bound<'py, App>, Failed> {
    let source = &target.source;
    if let Some(name) = &target.name {
        let found = module
            .getattr(name.as_str())
            .ok()
            .and_then(|found| found.cast_into::<App>().ok());
        return found
            .ok_or_else(|| Failed::Say(format!("{source} has no App with the name {name}")));
    }
    let mut found: Vec<(String, Bound<'py, App>)> = Vec::new();
    let vars = module
        .getattr("__dict__")?
        .cast_into::<PyDict>()
        .map_err(PyErr::from)?;
    for (key, value) in vars.iter() {
        let Ok(app) = value.cast_into::<App>() else {
            continue;
        };
        if !found.iter().any(|(_, seen)| seen.as_ptr() == app.as_ptr()) {
            found.push((key.extract()?, app));
        }
    }
    match found.len() {
        0 => Err(Failed::Say(format!("{source} has no App"))),
        1 => Ok(found.remove(0).1),
        _ => {
            let names: Vec<&str> = found.iter().map(|(name, _)| name.as_str()).collect();
            let first = names[0];
            Err(Failed::Say(format!(
                "{source} has more than one App: {}. Write {source}:{first}",
                names.join(", ")
            )))
        }
    }
}

fn run(py: Python<'_>, serve: Serve) -> Outcome {
    set_flavor(py, &serve.flavor)?;
    let app = load(py, &serve.target)?;
    app.call_method1("run", (serve.host, serve.port))?;
    Ok(0)
}

fn check_app(py: Python<'_>, check: Check) -> Outcome {
    seal();
    set_flavor(py, &check.flavor)?;
    let app = load(py, &check.target)?;
    let routes: Vec<(String, String, String)> = app.call_method0("routes")?.extract()?;
    for (method, path, handler) in routes {
        println!("{method:<7} {path} -> {handler}");
    }
    let findings = app.get().findings();
    for finding in &findings {
        println!("{finding}");
    }
    let problems = findings.iter().filter(|finding| finding.refused).count();
    let warnings = findings.len() - problems;
    if problems > 0 {
        println!("{problems} problem(s)");
        return Ok(1);
    }
    match warnings {
        0 => println!("ok"),
        _ => println!("ok, {warnings} warning(s)"),
    }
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
    };
    Ok(py.detach(move || v2_cli::dev::run(plan)))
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
    let app = load(py, &child.target)?;
    // The dev commands run before the switch. A refusal keeps the old version.
    let folder = child.target.folder();
    let found = commands_in_use(py, &folder, "dev")?;
    for run in dev_runs(&found, &folder, "dev")? {
        let code = run_command(py, &app, &run.service, run.option.as_deref(), run.words, &folder, "dev")?;
        if code != 0 {
            eprintln!("error: a dev command of {} failed; the old version keeps running", run.service);
            return Ok(code);
        }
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
    server.get().stop();
}

/// A command that a module in use gives, read from its module.toml. The module's
/// code is not imported to find it.
struct Found {
    module: String,
    spec: CommandSpec,
}

/// The commands of the modules in use by the app in `folder`. Empty without a
/// vector.toml. Two modules that give one word are refused.
fn commands_in_use(py: Python<'_>, folder: &Path, flavor: &str) -> PyResult<Vec<Found>> {
    let mut config = Config::open(folder, flavor, true).map_err(from_core)?;
    let names = config.module_names().map_err(from_core)?;
    let root = installed_root(py)?;
    let mut found = Vec::new();
    for name in &names {
        let manifest = v2_loader::read_manifest(&root.join(name))
            .map_err(|error| StartupError::new_err(error.to_string()))?;
        for spec in manifest.commands {
            found.push(Found {
                module: manifest.name.clone(),
                spec,
            });
        }
    }
    let pairs: Vec<(&str, &CommandSpec)> = found
        .iter()
        .map(|one| (one.module.as_str(), &one.spec))
        .collect();
    v2_loader::check_clashes(&pairs).map_err(StartupError::new_err)?;
    Ok(found)
}

/// `vector2 help`: the usage, and the commands of the modules in use, each word once.
/// It imports no module code, so it stays fast.
fn help_text(py: Python<'_>) -> String {
    let mut text = texts::HELP.to_string();
    let folder = std::env::current_dir().unwrap_or_default();
    let found = commands_in_use(py, &folder, "dev").unwrap_or_default();
    let mut shown: Vec<&str> = Vec::new();
    for one in &found {
        if shown.contains(&one.spec.name.as_str()) {
            continue;
        }
        shown.push(&one.spec.name);
        if shown.len() == 1 {
            text.push_str("\nCommands of the modules in use:\n");
        }
        text.push_str(&format!("  vector2 {}  {}\n", one.spec.name, one.spec.about));
    }
    text
}

/// The modules in use that give the word `name`.
fn owners_of<'a>(found: &'a [Found], name: &str) -> Vec<&'a str> {
    found
        .iter()
        .filter(|one| one.spec.name == name)
        .map(|one| one.module.as_str())
        .collect()
}

/// The entries that the modules `owners` own, in the order of vector.toml. `""` is
/// the section itself (`[db]`, without a name).
fn entries_of(folder: &Path, flavor: &str, owners: &[&str]) -> PyResult<Vec<String>> {
    let mut config = Config::open(folder, flavor, true).map_err(from_core)?;
    Ok(config
        .entry_kinds()
        .into_iter()
        .filter(|kind| owners.contains(&kind.kind.as_str()))
        .map(|kind| kind.entry)
        .collect())
}

/// `vector2 NAME words`: a command of a module in use. Without one, the catalog says
/// which module to install; without that, the word is unknown.
fn named_command(py: Python<'_>, named: Named) -> Outcome {
    let folder = named.target.folder();
    let found = commands_in_use(py, &folder, &named.flavor)?;
    let Some(command) = found.iter().find(|one| one.spec.name == named.name) else {
        return Err(Failed::Say(unknown_word(&named.name)));
    };
    if let Some(option) = command.spec.entry.as_deref() {
        let (entry, _) = v2_cli::take_entry(&named.words, Some(option)).map_err(Failed::Say)?;
        let names = entries_of(&folder, &named.flavor, &owners_of(&found, &named.name))?;
        if !names.contains(&entry) {
            return Err(Failed::Say(unknown_entry(option, &entry, &names)));
        }
    }
    set_flavor(py, &named.flavor)?;
    let app = load(py, &named.target)?;
    run_command(
        py,
        &app,
        &command.spec.service,
        command.spec.entry.as_deref(),
        named.words,
        &folder,
        &named.flavor,
    )
}

/// The text for an entry that no section sets. Names the ones that exist.
fn unknown_entry(option: &str, entry: &str, names: &[String]) -> String {
    let shown: Vec<&str> = names
        .iter()
        .map(|name| if name.is_empty() { "the default section" } else { name.as_str() })
        .collect();
    let set = if shown.is_empty() { "no section names a module of this command".to_string() } else { shown.join(", ") };
    let which = if entry.is_empty() { format!("{option} is not given, and there is no default section") } else { format!("{option} {entry} is not in vector.toml") };
    format!("{which}. Names that exist: {set}")
}

fn unknown_word(word: &str) -> String {
    let given = v2_cli::catalog::commands(word);
    let Some((first, _)) = given.first() else {
        return texts::unknown_command(word);
    };
    let others: Vec<String> = given[1..].iter().map(|(module, _)| module.id().to_string()).collect();
    let needs = given[0].1.needs.unwrap_or("a module that gives it");
    texts::needs_module(word, needs, first.id(), &others)
}

/// One run of the `dev` words of a command: the words, and the option of its entry.
struct DevRun {
    service: String,
    option: Option<String>,
    words: Vec<String>,
}

/// The runs of the `dev` words: each command once. A command with an entry option runs
/// once for each entry that its modules own, in the order of vector.toml.
fn dev_runs(found: &[Found], folder: &Path, flavor: &str) -> PyResult<Vec<DevRun>> {
    let mut seen: Vec<&str> = Vec::new();
    let mut runs = Vec::new();
    for command in found.iter().filter(|one| !one.spec.dev.is_empty()) {
        if seen.contains(&command.spec.name.as_str()) {
            continue;
        }
        seen.push(&command.spec.name);
        let service = command.spec.service.clone();
        match command.spec.entry.as_deref() {
            None => runs.push(DevRun {
                service,
                option: None,
                words: command.spec.dev.clone(),
            }),
            Some(option) => {
                for entry in entries_of(folder, flavor, &owners_of(found, &command.spec.name))? {
                    let mut words = command.spec.dev.clone();
                    if !entry.is_empty() {
                        words.push(option.to_string());
                        words.push(entry);
                    }
                    runs.push(DevRun {
                        service: service.clone(),
                        option: Some(option.to_string()),
                        words,
                    });
                }
            }
        }
    }
    Ok(runs)
}

/// Runs one command in the app: the entry option is taken out of the words, the
/// modules open and the service answers. The text goes to standard output, or to
/// standard error when the exit code is not 0. Gives the exit code.
fn run_command(
    py: Python<'_>,
    app: &Bound<'_, App>,
    service: &str,
    option: Option<&str>,
    words: Vec<String>,
    folder: &Path,
    flavor: &str,
) -> Outcome {
    let (entry, rest) = v2_cli::take_entry(&words, option).map_err(Failed::Say)?;
    let runner = py.import("vector2._loop")?;
    let answer = runner.call_method1(
        "run_command",
        (app, service, entry, rest, folder.display().to_string(), flavor),
    );
    let (code, text): (i64, String) = match answer {
        Ok(answer) => answer.extract()?,
        Err(error) if error.is_instance_of::<PyKeyboardInterrupt>(py) => {
            eprintln!("stopped");
            return Ok(130);
        }
        Err(error) => return Err(Failed::Raise(error)),
    };
    if code == 0 {
        print!("{text}");
    } else {
        eprint!("{text}");
    }
    Ok(i32::try_from(code).unwrap_or(1))
}
