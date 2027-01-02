//! `App`: reads the application once (`read`), and serves it (`start`).

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyTuple};
use v2_config::{Config, LimitSettings, PoolSettings, ServerSettings, Shape};
use v2_security::AccessTable;

use crate::bridge::pools;
use crate::cli::commands::at_start_runs;
use crate::declare::{StateMethod, StoredCode};

use super::doors::infos_of;
use super::make::Maker;
use super::steps::Steps;
use super::modules;
use super::shared_cache::SharedRates;
use super::reach::Reach;
use super::remote::{self, Part};
use super::server::Server;
use super::web::Web;
use super::work::Runnable;
use crate::declare::Takes;
use super::dpop;
use super::late::{LatePlan, LateSet};
use super::workers::{Shared, run_seat};
use super::{read, start, starts};
use crate::declare::{Hook, Operation, refuse_unrun, unlisted, unrun};
use crate::errors::{from_core, stop};
use crate::flows::Events;
use crate::values::Caller;

/// A command that only looks at an application needs no key for its secrets.
pub(super) static SEALED: AtomicBool = AtomicBool::new(false);

/// Set once an `App` exists. A template of `vector2 dev` must have none.
static MADE: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "linux")]
pub(crate) fn made() -> bool {
    MADE.load(Relaxed)
}

pub(crate) fn seal() {
    SEALED.store(true, Relaxed);
}

/// An application made of features and units.
///
/// `provide` lists what units ask for by type: objects, classes, or functions
/// that return or yield one. A class or function with `@provider` is found
/// without being listed. `replace` puts a fake in the place of a provider, for
/// tests. `tokens` maps bearer tokens to callers, in dev only.
///
/// The settings come from the `vector.toml` next to the file that creates the
/// app. In a test, `config` is the text of that file.
#[pyclass(frozen, module = "vector2")]
pub(crate) struct App {
    pub(super) config: Mutex<Config>,
    /// The wrapper of the app, for a path that no route serves.
    pub(super) answer: Option<Arc<v2_core::ErrorForm>>,
    #[pyo3(get)]
    pub(super) name: String,
    #[pyo3(get)]
    pub(super) flavor: String,
    pub(super) server: ServerSettings,
    pub(super) limits: LimitSettings,
    pub(super) pools: PoolSettings,
    pub(super) late: LatePlan,
    /// `[limits] rates = "redis"`.
    pub(super) shared_rates: Option<SharedRates>,
    pub(super) headers: Vec<(&'static str, String)>,
    /// `[security] fresh`.
    pub(super) fresh: Vec<(String, u32)>,
    /// Set when a module takes bound tokens (DPoP).
    pub(super) dpop: Option<dpop::Asked>,
    /// `[cors]`, `[compression]` and the session cookie.
    pub(super) web: Web,
    pub(super) answers: Arc<super::out::Rules>,
    pub(super) keys: Arc<super::once_kept::Keys>,
    pub(super) tokens: Vec<(String, Caller)>,
    pub(super) start: Arc<[Maker]>,
    /// The classes that may have `@db` functions, the units first.
    pub(super) classes: Py<PyTuple>,
    /// The step of the start that makes each unit.
    pub(super) units: Vec<usize>,
    pub(super) hooks: Vec<Hook>,
    /// The folder and the flavor, to say which marks never run, and whether
    /// classes are asked too: not when one may be left out on purpose.
    pub(super) unrun_in: (std::path::PathBuf, String, bool),
    pub(super) operations: Vec<(Arc<Operation>, Arc<[Maker]>)>,
    /// The installed modules in use, checked; opened when the app starts.
    pub(super) modules: Option<modules::Plan>,
    /// Read and checked. The rules between features use it.
    pub(super) shape: Shape,
    /// For each unit of a feature with `max_inflight`: the feature, and the limit.
    pub(super) unit_gates: Vec<Option<(u32, usize)>>,
    /// For each operation: what it reaches in the graph.
    pub(super) reach: Vec<Reach>,
    /// Each command with `once=True`: its route number, name and what it reaches.
    pub(super) once: Vec<(usize, String, Py<PyTuple>)>,
    /// Each command with `lock=`, as `once`.
    pub(super) locked: Vec<(usize, String, Py<PyTuple>)>,
    /// The methods that modules run, by number.
    /// The `@on_success` methods.
    pub(super) afters: Vec<Runnable>,
    pub(super) works: Vec<Runnable>,
    /// What each `@on_error` method takes, and the method, in the same order.
    pub(super) takes: Vec<Takes>,
    pub(super) faults: Vec<Runnable>,
    /// The feature of each unit.
    pub(super) unit_features: Vec<Option<u32>>,
    /// What `vector2 explain` answers; made only for `explain` and `check`.
    pub(crate) atlas: Option<Box<v2_studio_format::Explain>>,
    /// Every event of the app. Empty when nobody asks for the list.
    pub(super) event_list: Vec<super::events_list::EventInfo>,
    /// The events of `Send` and `Flow`. None when the app injects neither.
    pub(super) flows: Option<Arc<Events>>,
    /// The `@state` methods, by the step of the start that makes their object.
    pub(super) states: Vec<(usize, Vec<Arc<StateMethod>>)>,
    /// What the roles of the code allow. None without roles and rules.
    pub(super) roles: Option<Arc<AccessTable>>,
    /// With `Access(stored=...)`: what the code says, for the module `roles`.
    pub(super) stored: Option<Arc<StoredCode>>,
    /// The `Access` of the app, for its rules with `only`.
    pub(super) access: Option<Py<PyAny>>,
    /// Whether it has one: then every call of the database is told for whom it runs.
    pub(super) row_rules: bool,
    /// The service that this process is, in a split app.
    pub(super) part: Option<Arc<Part>>,
}

#[pymethods]
impl App {
    #[new]
    #[pyo3(signature = (*units, provide = None, replace = None, tokens = None, config = None, guards = None, around = None, answer = None, json_names = None))]
    #[allow(clippy::too_many_arguments)] // The keywords of `App`.
    fn new<'py>(
        units: &Bound<'py, PyTuple>,
        provide: Option<&Bound<'py, PyAny>>,
        replace: Option<&Bound<'py, PyAny>>,
        tokens: Option<&Bound<'py, PyDict>>,
        config: Option<&str>,
        guards: Option<&Bound<'py, PyAny>>,
        around: Option<&Bound<'py, PyAny>>,
        answer: Option<&Bound<'py, PyAny>>,
        json_names: Option<&str>,
    ) -> PyResult<Self> {
        MADE.store(true, Relaxed);
        let read = || read::app(units, provide, replace, tokens, config, (guards, around), answer, json_names);
        crate::interrupt::after(units.py(), read)
    }

