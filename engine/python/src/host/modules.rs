//! Modules of the running app. They are checked when the app is made, opened
//! when it starts (in each worker), and closed when it stops. Handlers call them
//! through `vector2._engine`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use pyo3::exceptions::PyRuntimeError;
use pyo3::prelude::*;
use v2_config::{Config, EntryKind, SERVICE_VARIABLE};
use v2_loader::{DoorSpec, KindEntry, Kinds, Loaded, Section, Set, Stopped, Value, WebRoute, load_all};

use super::{database_named::databases_named, delivery, shared_cache::SharedCache};
use super::doors::{Engine, place_web, switched};
use super::verify::MAX_AUTH_MODULES;
use crate::declare::Provided;
use crate::errors::{StartupError, from_core, stop};

/// Most calls one module runs at once, in one worker.
const CALLS: usize = 4096;

/// What the app opens. Loaded and checked when the app is made; opened later.
pub(crate) struct Plan {
    pub(super) loaded: Vec<Loaded>,
    sections: Vec<(String, Section)>,
    kinds: Kinds,
    /// A module in use says `caller = true`, so requests keep an asker.
    caller: bool,
    /// The `[[routes]]` of the modules in use.
    web: Vec<WebRoute>,
    /// The `[[provides]]` of the modules in use.
    provided: Vec<Provided>,
    /// The modules that say who a caller is (`[auth]`), in the order of use, each
    /// with its service.
    auth: Vec<(String, String)>,
    /// The `rights` services of those modules, each with its module.
    rights: Vec<(String, String)>,
    /// The cookie of `[auth]`, when one of them names it.
    cookie: Option<String>,
    /// `[cache]`, for the database modules.
    cache: Option<SharedCache>,
}

impl Plan {
    /// Reads `[modules]`, loads the named modules, reads their sections, entries and
    /// secrets, and checks them. Nothing is opened here, so `vector2 check` and the
    /// supervisor of workers use it too. None when no module is in use.
    ///
    /// # Errors
    /// A module is not installed, a kind names no module in use, or a module's
    /// library, table or settings are wrong.
    pub(crate) fn read(py: Python<'_>, config: &mut Config) -> PyResult<Option<Self>> {
        let mut names = config.module_names().map_err(from_core)?;
        let mut entries = config.entry_kinds();
        if names.is_empty() {
            if let Some(entry) = entries.first() {
                stop!(
                    "[{}] has kind = \"{}\", but no module is in [modules] use. Add it to use, or remove the kind.",
                    entry.path(),
                    entry.kind
                );
            }
            return Ok(None);
        }
        let root = installed_root(py)?;
        let mut loaded = load_all(&root, &names).map_err(startup)?;
        with_needed(&root, &mut names, &mut loaded)?;
        if config.folder.as_os_str().is_empty()
            && let Some(module) = loaded.iter().find(|one| one.manifest.app_file)
        {
            stop!(
                "the module {} looks into the vector.toml of the app, and this app was made with config=. Leave \
                 config= out and let the app read its file",
                module.manifest.name
            );
        }
        for module in loaded.iter().filter(|one| one.manifest.entries) {
            entries.extend(config.own_entries(&module.manifest.name));
        }
        // An app that is made without a file has no folder of its own: then the
        // folder where the program runs.
        let own = match config.folder.as_os_str().is_empty() {
            true => Path::new("."),
            false => &config.folder,
        };
        let app_folder = std::path::absolute(own)
            .unwrap_or_else(|_| config.folder.clone())
            .display()
            .to_string();
        // A name in an app that is not split stops the start, in `remote::part`.
        let service = std::env::var(SERVICE_VARIABLE).ok().filter(|name| !name.is_empty());
        let mut sections = Vec::with_capacity(names.len());
        let mut web = Vec::new();
        for (module, name) in loaded.iter().zip(&names) {
            if !module.manifest.library {
                // No library, so it reads no settings of its own. The entries that name
                // it (its `kind`) carry the settings.
                sections.push((name.clone(), Section::empty()));
                continue;
            }
            let table = config.module_section(name);
            web.extend(place_web(name, switched(config, name, module.manifest.routes.clone())?, table.as_ref())?);
            // The values of such a section stand in its entries.
            let table = table.filter(|_| !module.manifest.entries);
            let mut section = Section::from_table(table.as_ref());
            for secret in module.manifest.secrets.iter().filter(|_| !module.manifest.entries) {
                if let Some(value) = config.secret(name, secret).map_err(from_core)? {
                    section.set(secret, Value::Text(value));
                }
            }
            // Every module gets the folder of the app and the flavor first, in every way
            // it is opened. The user cannot replace them.
            if section.has("folder") {
                stop!("[{name}] has the key folder, which the engine fills in by itself. The module has another key, such as dir.");
            } else if section.has("flavor") {
                stop!("[{name}] has the key flavor, which the engine fills in by itself. Choose it with --flavor.");
            }
            if module.manifest.service {
                if section.has("service") {
                    stop!("[{name}] has the key service, which the engine fills in by itself. Choose it with --service.");
                }
                if let Some(service) = &service {
                    section.prepend("service", Value::Text(service.clone()));
                }
            }
            section.prepend("flavor", Value::Text(config.flavor.clone()));
            section.prepend("folder", Value::Text(app_folder.clone()));
            sections.push((name.clone(), section));
        }
        for entry in &entries {
            let Some(index) = names.iter().position(|name| *name == entry.kind) else {
                stop!(
                    "[{}] has kind = \"{}\", but {} is not in [modules] use. Add it to use, or remove the kind.",
                    entry.path(),
                    entry.kind,
                    entry.kind
                );
            };
            sections[index].1.add_entry(&entry.entry, entry_section(config, entry, &loaded[index])?);
        }
        databases_named(&loaded, &names, &sections, &entries)?;
        let kinds = kinds_of(&entries);
        let provided = provided_of(&loaded, &names, &entries);
        for (module, (_, section)) in loaded.iter().zip(&sections) {
            module.check(section).map_err(startup)?;
        }
        let caller = loaded.iter().any(|module| module.manifest.caller);
        let (auth, cookie) = auth_of(&loaded)?;
        let rights = loaded.iter().filter_map(|one| {
            let service = one.manifest.auth.as_ref()?.rights.clone()?;
            Some((one.manifest.name.clone(), service))
        });
        let rights = rights.collect();
        let cache = SharedCache::read(config, &loaded, &entries, &app_folder)?;
        Ok(Some(Self {
            cache,
            rights,
            auth,
            cookie,
            loaded,
            sections,
            kinds,
            caller,
            web,
            provided,
        }))
    }

