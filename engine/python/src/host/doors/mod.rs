//! The engine's own services for modules: `engine.routes/1`, `engine.call/1`,
//! `engine.open/1`, `engine.may_call/1`, `engine.events/1` and
//! `engine.works/1`, `engine.work/1`. One `Engine` per open set. The app binds its
//! routes and work when its server is made, and the network thread attaches its
//! runtime when it starts. Until then a call fails.

mod about;
mod access;
mod around;
mod asker;
mod body;
mod call;
mod info;
mod may_call;
mod open;
mod paths;
mod pulse;
mod session;
mod session_route;
mod web;
mod web_answer;
mod web_body;
mod work;
mod work_rights;

use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard, Weak};
use std::time::Duration;

use v2_core::limits::Gate;
use v2_loader::{Completer, DoorFlow, Doors, Owned, Switch, cell_answer};
use v2_abi::{Answer, Cell, OK};
use v2_runtime::App as Routes;

use crate::declare::WorkInfo;

pub(crate) use about::About;
pub(crate) use access::AccessDoor;
pub(crate) use around::{Around, Opened, seats as around_seats};
pub(crate) use info::{Info, of as infos_of};
pub(crate) use paths::{check as check_web, placed as place_web};
pub(crate) use pulse::{Recording, served_pulse, switched};
pub(crate) use web::{Shared as WebShared, routes as web_routes};
pub(crate) use work::{Marked, WorkDoor};
pub(crate) use work_rights::Rights;

/// Calls from modules that run at once in one worker. A call past it is refused
/// at once, never waited for, so a circle of calls cannot hold the worker.
const INNER_CALLS: usize = 512;

/// Streams of routes that modules read at once in one worker.
const INNER_STREAMS: usize = 256;

pub(crate) struct Engine {
    app: RwLock<Option<Weak<Routes>>>,
    infos: RwLock<Arc<[Info]>>,
    /// `request_deadline` of the app, for a call without an end of its own.
    deadline: RwLock<Duration>,
    runtime: RwLock<Option<tokio::runtime::Handle>>,
    inner: Arc<Gate>,
    /// Streams of `engine.open/1`: apart, so they never starve `engine.call/1`.
    streams: Arc<Gate>,
    work: RwLock<Option<WorkDoor>>,
    /// The marked methods, known before `prepare`; they run once `work` is bound.
    listed: RwLock<Option<Arc<[Arc<WorkInfo>]>>>,
    about: RwLock<Option<About>>,
    /// The rows of `engine.events/1`, bound with the routes.
    events: RwLock<Vec<Owned>>,
    /// The JSON of `engine.auth/1`, bound with the routes.
    auth: RwLock<String>,
    access: RwLock<Option<AccessDoor>>,
}

fn read<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

impl Engine {
    pub(crate) fn new() -> Self {
        Self {
            app: RwLock::new(None),
            infos: RwLock::new(Arc::from(Vec::new())),
            deadline: RwLock::new(Duration::ZERO),
            runtime: RwLock::new(None),
            inner: Gate::new(INNER_CALLS),
            streams: Gate::new(INNER_STREAMS),
            work: RwLock::new(None),
            listed: RwLock::new(None),
            about: RwLock::new(None),
            events: RwLock::new(Vec::new()),
            auth: RwLock::new(String::new()),
            access: RwLock::new(None),
        }
    }

    /// Binds the routes of the app. Called when its server is made.
    pub(crate) fn bind(&self, app: Weak<Routes>, infos: Vec<Info>, deadline: Duration) {
        *self.app.write().unwrap_or_else(PoisonError::into_inner) = Some(app);
        *self.infos.write().unwrap_or_else(PoisonError::into_inner) = infos.into();
        *self.deadline.write().unwrap_or_else(PoisonError::into_inner) = deadline;
    }

    /// Binds what `engine.routes/1` lists, before the server is made, so a module
    /// can read the routes while it prepares.
    pub(crate) fn bind_infos(&self, infos: Vec<Info>) {
        *self.infos.write().unwrap_or_else(PoisonError::into_inner) = infos.into();
    }

