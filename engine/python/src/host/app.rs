//! `App`: reads the application once, and refuses a wrong one with a message
//! that says what to change.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyTuple};
use v2_config::{Config, ErrorShape, EventLoop, FLAVOR_VARIABLE, LimitSettings, ServerSettings};
use v2_core::response_header;
use v2_inject::{Graph, Provider};
use v2_runtime::App as Routes;
use v2_server::{Site, limits};
use v2_transport::{Listen, TcpPort};

use super::auth::FixedAuth;
use super::make::{Maker, Steps, makers};
use super::direct;
use super::doors::{WebShared, check_web, infos_of, web_routes};
use super::modules;
use super::routes::{routes, tenants};
use super::server::{Handler, Loop, Server};
use super::web::Web;
use super::workers::{Shared, run_seat};
use crate::bridge::inbox::Inbox;
use crate::declare::{Hook, Operation, PyWorld, Tools, compile, hooks_of};
use crate::errors::{from_core, stop};
use crate::values::Caller;

/// A command that only looks at an application needs no key for its secrets.
static SEALED: AtomicBool = AtomicBool::new(false);

pub(crate) fn seal() {
    SEALED.store(true, Relaxed);
}

/// An application made of units.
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
    config: Mutex<Config>,
    #[pyo3(get)]
    name: String,
    #[pyo3(get)]
    flavor: String,
    server: ServerSettings,
    limits: LimitSettings,
    headers: Vec<(&'static str, String)>,
    /// `[cors]`, `[compression]` and the session cookie.
    web: Web,
    tokens: Vec<(String, Caller)>,
    start: Arc<[Maker]>,
    /// The classes of the units.
    classes: Py<PyTuple>,
    /// The step of the start that makes each unit.
    units: Vec<usize>,
    hooks: Vec<Hook>,
    operations: Vec<(Arc<Operation>, Arc<[Maker]>)>,
    /// The installed modules in use, checked; opened when the app starts.
    modules: Option<modules::Plan>,
}