    /// Whether the module of this name is in `[modules] use`.
    pub(crate) fn uses(&self, name: &str) -> bool {
        self.loaded.iter().any(|one| one.manifest.name == name)
    }

    /// What is missing for stored events to leave this service (`sends`), or to
    /// come in (`receives`). A broker is a module that takes them.
    pub(crate) fn broker_missing(&self, config: &mut Config, sends: bool, receives: bool) -> Option<&'static str> {
        let events = config.module_section("events");
        let forward = events.as_ref().and_then(|section| section.get("forward")?.as_array());
        let forwarded: Vec<&str> = forward
            .into_iter()
            .flatten()
            .filter_map(|name| name.as_str()?.split('/').next())
            .collect();
        let (mut out, mut into) = (false, false);
        for one in &self.loaded {
            let manifest = &one.manifest;
            if !manifest.uses.iter().any(|used| used.service == "events.take/1") {
                continue;
            }
            let Some(section) = config.module_section(&manifest.name) else {
                continue;
            };
            out |= section.contains_key("send") && forwarded.contains(&manifest.name.as_str());
            into |= section.contains_key("receive");
        }
        match () {
            () if sends && !out => Some("[events] forward = [\"nats/out\"] and send in the section of that broker"),
            () if !sends && receives && !into => Some("receive in the section of a broker"),
            () => None,
        }
    }

    /// Whether a module in use wants the caller of each request.
    pub(crate) fn wants_caller(&self) -> bool {
        self.caller
    }

    /// The classes whose objects the modules in use give (`[[provides]]`).
    pub(crate) fn provided(&self) -> &[Provided] {
        &self.provided
    }

    /// Whether a module in use gives this service.
    pub(crate) fn gives(&self, service: &str) -> bool {
        let mut given = self.loaded.iter().flat_map(|one| &one.manifest.gives);
        given.any(|name| name == service)
    }

    /// Why the database of `entry` cannot hold a `lock=`, or None. The module
    /// that gives the entry is found as a call finds it, and must also give the
    /// services of `lock=`: a database without such a lock, or a module that is
    /// older than the word, does not.
    pub(crate) fn lock_refusal(&self, entry: &str) -> Option<String> {
        let gives = |one: &Loaded, service: &str| one.manifest.gives.iter().any(|name| name == service);
        let drivers: Vec<&Loaded> = self.loaded.iter().filter(|one| gives(one, "db.begin/1")).collect();
        let named = self.kinds.iter().filter(|kind| kind.entry == entry);
        let of_entry = named
            .filter_map(|kind| drivers.iter().find(|one| one.manifest.name == kind.module))
            .next();
        match of_entry.or(if drivers.len() == 1 { drivers.first() } else { None }) {
            Some(one) if gives(one, "db.begin_locked/1") && gives(one, "db.run_locked/1") => None,
            Some(one) => Some(format!(
                "the module {} has no lock that ends with a transaction. Use PostgreSQL or SQLite for this \
                 command, update the module, or remove lock=",
                one.manifest.name
            )),
            None => Some("there is no database for it. Add [db] to vector.toml, or remove lock=".into()),
        }
    }

    /// The modules that say who a caller is, each with its service.
    pub(crate) fn auth(&self) -> &[(String, String)] {
        &self.auth
    }

    /// The services that say what an account may do today.
    pub(crate) fn rights(&self) -> &[(String, String)] {
        &self.rights
    }

    /// The cookie that holds the token too.
    pub(crate) fn auth_cookie(&self) -> Option<&str> {
        self.cookie.as_deref()
    }

    /// The modules that name a service for `prepare` or `ready`, in the order in
    /// which they were opened.
    pub(crate) fn starts(&self, set: &Set, ready: bool) -> Vec<(String, String)> {
        let opened = set.opened_names().iter();
        opened
            .filter_map(|name| {
                let module = self.loaded.iter().find(|one| one.manifest.name == *name)?;
                let manifest = &module.manifest;
                let service = match ready {
                    true => &manifest.ready,
                    false => &manifest.prepare,
                };
                Some((manifest.name.clone(), service.clone()?))
            })
            .collect()
    }

    /// The `[door]` of the module of this name, if it is in use and has one.
    pub(crate) fn door(&self, module: &str) -> Option<&DoorSpec> {
        let found = self.loaded.iter().find(|one| one.manifest.name == module)?;
        found.manifest.door.as_ref()
    }

    /// The brokers whose section says `receive`: what others publish there
    /// comes in as events.
    pub(crate) fn receivers(&self, config: &mut Config) -> Vec<String> {
        let brokers = self.loaded.iter().filter(|one| {
            one.manifest.uses.iter().any(|used| used.service == "events.take/1")
        });
        let names = brokers.map(|one| one.manifest.name.clone());
        let received = |name: &String| {
            config.module_section(name).is_some_and(|section| section.contains_key("receive"))
        };
        names.filter(received).collect()
    }

    /// `(module, service, gives)` of each module that makes paths at the start.
    pub(super) fn path_services(&self) -> impl Iterator<Item = (&str, &str, &[String])> {
        self.loaded.iter().filter_map(|one| {
            let manifest = &one.manifest;
            let service = manifest.paths.as_deref()?;
            Some((manifest.name.as_str(), service, manifest.gives.as_slice()))
        })
    }

    /// The web paths that the modules in use answer (`[[routes]]`).
    pub(crate) fn web_routes(&self) -> &[WebRoute] {
        &self.web
    }

    /// Whether a module in use says that it asks this service.
    pub(crate) fn asks(&self, service: &str) -> bool {
        let used = self.loaded.iter().flat_map(|one| &one.manifest.uses);
        used.into_iter().any(|one| one.service == service)
    }
}

