//! One opened module: its instance, and the calls that open, start, close and
//! free it. Calls into a module never hold a lock.

use std::ffi::c_void;
use std::ptr;
use std::sync::Arc;
use std::time::Duration;

use v2_abi::{Answer, Cell, Module, NOW, level};

use crate::answer::{CallError, Kind, into_result};
use crate::error::LoadError;
use crate::flows;
use crate::host::{Core, Owner};
use crate::library::Loaded;
use crate::set::CLOSE_LIMIT;
use crate::waiter::{Completion, Pending, SendPtr, Waiter};

/// How long a module has to answer `open`. Opening may connect to a database, but
/// not for ever.
const OPEN_LIMIT: Duration = Duration::from_secs(30);

/// What a start gave back: the answer now, or the ticket that answers later.
pub(crate) enum Started {
    /// The answer, and the pending slot that was taken back with it.
    Now(Answer, Option<Pending>),
    Later(u64),
}

/// Starts one service of an open instance. `pending` is what the ticket waits for.
///
/// # Errors
/// The instance has no room for one more call.
pub(crate) fn start_on(
    core: &Core,
    module: &Module,
    instance: *mut c_void,
    service: u32,
    args: &Cell<'_>,
    pending: Pending,
) -> Result<Started, CallError> {
    let Some(ticket) = core.insert(pending) else {
        return Err(CallError {
            kind: Kind::Failed,
            code: "busy".into(),
            message: format!("{} has too many calls running. Raise the limit.", core.name()),
            fields: Vec::new(),
        });
    };
    let mut out = Answer::EMPTY;
    // SAFETY: the instance is open; `args` is valid for the call; `out` is written
    // only when the answer is NOW.
    let status = unsafe { (module.start)(instance, service, ptr::from_ref(args), ticket, &raw mut out) };
    if status == NOW {
        // The module answered now, so the ticket never gets an answer of its own.
        let pending = core.remove(ticket);
        return Ok(Started::Now(out, pending));
    }
    Ok(Started::Later(ticket))
}

pub(crate) struct Instance {
    module: &'static Module,
    ptr: *mut c_void,
    pub(crate) core: Arc<Core>,
}

impl Instance {
    /// Opens the module with its settings. Waits up to 30 s for the answer of `open`.
    ///
    /// # Errors
    /// The module refuses, fails, returns no instance, or does not answer in time.
    /// An instance that cannot be freed safely is leaked and named in the log.
    pub(crate) fn open(loaded: &Loaded, core: Arc<Core>, settings: &Cell<'_>) -> Result<Self, LoadError> {
        let name = &loaded.manifest.name;
        match loaded.module {
            Some(module) => Self::open_table(name, module, core, settings),
            None => Err(LoadError::Refused {
                name: name.clone(),
                message: "has no library, so it cannot be opened".into(),
            }),
        }
    }

    /// [`Instance::open`] with the table of the module.
    pub(crate) fn open_table(
        name: &str,
        module: &'static Module,
        core: Arc<Core>,
        settings: &Cell<'_>,
    ) -> Result<Self, LoadError> {
        let refuse = |message: String| LoadError::Refused {
            name: name.into(),
            message,
        };
        let completion = Completion::new();
        let ticket = core
            .insert(Pending::Waiting(Waiter::Completion(completion.clone())))
            .ok_or_else(|| refuse("too many calls running at the start".into()))?;
        let mut out = Answer::EMPTY;
        // SAFETY: the table of the instance is alive until it is freed; the settings
        // cell is valid for the call; `out` is written when the instance is null.
        let instance = unsafe { (module.open)(core.host(), ptr::from_ref(settings), ticket, &raw mut out) };
        if instance.is_null() {
            drop(core.remove(ticket));
            return Err(match into_result(out) {
                Err(error) => refuse(error.message),
                Ok(_) => refuse("open returned no instance".into()),
            });
        }
        // Set at once, so asks made while `open` runs are answered.
        core.set_owner(Owner {
            instance: SendPtr(instance),
            done: module.done,
        });
        let Some(answer) = completion.wait(Some(OPEN_LIMIT)) else {
            core.log(
                level::ERROR,
                "did not answer open within 30 s. It is named here, and not freed.",
            );
            core.registry.set_stuck();
            std::mem::forget(core);
            return Err(refuse("did not answer open within 30 s".into()));
        };
        match into_result(answer) {
            Ok(answer) => {
                drop(answer);
                Ok(Self {
                    module,
                    ptr: instance,
                    core,
                })
            }
            Err(error) => {
                // After a failed answer only `free` may follow, and only once its asks ended.
                let quiet = core.freeing(CLOSE_LIMIT);
                flows::end_module(&core.registry, core.index());
                if quiet && core.asks_drained(CLOSE_LIMIT) {
                    // SAFETY: the instance came from `open` and is freed once, here.
                    unsafe { (module.free)(instance) };
                } else {
                    core.log(level::ERROR, "has asks that did not end; not freed.");
                    core.registry.set_stuck();
                    std::mem::forget(core);
                }
                Err(refuse(error.message))
            }
        }
    }

