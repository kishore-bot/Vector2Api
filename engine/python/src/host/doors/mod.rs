//! The engine's own services for modules: `engine.routes/1` and `engine.call/1`.
//! One `Engine` per open set. The app binds its routes when its server is made, and
//! the network thread attaches its runtime when it starts. Until then a call fails.

mod call;
mod info;
mod paths;
mod pulse;
mod web;
mod web_answer;

use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard, Weak};
use std::time::Duration;

use v2_core::limits::Gate;
use v2_loader::{Completer, Doors, Owned, Switch, cell_answer};
use v2_abi::{Cell, OK};
use v2_runtime::App as Routes;
use v2_security::Caller;

use super::auth::FixedAuth;

pub(crate) use info::{Info, of as infos_of};
pub(crate) use paths::{check as check_web, placed as place_web};
pub(crate) use pulse::{Recording, switched};
pub(crate) use web::{Shared as WebShared, routes as web_routes};

/// Calls from modules that run at once in one worker. A call past it is refused
/// at once, never waited for, so a circle of calls cannot hold the worker.
const INNER_CALLS: usize = 64;

pub(crate) struct Engine {
    app: RwLock<Option<Weak<Routes>>>,
    auth: RwLock<Option<Arc<FixedAuth>>>,
    infos: RwLock<Arc<[Info]>>,
    /// `request_deadline` of the app, for a call without an end of its own.
    deadline: RwLock<Duration>,
    runtime: RwLock<Option<tokio::runtime::Handle>>,
    inner: Arc<Gate>,
}

fn read<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

impl Engine {
    pub(crate) fn new() -> Self {
        Self {
            app: RwLock::new(None),
            auth: RwLock::new(None),
            infos: RwLock::new(Arc::from(Vec::new())),
            deadline: RwLock::new(Duration::ZERO),
            runtime: RwLock::new(None),
            inner: Gate::new(INNER_CALLS),
        }
    }

    /// Binds the routes of the app. Called when its server is made.
    pub(crate) fn bind(&self, app: Weak<Routes>, auth: Arc<FixedAuth>, infos: Vec<Info>, deadline: Duration) {
        *self.app.write().unwrap_or_else(PoisonError::into_inner) = Some(app);
        *self.auth.write().unwrap_or_else(PoisonError::into_inner) = Some(auth);
        *self.infos.write().unwrap_or_else(PoisonError::into_inner) = infos.into();
        *self.deadline.write().unwrap_or_else(PoisonError::into_inner) = deadline;
    }

    /// Gives the runtime that drives the calls. Called when the network thread starts.
    pub(crate) fn attach(&self, runtime: tokio::runtime::Handle) {
        *self.runtime.write().unwrap_or_else(PoisonError::into_inner) = Some(runtime);
    }

    fn app(&self) -> Option<Arc<Routes>> {
        read(&self.app).as_ref()?.upgrade()
    }

    fn caller(&self, id: u32) -> Option<Caller> {
        read(&self.auth).as_ref()?.caller(id)
    }

    fn deadline(&self) -> Duration {
        *read(&self.deadline)
    }

    fn runtime(&self) -> Option<tokio::runtime::Handle> {
        read(&self.runtime).clone()
    }
}

impl Doors for Engine {
    fn start(&self, service: &'static str, args: &Cell<'_>, switch: &Arc<Switch>, done: Completer) {
        if service == "engine.routes/1" {
            let list = info::list(&read(&self.infos));
            done.answer(cell_answer(OK, Owned::List(list)));
            return;
        }
        if service == "engine.pulse/1" {
            return pulse::answer(self.app(), args, done);
        }
        self.call(args, switch, done);
    }
}