/// The modules with `[auth]`, and the one cookie they name.
#[allow(clippy::type_complexity)] // Read once, by `Plan::read`.
fn auth_of(loaded: &[Loaded]) -> PyResult<(Vec<(String, String)>, Option<String>)> {
    let mut auth = Vec::new();
    let mut cookie: Option<(&str, &str)> = None;
    for module in loaded {
        let manifest = &module.manifest;
        let Some(spec) = &manifest.auth else {
            continue;
        };
        auth.push((manifest.name.clone(), spec.verify.clone()));
        match (cookie, spec.cookie.as_deref()) {
            (Some((first, known)), Some(name)) if known != name => stop!(
                "the modules {first} and {} name different cookies in [auth] ({known} and {name}). \
                 One app has one. Remove one of the modules from [modules] use.",
                manifest.name
            ),
            (None, Some(name)) => cookie = Some((&manifest.name, name)),
            _ => {}
        }
    }
    if auth.len() > MAX_AUTH_MODULES {
        stop!("at most {MAX_AUTH_MODULES} modules in [modules] use may say who a caller is.");
    }
    Ok((auth, cookie.map(|(_, name)| name.to_owned())))
}

/// What each module provides, with the entries that are its own: those of its
/// kind, or for a module without a library the sections under its name.
fn provided_of(loaded: &[Loaded], names: &[String], entries: &[EntryKind]) -> Vec<Provided> {
    let mut found = Vec::new();
    for (module, name) in loaded.iter().zip(names) {
        let library = module.manifest.library;
        for spec in &module.manifest.provides {
            let own = entries
                .iter()
                .filter(|entry| entry.kind == *name || (!library && entry.section == *name));
            found.push(Provided {
                module: name.clone(),
                spec: spec.clone(),
                entries: own.map(|entry| entry.entry.clone()).collect(),
            });
        }
    }
    found
}