    pub(crate) fn pointer(&self) -> *mut c_void {
        self.ptr
    }

    /// Tells the module that the stop of the app has begun.
    pub(crate) fn stopping(&self) {
        // SAFETY: the instance is open and not yet freed.
        unsafe { (self.module.stopping)(self.ptr) };
    }

    /// Asks the module to say when its own work has ended. The answer comes to
    /// `completion`. Gives the ticket.
    pub(crate) fn ask_stopped(&self, completion: Arc<Completion>) -> u64 {
        // Over the limit of calls if need be: a busy module must stop too.
        let ticket = self.core.insert_over(Pending::Waiting(Waiter::Completion(completion)));
        // SAFETY: the instance is open and not yet freed.
        unsafe { (self.module.stopped)(self.ptr, ticket) };
        ticket
    }

    /// Closes the module, waits up to `CLOSE_LIMIT` for its answer, then waits for
    /// its asks to end, then frees it. One that does not end in time is left in
    /// memory on purpose, and the log names it. So is every module closed after it:
    /// they are the ones it may still call.
    pub(crate) fn close_and_free(self) {
        let completion = Completion::new();
        // Over the limit of calls if need be: a busy module must close too.
        let ticket = self
            .core
            .insert_over(Pending::Waiting(Waiter::Completion(completion.clone())));
        // SAFETY: the instance is open and not yet freed.
        unsafe { (self.module.close)(self.ptr, ticket) };
        match completion.wait(Some(CLOSE_LIMIT)) {
            Some(answer) => {
                if let Err(error) = into_result(answer) {
                    self.core.log(level::WARN, &format!("closed with {error}"));
                }
            }
            None => {
                self.core.log(
                    level::ERROR,
                    &format!(
                        "did not answer close within {CLOSE_LIMIT:?}. It is named here and not freed; \
                         the program ends with it still loaded."
                    ),
                );
                self.leave();
                return;
            }
        }
        // Nothing new is asked from here on, also by a thread of the module.
        let quiet = self.core.freeing(CLOSE_LIMIT);
        // Its flows end, those it reads and those it gives. An ask that waits for
        // an item gets its answer by this, so it does not hold up the free.
        flows::end_module(&self.core.registry, self.core.index());
        if !quiet || !self.core.asks_drained(CLOSE_LIMIT) {
            self.core.log(level::ERROR, "has asks that did not end within the limit; not freed.");
            self.leave();
            return;
        }
        if self.core.registry.is_stuck() {
            // A module that did not end may call this one at any time. It is closed,
            // so it refuses the call, but its memory has to stay.
            std::mem::forget(self);
            return;
        }
        // SAFETY: the close was answered and no ask of this instance is open. The
        // module makes no more host calls; at most `free` closes a flow that the
        // instance kept, and the core is alive until after it. The modules that use
        // this one were closed before it and all of them are freed, so none calls it.
        unsafe { (self.module.free)(self.ptr) };
        if !self.core.gone(CLOSE_LIMIT) {
            self.leave();
            return;
        }
        drop(self);
    }

    /// Leaves the instance and its core in memory.
    fn leave(self) {
        self.core.registry.set_stuck();
        std::mem::forget(self);
    }
}
