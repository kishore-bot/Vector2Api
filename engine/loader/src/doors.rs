//! The services of the engine itself, which a module asks for by name. Their numbers
//! sit at the top of the range, so no table is searched for them. `engine.routes/1`,
//! `engine.call/1`, `engine.works/1` and `engine.work/1` are bound later, when the app is
//! ready (`Set::bind_doors`); the two flow services are the loader's own.

use std::ffi::c_void;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use v2_abi::{Answer, CANCELLED, Cell, FAILED, NOT_FOUND};

use crate::answer::{CallError, Kind, failure};
use crate::host::{Core, Owner};
use crate::instance::Started;
use crate::waiter::SendPtr;

/// The names of the engine services. A number is `BASE` plus the place of the name.
pub const SERVICES: [&str; 17] = [
    "engine.routes/1",
    "engine.call/1",
    "engine.flow_next/1",
    "engine.flow_close/1",
    "engine.pulse/1",
    // New names go at the end: the numbers are the places.
    "engine.works/1",
    "engine.work/1",
    "engine.access/1",
    "engine.about/1",
    "engine.body/1",
    "engine.session_next/1",
    "engine.session_send/1",
    "engine.session_close/1",
    "engine.open/1",
    "engine.events/1",
    "engine.auth/1",
    "engine.may_call/1",
];

/// The first number of an engine service. Module services are numbered from zero.
pub const BASE: u32 = NOT_FOUND - 17;

/// The number of `engine.flow_next/1`: the place of its name above [`BASE`].
pub(crate) const FLOW_NEXT: u32 = BASE + 2;
/// The number of `engine.flow_close/1`.
pub(crate) const FLOW_CLOSE: u32 = BASE + 3;

/// The number of `engine.open/1`, the one engine service that gives a flow.
pub(crate) const OPEN: u32 = BASE + 13;

/// Whether this number is of a service that gives a flow.
pub(crate) fn gives_flow(number: u32) -> bool {
    (crate::registry::FLOW_BASE..BASE).contains(&number) || number == OPEN
}

/// The number of an engine service, or `None` for any other name.
#[must_use]
pub fn number_of(name: &str) -> Option<u32> {
    SERVICES
        .iter()
        .position(|service| *service == name)
        .map(|at| BASE + at as u32)
}

/// The name of an engine service number. `None` for a module's number.
#[must_use]
pub fn name_of(number: u32) -> Option<&'static str> {
    let at = number.checked_sub(BASE)?;
    SERVICES.get(at as usize).copied()
}

/// Cancels one call to an engine service. The action is set once the call has
/// started; a cancel that comes before it runs the action at once.
#[derive(Default)]
pub struct Switch {
    state: Mutex<SwitchState>,
}

#[derive(Default)]
struct SwitchState {
    cancelled: bool,
    action: Option<Box<dyn FnOnce() + Send>>,
}

impl Switch {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn lock(&self) -> MutexGuard<'_, SwitchState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `action` when the module cancels the call. Runs it now when it was cancelled already.
    pub fn arm(&self, action: impl FnOnce() + Send + 'static) {
        let mut state = self.lock();
        if state.cancelled {
            drop(state);
            action();
            return;
        }
        state.action = Some(Box::new(action));
    }

    /// The module no longer waits. Runs the action once.
    pub(crate) fn cancel(&self) {
        let action = {
            let mut state = self.lock();
            state.cancelled = true;
            state.action.take()
        };
        if let Some(action) = action {
            action();
        }
    }
}

/// The one answer of a call to an engine service. Dropped without an answer, it
/// answers `CANCELLED`, so the module always gets exactly one answer.
pub struct Completer {
    core: SendPtr,
    owner: Owner,
    ticket: u64,
    answered: bool,
}

impl Completer {
    pub(crate) fn new(asker: &Core, owner: Owner, ticket: u64) -> Self {
        Self {
            core: SendPtr(std::ptr::from_ref(asker).cast_mut().cast::<c_void>()),
            owner,
            ticket,
            answered: false,
        }
    }

    /// Gives the answer to the module. Any thread may call it.
    pub fn answer(mut self, answer: Answer) {
        self.answered = true;
        self.send(answer);
    }

    fn send(&self, answer: Answer) {
        // SAFETY: the asks of the module count until this answer is sent, and
        // the asking core waits for them before it is freed.
        let core = unsafe { &*self.core.0.cast::<Core>() };
        core.finish_ask(self.ticket, self.owner, answer);
    }
}