#[pymethods]
impl App {
    #[new]
    #[pyo3(signature = (*units, provide = None, replace = None, tokens = None, config = None))]
    fn new<'py>(
        units: &Bound<'py, PyTuple>,
        provide: Option<&Bound<'py, PyAny>>,
        replace: Option<&Bound<'py, PyAny>>,
        tokens: Option<&Bound<'py, PyDict>>,
        config: Option<&str>,
    ) -> PyResult<Self> {
        let py = units.py();
        let classes = units.clone().unbind();
        let flavor = std::env::var(FLAVOR_VARIABLE).unwrap_or_else(|_| "dev".into());
        let config = match config {
            Some(text) => Config::of_text(text, &flavor),
            None => Config::open(&folder_of_caller(py)?, &flavor, SEALED.load(Relaxed)),
        };
        let mut config = config.map_err(from_core)?;
        // Before the graph: the modules add their objects to it.
        let modules = modules::Plan::read(py, &mut config)?;
        let tokens = read_tokens(tokens, &flavor)?;

        let tools = Tools::new(py)?;
        let provided = modules.as_ref().map(|plan| plan.provided().to_vec());
        let mut world = PyWorld::new(&tools, config, provided.unwrap_or_default());
        let mut described = |sources: Option<&Bound<'py, PyAny>>| -> PyResult<Vec<Provider>> {
            let Some(sources) = sources else {
                return Ok(Vec::new());
            };
            let sources = sources.try_iter()?;
            sources.map(|source| world.describe(&source?)).collect()
        };
        let providers = described(Some(units.as_any()))?;
        let (provide, replace) = (described(provide)?, described(replace)?);
        let units: Vec<_> = providers.iter().cloned().zip(units.iter()).collect();

        let (plan, operations) = {
            let mut graph = match Graph::new(&mut world, &flavor, providers, provide, replace) {
                Ok(graph) => graph,
                Err(error) => return Err(world.failed.take().unwrap_or_else(|| from_core(error))),
            };
            let drafts = compile(&tools, &mut graph, &units, modules.is_some())?;
            let plan = graph.finish().map_err(from_core)?;
            let finished = drafts.into_iter().map(|draft| draft.finish(&plan));
            let operations = finished.collect::<PyResult<Vec<_>>>()?;
            (plan, operations)
        };
        let start = makers(&world, &plan.start, Some(&plan))?;
        let mut compiled = Vec::with_capacity(operations.len());
        for operation in operations {
            let steps = makers(&world, &operation.needs.steps, None)?;
            compiled.push((Arc::new(operation), steps));
        }
        let mut hooks = Vec::new();
        for (number, (_, class)) in units.iter().enumerate() {
            hooks.extend(hooks_of(&tools, number, class)?);
        }
        let step_of = |unit: &Provider| {
            let found = plan
                .start
                .iter()
                .position(|step| step.provider.source == unit.source);
            found.expect("every unit is made at the start")
        };
        let places = units.iter().map(|(unit, _)| step_of(unit)).collect();

        let mut config = world.config;
        let app = config.app().map_err(from_core)?;
        let server = config.server().map_err(from_core)?;
        let limits = config.limits(LimitSettings::default()).map_err(from_core)?;
        let security = config.security().map_err(from_core)?;
        let web = Web::read(&mut config, modules.as_ref(), security.session_cookie)?;
        config.refuse_unused().map_err(from_core)?;
        if v2_config::redact::active() {
            clean_logs(py)?;
        }
        if let Some(plan) = &modules {
            let paths: Vec<_> = compiled
                .iter()
                .map(|(one, _)| (&one.method, one.path.as_str(), one.name.as_str()))
                .collect();
            check_web(plan.web_routes(), &paths, tokens.is_empty())?;
        }
        let closed = compiled.iter().find(|(operation, _)| !operation.public);
        if let Some((closed, _)) = closed
            && tokens.is_empty()
        {
            stop!(
                "{} needs a known caller, but the app has no tokens. Pass tokens in dev, or set \
                 public=True on it.",
                closed.name
            );
        }
        Ok(Self {
            config: Mutex::new(config),
            name: app.name,
            flavor,
            server,
            limits,
            headers: security.headers,
            web,
            tokens,
            start,
            classes,
            units: places,
            hooks,
            operations: compiled,
            modules,
        })
    }

    /// Serves until the block ends: `async with app.serve() as server`. Port 0
    /// picks a free port. Without `host` and `port`, `[server]` decides.
    #[pyo3(signature = (host = None, port = None))]
    fn serve<'py>(
        slf: &Bound<'py, Self>,
        host: Option<&str>,
        port: Option<u16>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let glue = slf.py().import("vector2._loop")?;
        glue.call_method1("serving", (slf, host, port))
    }

    /// Serves until SIGTERM or Ctrl+C, then finishes running requests. A second
    /// signal stops at once. Ends the program with 1 when requests were cut off.
    #[pyo3(signature = (host = None, port = None))]
    fn run(slf: &Bound<'_, Self>, host: Option<&str>, port: Option<u16>) -> PyResult<()> {
        let py = slf.py();
        let app = slf.get();
        let rates = app.operations.iter().any(|(one, _)| one.rate.is_some());
        let server = app.settings(host.map(str::to_owned), port);
        // With several workers this process is either a worker or the supervisor.
        let shared = run_seat(py, app.server.workers, &server, rates)?;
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
        modules::open(py, self.modules.as_ref())
    }

    /// The classes of the units, for what modules prepare when the app starts.
    fn _units(&self, py: Python<'_>) -> Py<PyTuple> {
        self.classes.clone_ref(py)
    }

    /// Closes the modules in use. `vector2._loop` calls it when the app stops.
    fn _close_modules(&self, py: Python<'_>) {
        modules::close(py);
    }

    /// Whether `[server] loop` asks for uvloop.
    #[getter]
    fn _wants_uvloop(&self) -> bool {
        self.server.event_loop == EventLoop::Uvloop
    }

    /// Refuses to start when a rule of the flavor is broken. Gives the warnings.
    fn _enforce(&self) -> PyResult<Vec<String>> {
        let mut config = self.config.lock().unwrap_or_else(PoisonError::into_inner);
        let warnings = v2_config::rules::enforce(&mut config).map_err(from_core)?;
        let line = |one: v2_config::rules::Finding| {
            format!("{}: {} ({})", one.setting, one.message, one.place)
        };
        Ok(warnings.into_iter().map(line).collect())
    }

    /// The values that are made before the application serves.
    fn _steps(&self) -> Steps {
        Steps::of_app(self.start.clone())
    }

    /// The hooks as `(unit, name, starts, timeout, call)`.
    #[allow(clippy::type_complexity)] // Read once, by `vector2._loop`.
    fn _hooks<'py>(
        &self,
        py: Python<'py>,
        steps: &Bound<'py, Steps>,
    ) -> PyResult<Vec<(usize, &str, bool, f64, Bound<'py, PyAny>)>> {
        let hooks = self.hooks.iter();
        let hooks = hooks.map(|hook| {
            let unit = steps.get().made()[self.units[hook.unit]].clone_ref(py);
            let call = unit.bind(py).getattr(&*hook.method)?;
            Ok((hook.unit, &*hook.name, hook.starts, hook.timeout, call))
        });
        hooks.collect()
    }

    /// The server for these values. It has not opened its port yet. `shared` is
    /// the seat of a worker, or None.
    #[pyo3(signature = (steps, event_loop, stopped, host, port, shared = None))]
    fn _server<'py>(
        &self,
        steps: &Bound<'py, Steps>,
        event_loop: &Bound<'py, PyAny>,
        stopped: Py<PyAny>,
        host: Option<String>,
        port: Option<u16>,
        shared: Option<Bound<'py, Shared>>,
    ) -> PyResult<Server> {
        let py = steps.py();
        let taken = shared
            .as_ref()
            .map(|shared| shared.get().take())
            .transpose()?;
        let values = std::mem::take(&mut *steps.get().made());
        // Without a module in use nothing can be direct, and nothing is looked up.
        let tools = self.modules.is_some().then(|| Tools::new(py)).transpose()?;
        let mut wraps = Vec::with_capacity(self.units.len());
        for unit in &self.units {
            wraps.push(tools.is_some() && direct::calls_modules(values[*unit].bind(py))?);
        }
        let asks = self.modules.as_ref().is_some_and(modules::Plan::wants_caller);
        let mut handlers = Vec::with_capacity(self.operations.len());
        let mut directs = Vec::with_capacity(self.operations.len());
        for (operation, makers) in &self.operations {
            let unit = values[self.units[operation.unit]].bind(py);
            let call = unit.getattr(&*operation.function)?;
            directs.push(match &tools {
                Some(tools) if wraps[operation.unit] => direct::of(tools, operation, &call)?,
                _ => None,
            });
            handlers.push(Handler {
                operation: operation.clone(),
                makers: makers.clone(),
                wraps: wraps[operation.unit] && (operation.is_async || operation.streams),
                asks: asks && (operation.is_async || operation.streams),
                call: call.unbind(),
            });
        }
        let inbox = Inbox::new(self.limits.max_queue)?;
        let (auth, tenant_count) = FixedAuth::new(&self.tokens);
        let tenants = tenants(tenant_count, &self.limits);
        let callers = auth.objects(py)?;
        let auth = Arc::new(auth);
        let operations = self.operations.iter().map(|(operation, _)| &**operation);
        let counters = taken.as_ref().and_then(|taken| taken.rates.clone());
        let mut routes = routes(
            operations,
            directs,
            &inbox,
            auth.clone(),
            &tenants,
            counters,
        );
        // The web paths of the modules in use, after the app's own routes.
        if let Some(plan) = &self.modules {
            let set = modules::current()?;
            let shared = WebShared {
                auth: &auth,
                tenants: &tenants,
                deadline: self.limits.request_deadline,
            };
            routes.extend(web_routes(&set, plan.web_routes(), &shared)?);
        }
        let mut headers = Vec::new();
        for (name, value) in &self.headers {
            match response_header(name, value) {
                Ok(header) => headers.push(header),
                Err(why) => stop!("vector.toml [security]: {name} {why}"),
            }
        }
        let app = match Routes::new(routes) {
            Ok(app) => app,
            Err(error) => stop!("{error}"),
        };
        let app = self.web.apply(app)?;
        let app = app
            .with_problem_details(self.server.errors == ErrorShape::Problem)
            .with_headers(headers);
        let app = Arc::new(app);
        // The engine services of the modules answer with these routes, once they run.
        if let Some(engine) = modules::engine() {
            let infos = infos_of(self.operations.iter().map(|(operation, _)| &**operation));
            engine.bind(Arc::downgrade(&app), auth, infos, self.limits.request_deadline);
        }
        let server = self.settings(host, port);
        let config = self.config.lock().unwrap_or_else(PoisonError::into_inner);
        // Known limit: with several workers, `max_inflight` and the tenant limits
        // count per worker, not for the whole app. 1.0.0 has the same gap.
        let mut site =
            Site::new(&config, &server, limits(&self.limits), app).map_err(from_core)?;
        if let Some(taken) = taken {
            site.listen = Listen::Shared(taken.udp, taken.seat);
            site.tcp = match taken.tcp {
                Some(tcp) => TcpPort::Shared(tcp),
                None => TcpPort::Off,
            };
        }
        Ok(Server::new(
            inbox,
            handlers,
            callers,
            values,
            Loop::new(event_loop, stopped)?,
            self.limits.max_wait,
            self.limits.request_deadline,
            server.host,
            site,
            self.limits.slow_step,
        ))
    }
}