    /// Serves until the block ends: `async with app.serve() as server`. Port 0
    /// picks a free port. Without `host` and `port`, `[server]` decides.
    #[pyo3(signature = (host = None, port = None))]
    fn serve<'py>(
        slf: &Bound<'py, Self>,
        host: Option<&str>,
        port: Option<u16>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let py = slf.py();
        let app = slf.get();
        let runs = at_start_runs(py, &mut app.config.lock().unwrap_or_else(PoisonError::into_inner))?;
        if runs.is_empty() {
            return super::checks::said(py, app._enforce(py, false)?)?.call_method1("serving", (slf, host, port));
        }
        let (folder, flavor, _) = &app.unrun_in;
        let args = (slf, host, port, folder.display().to_string(), flavor, runs);
        py.import("vector2._at_start")?.call_method1("serving", args)
    }

    /// Serves until SIGTERM or Ctrl+C, then finishes running requests. A second
    /// signal stops at once. Ends the program with 1 when requests were cut off.
    #[pyo3(signature = (host = None, port = None))]
    fn run(slf: &Bound<'_, Self>, host: Option<&str>, port: Option<u16>) -> PyResult<()> {
        let py = slf.py();
        let app = slf.get();
        let module_rates = app
            .modules
            .as_ref()
            // A path that a module makes at the start may have one, and nobody knows it yet.
            .is_some_and(|plan| {
                plan.web_routes().iter().any(|route| route.rate.is_some()) || plan.path_services().next().is_some()
            });
        // A step of a module around a route may bring a rate of its own.
        let step_rate = |module: &str| {
            let door = app.modules.as_ref().and_then(|plan| plan.door(module));
            door.is_some_and(|door| door.rate.is_some())
        };
        let rates = module_rates
            || app.operations.iter().any(|(one, _)| {
                one.rate.is_some() || one.door.as_ref().is_some_and(|gated| step_rate(&gated.module))
            });
        let server = app.settings(host.map(str::to_owned), port);
        // Also a listener that nobody would ever run, which `serve` of a test lets pass.
        refuse_unrun(py, &app.unrun_in, true)?;
        // Before a worker starts, so the supervisor says it.
        if let Some(events) = &app.flows
            && let Some(why) = events.refused_with(app.server.workers.into())
        {
            stop!("{why}");
        }
        let split = app.shape == Shape::Services && app.part.is_none();
        if split && app.flavor != "dev" {
            stop!("say which service to run: vector2 run --service NAME");
        }
        // With several workers this process is either a worker or the supervisor.
        let shared = run_seat(py, app.server.workers, &server, rates, app.dpop.is_some(), app.limits.drain)?;
        let glue = py.import("vector2._loop")?;
        // `ready` is not used here: the fifth argument is the seat.
        glue.call_method1("run", (slf, host, port, None::<()>, shared))
            .map(drop)
    }

    /// Every route as `(method, path, handler)`.
    fn routes(&self) -> Vec<(&str, &str, &str)> {
        let operations = self.operations.iter();
        operations
            .map(|(one, _)| (one.method.as_str(), &*one.path, &*one.name))
            .collect()
    }

    fn __repr__(&self) -> String {
        format!("App({}, {} routes)", self.name, self.operations.len())
    }

    /// Opens the modules in use. `vector2._loop` calls it when the app starts.
    fn _open_modules(&self, py: Python<'_>) -> PyResult<()> {
        if let Some(events) = &self.flows {
            events.open();
        }
        modules::open(py, self.modules.as_ref())?;
        self.bind_listed();
        Ok(())
    }

    /// Opens only these modules, with the lists of the app bound.
    fn _open_only(&self, py: Python<'_>, names: Vec<String>) -> PyResult<()> {
        modules::open_only(py, self.modules.as_ref(), &names)?;
        self.bind_listed();
        Ok(())
    }

    /// The classes of the units, services, repos and other providers, for what
    /// modules prepare when the app starts.
    fn _units(&self, py: Python<'_>) -> Py<PyTuple> {
        self.classes.clone_ref(py)
    }

    /// The commands with `once=True`, for the database module at each start.
    fn _once(&self, py: Python<'_>) -> Vec<(usize, String, Py<PyTuple>)> {
        let commands = self.once.iter();
        commands.map(|(number, name, classes)| (*number, name.clone(), classes.clone_ref(py))).collect()
    }

    /// The commands with `lock=`, for the check of their database.
    fn _locked(&self, py: Python<'_>) -> Vec<(usize, String, Py<PyTuple>)> {
        let commands = self.locked.iter();
        commands.map(|(number, name, classes)| (*number, name.clone(), classes.clone_ref(py))).collect()
    }

    /// Why the database of this entry cannot hold a `lock=`, or None.
    fn _lock_refusal(&self, entry: &str) -> Option<String> {
        match &self.modules {
            Some(plan) => plan.lock_refusal(entry),
            None => Some("there is no database. Add [db] to vector.toml, or remove lock=".into()),
        }
    }

    /// `[limits] once_hours`, for the sweep of the database module.
    #[getter(_once_hours)]
    fn once_hours(&self) -> u32 {
        self.limits.once_hours
    }

    /// Loads the rules of `only` of this app, before the `@db` functions.
    /// `vector2._loop` calls it at each start.
    fn _use_rules(&self, py: Python<'_>) -> PyResult<()> {
        // Nobody imported it: no app of this process has rules.
        let modules = py.import("sys")?.getattr("modules")?;
        if modules.call_method1("get", ("vector2.roles",))?.is_none() {
            return Ok(());
        }
        let access = self.access.as_ref().map(|one| one.bind(py));
        py.import("vector2.roles._plan")?.call_method1("use", (access,))?;
        Ok(())
    }

    /// `(module, service)` of each module that names a service for `kind`,
    /// "prepare" or "ready".
    fn _module_starts(&self, kind: &str) -> PyResult<Vec<(String, String)>> {
        let mut found = starts::starts(self.modules.as_ref(), kind)?;
        // Without stored roles the module of roles has no tables and nothing to renew.
        if self.stored.is_none() {
            found.retain(|(module, _)| module != "roles");
        }
        Ok(found)
    }

    /// Calls the start service of one module. Awaiting it gives its answer.
    fn _module_start<'py>(
        &self,
        py: Python<'py>,
        module: &str,
        service: &str,
    ) -> PyResult<Bound<'py, PyAny>> {
        starts::start(py, module, service)
    }

    /// Closes the modules in use. `vector2._loop` calls it when the app stops.
    fn _close_modules(&self, py: Python<'_>) {
        modules::close(py);
    }

    /// Asks the modules to end their own work, on the first call. True when all
    /// have. `vector2._loop` calls it until then, or until the time is up.
    fn _modules_stopped(&self) -> bool {
        modules::stopped()
    }

    /// Names the modules that did not end their work in time.
    fn _modules_late(&self) {
        modules::late();
    }

    /// What `[server] loop` says, or the default of this system.
    #[getter]
    fn _loop_name(&self) -> &'static str {
        self.server.event_loop.name()
    }

    /// Refuses to start when a rule of the flavor is broken. Gives the warnings. `work`:
    /// a real start, which a listener that nobody would ever run stops too.
    #[pyo3(signature = (work = false))]
    fn _enforce(&self, py: Python<'_>, work: bool) -> PyResult<Vec<String>> {
        // Here too, so `run --migrate` changes nothing before it is refused.
        refuse_unrun(py, &self.unrun_in, work)?;
        let mut config = self.config.lock().unwrap_or_else(PoisonError::into_inner);
        let warnings = v2_config::rules::enforce(&mut config).map_err(from_core)?;
        let mut warnings = warnings;
        warnings.extend(self.flow_findings(&config.flavor));
        warnings.extend(self.session_finding(&config.flavor));
        if let Some(refused) = warnings.iter().find(|one| one.refused) {
            stop!("{}", refused.message);
        }
        let line = |one: v2_config::rules::Finding| {
            format!("{}: {} ({})", one.setting, one.message, one.place)
        };
        Ok(warnings.into_iter().map(line).collect())
    }

    /// What `vector2._remote.start` needs, or None when the whole app runs here.
    fn _part<'py>(&self, py: Python<'py>, steps: &Bound<'py, Steps>) -> PyResult<Option<Bound<'py, PyTuple>>> {
        let Some(part) = &self.part else {
            return Ok(None);
        };
        remote::told(py, part, steps).map(Some)
    }

    /// The `Access` of the app, and whether it has rules with `only`.
    #[getter]
    fn _access<'py>(&self, py: Python<'py>) -> (Option<Py<PyAny>>, bool) {
        (self.access.as_ref().map(|one| one.clone_ref(py)), self.row_rules)
    }

    /// The values that are made before the application serves.
    fn _steps(&self) -> Steps {
        // Before a start hook, which may use them.
        pools::open(self.pools);
        LateSet::steps(&self.late, &self.start, &self.hooks)
    }

    /// The hooks as `(step, name, starts, timeout, call)`.
    #[allow(clippy::type_complexity)] // Read once, by `vector2._loop`.
    fn _hooks<'py>(
        &self,
        py: Python<'py>,
        steps: &Bound<'py, Steps>,
    ) -> PyResult<Vec<(usize, &str, bool, f64, Bound<'py, PyAny>)>> {
        refuse_unrun(py, &self.unrun_in, false)?;
        let hooks = self.hooks.iter();
        let hooks = hooks.map(|hook| {
            let made = steps.get().made()[hook.step].clone_ref(py);
            let call = made.bind(py).getattr(&*hook.method)?;
            Ok((hook.step, &*hook.name, hook.starts, hook.timeout, call))
        });
        hooks.collect()
    }

    /// `[shape] kind`: "monolith", "modular" or "services".
    #[getter]
    fn shape(&self) -> &'static str {
        self.shape.name()
    }

    /// The server for these values. It has not opened its port yet. `shared` is
    /// the seat of a worker, or None. With `listen` False it never opens one.
    #[allow(clippy::too_many_arguments)] // What `vector2._loop` passes.
    #[pyo3(signature = (steps, event_loop, stopped, host, port, shared = None, listen = true))]
    fn _server<'py>(
        &self,
        steps: &Bound<'py, Steps>,
        event_loop: &Bound<'py, PyAny>,
        stopped: Py<PyAny>,
        host: Option<String>,
        port: Option<u16>,
        shared: Option<Bound<'py, Shared>>,
        listen: bool,
    ) -> PyResult<Server> {
        start::server(self, steps, event_loop, stopped, host, port, shared, listen)
    }
}