    /// Binds what `engine.works/1` lists, before the server is made, so a module can
    /// make its paths from the methods that are marked for it.
    pub(crate) fn bind_works(&self, works: Arc<[Arc<WorkInfo>]>) {
        *self.listed.write().unwrap_or_else(PoisonError::into_inner) = Some(works);
    }

    /// Binds what `engine.events/1` lists, with the routes.
    pub(crate) fn bind_events(&self, events: Vec<Owned>) {
        *self.events.write().unwrap_or_else(PoisonError::into_inner) = events;
    }

    /// Binds what `engine.auth/1` answers, with the routes.
    pub(crate) fn bind_auth(&self, facts: String) {
        *self.auth.write().unwrap_or_else(PoisonError::into_inner) = facts;
    }

    /// Binds what modules may know of the app. Called when its server is made.
    pub(crate) fn bind_about(&self, about: About) {
        *self.about.write().unwrap_or_else(PoisonError::into_inner) = Some(about);
    }

    /// Binds the marked methods of the app. Called when its server is made.
    pub(crate) fn bind_work(&self, door: WorkDoor) {
        *self.work.write().unwrap_or_else(PoisonError::into_inner) = Some(door);
    }

    /// Binds the roles of an app with stored roles. Called when its server is made.
    pub(crate) fn bind_access(&self, door: AccessDoor) {
        *self.access.write().unwrap_or_else(PoisonError::into_inner) = Some(door);
    }

    /// Gives the runtime that drives the calls. Called when the network thread starts.
    pub(crate) fn attach(&self, runtime: tokio::runtime::Handle) {
        *self.runtime.write().unwrap_or_else(PoisonError::into_inner) = Some(runtime);
    }

    fn app(&self) -> Option<Arc<Routes>> {
        read(&self.app).as_ref()?.upgrade()
    }

    fn deadline(&self) -> Duration {
        *read(&self.deadline)
    }

    fn runtime(&self) -> Option<tokio::runtime::Handle> {
        read(&self.runtime).clone()
    }
}

impl Doors for Engine {
    fn now(&self, service: &'static str) -> Option<Answer> {
        (service == "engine.about/1").then(|| about::answer(read(&self.about).as_ref()))
    }

    fn open(&self, args: &Cell<'_>, switch: &Arc<Switch>) -> Result<Arc<dyn DoorFlow>, Answer> {
        self.open_stream(args, switch)
    }

    fn start(&self, asker: &str, service: &'static str, args: &Cell<'_>, switch: &Arc<Switch>, done: Completer) {
        match service {
            "engine.works/1" => return self.works(asker, args, done),
            "engine.work/1" => return self.work(asker, args, switch, done),
            "engine.access/1" => return self.access(asker, args, done),
            _ => {}
        }
        if service == "engine.may_call/1" {
            return self.may_call(args, done);
        }
        if service == "engine.events/1" {
            done.answer(cell_answer(OK, Owned::List(read(&self.events).clone())));
            return;
        }
        if service == "engine.auth/1" {
            done.answer(cell_answer(OK, Owned::Text(read(&self.auth).clone())));
            return;
        }
        if service == "engine.routes/1" {
            // With "body" in the arguments, each row also names the parameter
            // that is the body. Older readers ask without it and see no change.
            let asked = ["body", "once", "answers", "places", "page", "callable"].map(|word| info::asks(args, word));
            let list = info::list(&read(&self.infos), asked);
            done.answer(cell_answer(OK, Owned::List(list)));
            return;
        }
        if service == "engine.pulse/1" {
            return pulse::answer(self.app(), args, done);
        }
        if service == "engine.body/1" {
            return body::answer(self.runtime(), args, switch, done);
        }
        match service {
            "engine.session_next/1" => return session::next(self.runtime(), asker, args, switch, done),
            "engine.session_send/1" => return session::send(self.runtime(), asker, args, switch, done),
            "engine.session_close/1" => return session::close(asker, args, done),
            _ => {}
        }
        self.call(args, switch, done);
    }
}