impl Drop for Completer {
    fn drop(&mut self) {
        if !self.answered {
            self.send(failure(CANCELLED, "cancelled", "the call ended before it had an answer"));
        }
    }
}

/// A flow that the engine gives. Dropping it ends the flow: a block that is
/// being made is then stopped, and its [`FlowDone`] answers that it was.
pub trait DoorFlow: Send + Sync {
    /// Makes the next block of `max` items at most, and answers `done` with
    /// `[LIST of items, BOOL ended]` or a failure. One ask at a time.
    fn next(&self, max: usize, done: FlowDone);
}

/// The one answer of an ask for a block of an engine flow. Dropped without an
/// answer, it answers `CANCELLED`, so the asker always gets exactly one.
pub struct FlowDone(Option<Box<dyn FnOnce(Answer) + Send>>);

impl FlowDone {
    /// The engine makes one for each ask; a test of a flow makes its own.
    #[must_use]
    pub fn new(deliver: impl FnOnce(Answer) + Send + 'static) -> Self {
        Self(Some(Box::new(deliver)))
    }

    pub fn answer(mut self, answer: Answer) {
        if let Some(deliver) = self.0.take() {
            deliver(answer);
        }
    }
}

impl Drop for FlowDone {
    fn drop(&mut self) {
        if let Some(deliver) = self.0.take() {
            deliver(failure(CANCELLED, "cancelled", "the flow ended before it had a block"));
        }
    }
}

/// The engine services. The app binds one object for the set; it gets each call once.
pub trait Doors: Send + Sync {
    /// The answer of a service that answers at once, such as `engine.about/1`.
    /// `None` for every other one.
    fn now(&self, _service: &'static str) -> Option<Answer> {
        None
    }


    /// Opens the flow of `engine.open/1`. It answers at once: the flow, or a
    /// refusal. `switch` is cancelled when the flow is closed, and the host may
    /// attach it to the handle of a request, so the flow ends with the request.
    ///
    /// # Errors
    /// The answer that the module gets instead of a flow.
    fn open(&self, _args: &Cell<'_>, _switch: &Arc<Switch>) -> Result<Arc<dyn DoorFlow>, Answer> {
        Err(failure(FAILED, "unavailable", "the engine gives no flows here"))
    }

    /// Starts `service` (one of [`SERVICES`]) for the module `asker`, whose name the
    /// engine knows from the instance that asks, never from the arguments. `args` is
    /// the cell of the call: copy what is needed before returning. The answer goes through `done`, once, now or later.
    /// A call that can be cancelled arms `switch`.
    fn start(&self, asker: &str, service: &'static str, args: &Cell<'_>, switch: &Arc<Switch>, done: Completer);
}

/// Starts an engine service for `asker`. The module gets `LATER` and the answer
/// comes through its `done`, also when the answer is ready at once.
pub(crate) fn ask(asker: &Core, target: u32, ticket: u64, args: *const Cell<'_>) -> Result<Started, CallError> {
    let Some(name) = name_of(target) else {
        return Err(CallError {
            kind: Kind::Failed,
            code: "unknown".into(),
            message: format!("no engine service has the number {target}"),
            fields: Vec::new(),
        });
    };
    if let Some(answer) = asker.registry.doors.get().and_then(|doors| doors.now(name)) {
        return Ok(Started::Now(answer, None));
    }
    let owner = asker.owner_wait().ok_or_else(|| CallError {
        kind: Kind::Failed,
        code: "not-open".into(),
        message: format!("{} asks before it is open. Ask after open returns.", asker.name()),
        fields: Vec::new(),
    })?;
    let switch = Switch::new();
    asker.asks_begin();
    asker.link_begin(ticket, target, Some(switch.clone()));
    let done = Completer::new(asker, owner, ticket);
    // SAFETY: the module promises the arguments are valid for this call.
    let Some(args) = (unsafe { args.as_ref() }) else {
        done.answer(failure(FAILED, "args", "a module asked with no arguments"));
        return Ok(Started::Later(ticket));
    };
    match asker.registry.doors.get() {
        Some(doors) => doors.start(asker.name(), name, args, &switch, done),
        None => done.answer(failure(FAILED, "unavailable", "the engine services are not ready yet")),
    }
    Ok(Started::Later(ticket))
}