impl App {
    /// What is marked `@on_start` or `@on_stop` and never runs.
    pub(crate) fn unlisted(&self, py: Python<'_>) -> PyResult<Vec<String>> {
        let (folder, _, classes) = &self.unrun_in;
        match classes {
            true => unlisted(py, folder),
            false => Ok(Vec::new()),
        }
    }

    pub(crate) fn unrun(&self, py: Python<'_>, work: bool) -> PyResult<Vec<String>> {
        let (folder, flavor, classes) = &self.unrun_in;
        unrun(py, folder, flavor, *classes, work)
    }

    /// What `engine.routes/1`, `engine.works/1` and `engine.events/1` answer.
    fn bind_listed(&self) {
        let Some(engine) = modules::engine() else {
            return;
        };
        engine.bind_infos(infos_of(self.operations.iter().map(|(operation, _)| &**operation)));
        engine.bind_works(self.works.iter().map(|one| one.method.info.clone()).collect());
        engine.bind_events(super::events_list::rows(&self.event_list));
        if let Some(plan) = &self.modules {
            let mut config = self.config.lock().unwrap_or_else(PoisonError::into_inner);
            engine.bind_auth(super::auth_facts::of(&plan.loaded, &mut config));
        }
    }

    /// The `[server]` settings, with the host and port of the call on top.
    pub(super) fn settings(&self, host: Option<String>, port: Option<u16>) -> ServerSettings {
        let mut server = self.server.clone();
        server.host = host.unwrap_or(server.host);
        server.port = port.unwrap_or(server.port);
        server
    }

