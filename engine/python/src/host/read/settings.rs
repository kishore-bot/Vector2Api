//! The settings of the server, read after everything that may name one.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use pyo3::prelude::*;
use v2_config::{Config, LimitSettings, LogForm, PoolSettings, ServerSettings};
use v2_inject::Provider;
use v2_router::Origin;

use crate::checking;
use crate::declare::{Naming, Operation, Tools, answers_tables, app_wrapper};
use crate::errors::{from_core, stop};
use super::super::debug;
use super::super::dpop;
use super::super::log_line;
use super::super::make::Maker;
use super::super::modules;
use super::super::shared_cache::SharedRates;
use super::super::web::Web;
use super::mcp;

pub(super) struct Settings {
    pub(super) config: Config,
    pub(super) name: String,
    pub(super) server: ServerSettings,
    pub(super) limits: LimitSettings,
    pub(super) pools: PoolSettings,
    pub(super) shared_rates: Option<SharedRates>,
    pub(super) headers: Vec<(&'static str, String)>,
    pub(super) fresh: Vec<(String, u32)>,
    pub(super) dpop: Option<dpop::Asked>,
    pub(super) web: Web,
    pub(super) answers: Arc<super::super::out::Rules>,
    pub(super) keys: Arc<super::super::once_kept::Keys>,
    /// The wrapper of the app, for a path that no route serves.
    pub(super) unrouted: Option<Arc<v2_core::ErrorForm>>,
}

/// The app as far as the settings need it.
pub(super) struct App<'a, 'py> {
    pub(super) units: &'a [(Provider, Bound<'py, PyAny>)],
    pub(super) compiled: &'a [(Arc<Operation>, Arc<[Maker]>)],
    pub(super) modules: Option<&'a modules::Plan>,
    pub(super) answer: Option<&'a Bound<'py, PyAny>>,
    pub(super) json_names: Option<&'a str>,
    /// Services are apart.
    pub(super) apart: bool,
    /// Not one service of a split app.
    pub(super) alone: bool,
}

pub(super) fn settings<'py>(tools: &Tools<'py>, app_of: &App<'_, 'py>, mut config: Config) -> PyResult<Settings> {
    let py = tools.py;
    let App { units, compiled, modules, answer, json_names, apart, alone } = *app_of;
    let app = config.app().map_err(from_core)?;
    let server = config.server().map_err(from_core)?;
    let limits = debug::limits(config.limits(LimitSettings::default()).map_err(from_core)?);
    let pools = config.pools().map_err(from_core)?;
    crate::imports::check(py, &config.lazy_imports().map_err(from_core)?)?;
    let shared_rates = SharedRates::read(&mut config, limits.shared_rates)?;
    let security = config.security().map_err(from_core)?;
    let dpop = dpop::asked(&mut config, &security)?;
    let unrouted = match answer {
        Some(class) => {
            tools.names.route.set(Naming::read(json_names, "App")?);
            tools.edge(|| app_wrapper(tools, class))?
        }
        None => None,
    };
    let wrapped = compiled.iter().filter(|(one, _)| one.answers.as_ref().is_some_and(|said| said.wrapper.is_some()));
    if server.errors == v2_config::ErrorShape::Problem && (unrouted.is_some() || wrapped.count() > 0) {
        stop!(
            "errors = \"problem\" and a wrapper of the answers give two forms to one error. Remove \
             errors from [server], or answer= from App, the features, units and routes."
        );
    }
    let logins = [modules.and_then(|plan| plan.auth_cookie()), security.session_cookie.as_deref()];
    refuse_login_cookies(compiled, logins)?;
    // Before the unused sections are refused.
    let session_names = super::session_cookies::read(&mut config, compiled, &limits, logins)?;
    let answered = config.answers().map_err(from_core)?;
    let answers = Arc::new(super::super::out::Rules {
        folders: answered.folders,
        redirects: answered.redirects,
        session_cookie: security.session_cookie.clone(),
        login_cookie: None,
        session_names,
    });
    // Only a `once=True` route with a Reply seals what it stores.
    let replies = compiled.iter().any(|(one, _)| one.once && one.out.is_some());
    let keys = match replies {
        true => Arc::new(super::super::once_kept::Keys::read(&mut config).map_err(from_core)?),
        false => Arc::default(),
    };
    let (headers, fresh) = (security.headers, security.fresh);
    let web = Web::read(&mut config, modules, security.session_cookie)?;
    if modules.is_some_and(|plan| plan.uses("mcp")) {
        mcp::check(&mut config, compiled, alone)?;
    }
    if checking::active() {
        answers_tables(py, units, compiled.iter().map(|(one, _)| &**one), apart)?;
    }
    // Settings of features of other services are not read here.
    if alone {
        config.refuse_unused().map_err(from_core)?;
    }
    clean_logs(py, server.log, &config.flavor)?;
    if !checking::active() {
        v2_faults::serve(&config.folder);
    }
    Ok(Settings {
        name: app.name,
        server,
        limits,
        pools,
        shared_rates,
        headers,
        fresh,
        dpop,
        web,
        answers,
        keys,
        unrouted,
        config,
    })
}

/// From now on a line of the log has the id of its request, is written as
/// `[server] log` says, and passes through `redact` when the app has secrets.
fn clean_logs(py: Python<'_>, form: LogForm, flavor: &str) -> PyResult<()> {
    static DONE: AtomicBool = AtomicBool::new(false);
    static HIDING: AtomicBool = AtomicBool::new(false);
    let logs = py.import("vector2._logs")?;
    if !DONE.swap(true, Relaxed) {
        logs.call_method0("install")?;
    }
    if v2_config::redact::active() && !HIDING.swap(true, Relaxed) {
        logs.call_method0("hide")?;
    }
    log_line::use_form(py, form == LogForm::Json, flavor)
}

/// A handler that read the cookie of the login could give it away, or believe it
/// without the checks of the engine. Asked here, so `vector2 check` says it too.
fn refuse_login_cookies(compiled: &[(Arc<Operation>, Arc<[Maker]>)], logins: [Option<&str>; 2]) -> PyResult<()> {
    for (operation, _) in compiled {
        for param in &operation.query_params {
            if matches!(param.origin(), Origin::Cookie) && logins.contains(&Some(param.name())) {
                stop!(
                    "{}: the cookie {} holds the login of the app, which the engine checks itself. Take \
                     `caller: Caller`, or give the cookie another name.",
                    operation.name,
                    param.name()
                );
            }
        }
    }
    Ok(())
}