/// The values of one entry, with the secrets of its module.
fn entry_section(config: &Config, entry: &EntryKind, module: &Loaded) -> PyResult<Section> {
    let mut section = Section::from_table(Some(&entry.table));
    for secret in &module.manifest.secrets {
        if let Some(value) = config.secret(&entry.path(), secret).map_err(from_core)? {
            section.set(secret, Value::Text(value));
        }
    }
    Ok(section)
}

/// Every section that names a kind. Two sections may share an entry name; the
/// engine picks by the module that gives the service (see `Registry::find`).
fn kinds_of(entries: &[EntryKind]) -> Kinds {
    entries
        .iter()
        .map(|entry| KindEntry {
            entry: entry.entry.clone(),
            module: entry.kind.clone(),
            section: entry.path(),
        })
        .collect()
}

/// The folder of the installed `vector2` package. Modules live inside it.
pub(crate) fn installed_root(py: Python<'_>) -> PyResult<PathBuf> {
    let file = py.import("vector2")?.getattr("__file__")?.extract::<String>()?;
    Ok(Path::new(&file).parent().map_or_else(PathBuf::new, Path::to_path_buf))
}

/// Adds the modules without a library that others need by name, such as `db` for
/// `postgres`. Nothing of them is opened, so nobody has to list them.
fn with_needed(root: &Path, names: &mut Vec<String>, loaded: &mut Vec<Loaded>) -> PyResult<()> {
    let mut at = 0;
    while at < loaded.len() {
        for need in loaded[at].manifest.needs.clone() {
            if need.contains('/') || names.contains(&need) {
                continue;
            }
            // Not there, or with a library: the loader says what to do.
            let Ok(manifest) = v2_loader::read_manifest(&root.join(&need)) else {
                continue;
            };
            if !manifest.library {
                loaded.extend(load_all(root, std::slice::from_ref(&need)).map_err(startup)?);
                names.push(need);
            }
        }
        at += 1;
    }
    Ok(())
}

fn startup(error: v2_loader::LoadError) -> PyErr {
    StartupError::new_err(error.to_string())
}

/// The set of this worker, while the app runs.
static CURRENT: RwLock<Option<Arc<Set>>> = RwLock::new(None);

/// The engine services of the set, while the app runs. Bound to the app and the network.
static ENGINE: RwLock<Option<Arc<Engine>>> = RwLock::new(None);

/// Opens the modules of `plan` for this worker. Called when the app starts.
pub(crate) fn open(py: Python<'_>, plan: Option<&Plan>) -> PyResult<()> {
    let Some(plan) = plan else {
        return Ok(());
    };
    open_set(py, plan, &plan.loaded)
}

/// Opens only the modules of these names, for a command that needs nothing but
/// the routes (`serve = "routes"`). No other module starts, so no database.
pub(crate) fn open_only(py: Python<'_>, plan: Option<&Plan>, names: &[String]) -> PyResult<()> {
    let Some(plan) = plan else {
        return Ok(());
    };
    let loaded = load_all(&installed_root(py)?, names).map_err(startup)?;
    open_set(py, plan, &loaded)
}