    /// What breaks a rule, in every flavor that the settings name.
    pub(crate) fn findings(&self) -> Vec<v2_config::rules::Finding> {
        let config = self.config.lock().unwrap_or_else(PoisonError::into_inner);
        let mut found = v2_config::rules::check_all(&config);
        found.extend(self.flow_findings(&self.flavor));
        found.extend(self.session_finding(&self.flavor));
        found.extend(self.late.findings(&self.flavor));
        found
    }

    /// A WebSocket is opened over HTTP/1.1, which only the TCP listener speaks.
    fn session_finding(&self, flavor: &str) -> Option<v2_config::rules::Finding> {
        let own = self.operations.iter().find(|(one, _)| one.session.is_some());
        let place = own.map(|session| session.0.name.clone()).or_else(|| {
            let mut routes = self.modules.as_ref()?.web_routes().iter();
            let route = routes.find(|route| route.session.is_some())?;
            Some(format!("{} of {}", route.path, route.module))
        })?;
        (!self.server.http_tcp).then(|| v2_config::rules::Finding {
            flavor: flavor.into(),
            rule: "sessions",
            refused: false,
            setting: "[server] http_tcp".into(),
            place,
            message: "without the TCP listener only WebTransport (HTTP/3) can open the session, not WebSocket. Set http_tcp = true.".into(),
        })
    }

    /// Events that nobody sends or reads, and workers that cannot share them.
    fn flow_findings(&self, flavor: &str) -> Vec<v2_config::rules::Finding> {
        let Some(events) = &self.flows else {
            return Vec::new();
        };
        let finding = |refused, message| v2_config::rules::Finding {
            flavor: flavor.into(),
            rule: "events",
            refused,
            setting: "events".into(),
            place: "the app".into(),
            message,
        };
        let mut found: Vec<_> = events.unused().map(|text| finding(false, text)).collect();
        let workers = events.refused_with(self.server.workers.into());
        found.extend(workers.map(|text| finding(true, text)));
        found
    }
}