impl App {
    /// The `[server]` settings, with the host and port of the call on top.
    fn settings(&self, host: Option<String>, port: Option<u16>) -> ServerSettings {
        let mut server = self.server.clone();
        server.host = host.unwrap_or(server.host);
        server.port = port.unwrap_or(server.port);
        server
    }

    /// What breaks a rule, in every flavor that the settings name.
    pub(crate) fn findings(&self) -> Vec<v2_config::rules::Finding> {
        let config = self.config.lock().unwrap_or_else(PoisonError::into_inner);
        v2_config::rules::check_all(&config)
    }
}

/// Logs and tracebacks from now on pass through `redact`.
fn clean_logs(py: Python<'_>) -> PyResult<()> {
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.swap(true, Relaxed) {
        return Ok(());
    }
    py.import("vector2._logs")?
        .call_method0("install")
        .map(drop)
}

fn read_tokens(
    tokens: Option<&Bound<'_, PyDict>>,
    flavor: &str,
) -> PyResult<Vec<(String, Caller)>> {
    let mut known = Vec::new();
    for (token, caller) in tokens.into_iter().flatten() {
        known.push((token.extract()?, caller.cast::<Caller>()?.get().clone()));
    }
    if !known.is_empty() && flavor != "dev" {
        stop!("Remove the fixed tokens. They are for dev only.");
    }
    Ok(known)
}

/// The folder of the file that creates the app, wherever that is run from.
fn folder_of_caller(py: Python<'_>) -> PyResult<PathBuf> {
    // A function of Rust has no frame, so the first one is the caller.
    let frame = py.import("sys")?.call_method1("_getframe", (0,))?;
    let file = frame
        .getattr("f_globals")?
        .call_method1("get", ("__file__",))?;
    let file: Option<PathBuf> = file.extract()?;
    let folder = file
        .as_deref()
        .and_then(Path::parent)
        .map(Path::to_path_buf);
    Ok(folder.unwrap_or_default())
}