fn open_set(py: Python<'_>, plan: &Plan, loaded: &[Loaded]) -> PyResult<()> {
    super::checks::alone(current().is_ok())?;
    v2_loader::set_sink(delivery::log_line);
    delivery::listen(&py.import("asyncio")?.call_method0("get_running_loop")?)?;
    delivery::open_log();
    v2_loader::set_test(super::testing::asked() && plan.uses("testing"));
    let set = Set::open(loaded, &super::isolate::sections(&plan.sections)?, plan.kinds.clone(), CALLS);
    let set = set.map_err(|error| {
        close(py); // Writes the lines that say why, and takes the reader away again.
        startup(error)
    })?;
    let engine = Arc::new(Engine::new());
    set.bind_doors(engine.clone());
    *ENGINE.write().unwrap_or_else(PoisonError::into_inner) = Some(engine);
    let set = Arc::new(set);
    *CURRENT.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&set));
    if let Some(cache) = &plan.cache
        && let Err(error) = cache.give(&set, loaded)
    {
        close(py);
        return Err(error);
    }
    Ok(())
}

/// The modules that have not said yet that they ended their work, once asked.
static STOPPED: Mutex<Option<Stopped>> = Mutex::new(None);

/// Tells the modules that the stop of the app has begun. It does not wait.
pub(crate) fn stopping() {
    if let Ok(set) = current() {
        set.stopping();
    }
}

/// Asks the modules, on the first call, to say when their work has ended. True
/// when all have. Never waits.
pub(crate) fn stopped() -> bool {
    let Ok(set) = current() else {
        return true;
    };
    let mut waiting = STOPPED.lock().unwrap_or_else(PoisonError::into_inner);
    waiting.get_or_insert_with(|| set.stopped()).done()
}

/// Gives up on the modules that are late, and names them in the log.
pub(crate) fn late() {
    if let Some(mut waiting) = STOPPED.lock().unwrap_or_else(PoisonError::into_inner).take() {
        waiting.late();
    }
}

/// Closes the modules of this worker, in reverse order, and removes the reader of
/// the loop. Called when the app stops.
pub(crate) fn close(py: Python<'_>) {
    let set = CURRENT.write().unwrap_or_else(PoisonError::into_inner).take();
    *ENGINE.write().unwrap_or_else(PoisonError::into_inner) = None;
    drop(STOPPED.lock().unwrap_or_else(PoisonError::into_inner).take());
    // Closing waits for the threads of the modules. They never need Python.
    py.detach(move || drop(set));
    v2_loader::set_test(false);
    delivery::quiet(py);
}

/// The engine services of the open set, if any.
pub(super) fn engine() -> Option<Arc<Engine>> {
    ENGINE.read().unwrap_or_else(PoisonError::into_inner).clone()
}

/// Gives the runtime of the network thread to the engine services, so they can
/// drive the calls that wait. Called when the network thread starts.
pub(crate) fn attach_runtime(runtime: tokio::runtime::Handle) {
    if let Some(engine) = engine() {
        engine.attach(runtime);
    }
}

pub(super) fn current() -> PyResult<Arc<Set>> {
    let set = CURRENT.read().unwrap_or_else(PoisonError::into_inner).clone();
    set.ok_or_else(|| {
        PyRuntimeError::new_err(
            "no module is open here. Modules open when the app starts: app.run() or app.serve().",
        )
    })
}

/// Refuses a service that the app may not call by name. Used by `module_call` and
/// `module_ask` only: a handler of the app that the module set up still runs.
pub(super) fn not_private(set: &Set, target: u32, service: &str) -> PyResult<()> {
    if set.is_private(target) {
        return Err(PyRuntimeError::new_err(format!(
            "{service} is private to its module. Other modules may use it; the app may not call it by name."
        )));
    }
    Ok(())
}

/// The service of a call, or the message that says which module to install.
pub(super) fn target(set: &Set, service: &str, entry: &str) -> PyResult<u32> {
    set.target(service, entry).map_err(|_| {
        let module = service.split(['.', '/']).next().unwrap_or(service);
        PyRuntimeError::new_err(format!(
            "{service} needs the module {module}. Run: vector2 install {module}"
        ))
    })
}
