//! The modules of one worker, opened in the order of their needs, and closed in
//! reverse. The app calls services through here.

use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use v2_abi::{Answer, Cell, FAILED, NOT_FOUND};

use crate::answer::{CallError, Kind, failure, into_result};
use crate::call::Cancel;
use crate::doors::Doors;
use bytes::Bytes;
use std::future::Future;
use crate::call::Call;
use crate::error::LoadError;
use crate::host::{Core, Owner};
use crate::instance::{Instance, Started, start_on};
use crate::library::{Loaded, load};
use crate::order::open_order;
use crate::registry::{Kinds, Provider, Registry, Target};
use crate::settings::Section;
use crate::waiter::{Completion, Pending, SendPtr, Waiter};

/// How long a module has to answer `close`, and how long its asks may take to end.
pub const CLOSE_LIMIT: Duration = Duration::from_secs(5);

/// Loads the named modules from `root`, in the order of `names`.
///
/// # Errors
/// A module is not installed, or its folder, library or table is wrong.
pub fn load_all(root: &Path, names: &[String]) -> Result<Vec<Loaded>, LoadError> {
    names.iter().map(|name| load(root, name)).collect()
}

/// The open modules of one worker.
pub struct Set {
    pub(crate) registry: Arc<Registry>,
    /// In the order they were opened.
    opened: Vec<Instance>,
}

/// The place of a service, its module, the instance and its `Core`.
pub(crate) fn route(
    registry: &Registry,
    target: u32,
) -> Option<(&Provider, &Core, *mut std::ffi::c_void, &Target)> {
    let target = registry.targets.get(target as usize)?;
    let provider = &registry.providers[target.provider];
    let instance = provider.instance.get()?.0;
    let core = provider.core.get()?.0;
    // SAFETY: the core lives until the set closes, and a set is only used while open.
    let core = unsafe { &*core.cast::<Core>() };
    Some((provider, core, instance, target))
}

fn unknown(service: u32) -> CallError {
    CallError {
        kind: Kind::Failed,
        code: "unknown".into(),
        message: format!("no open module gives the service number {service}"),
    }
}

/// Starts a service for another module. Its answer goes to `owner`, with `ticket`.
///
/// # Errors
/// The target is not open, or it is busy.
pub(crate) fn route_forward(
    registry: &Registry,
    target: u32,
    owner: Owner,
    ticket: u64,
    args: *const Cell<'_>,
    asker: &Core,
) -> Result<Started, CallError> {
    let Some((provider, core, instance, target)) = route(registry, target) else {
        return Err(unknown(NOT_FOUND));
    };
    // SAFETY: the asker promises the arguments are valid for this call.
    let args = unsafe { args.as_ref() }.ok_or_else(|| CallError {
        kind: Kind::Failed,
        code: "args".into(),
        message: "a module asked with no arguments".into(),
    })?;
    let pending = Pending::Forward {
        to: owner.instance,
        done: owner.done,
        ticket,
        asker: SendPtr(std::ptr::from_ref(asker).cast_mut().cast()),
    };
    start_on(
        core,
        provider.module,
        instance,
        target.service,
        args,
        pending,
    )
}

impl Set {
    /// Opens `modules` in the order of their needs. `sections` holds the settings
    /// of each module by name; a missing one counts as empty. `kinds` names the
    /// module of each entry. `calls` is the most calls one module runs at once.
    ///
    /// # Errors
    /// A need is not met, a circle, an ambiguous service, or a module refuses.
    /// The modules that were open are closed again.
    pub fn open(
        modules: &[Loaded],
        sections: &[(String, Section)],
        kinds: Kinds,
        calls: usize,
    ) -> Result<Self, LoadError> {
        let order = open_order(modules)?;
        // Only modules with a library have a provider; a module without one has no services.
        let providers = modules
            .iter()
            .filter_map(|one| {
                one.module.map(|module| Provider {
                    name: one.manifest.name.clone(),
                    module,
                    services: one.services.clone(),
                    private: one.manifest.private.clone(),
                    instance: OnceLock::new(),
                    core: OnceLock::new(),
                })
            })
            .collect();
        let registry = Arc::new(Registry::new(providers, kinds));
        let mut set = Self {
            registry: registry.clone(),
            opened: Vec::new(),
        };
        let empty = Section::empty();
        for index in order {
            let loaded = &modules[index];
            // The provider of this module: the libraries before it, in the same order.
            let provider = modules[..index].iter().filter(|one| one.module.is_some()).count();
            let name = &loaded.manifest.name;
            let section = sections
                .iter()
                .find(|(section, _)| section == name)
                .map_or(&empty, |(_, section)| section);
            let core = Core::new(name, registry.clone(), calls);
            let opened = section.with(|cell| Instance::open(loaded, core.clone(), cell));
            let instance = match opened {
                Ok(Ok(instance)) => instance,
                Ok(Err(error)) => {
                    set.close();
                    return Err(error);
                }
                Err(_) => {
                    set.close();
                    return Err(LoadError::Refused {
                        name: name.clone(),
                        message: "the settings are too large for one call".into(),
                    });
                }
            };
            registry.opened(provider, instance.pointer(), &instance.core);
            set.opened.push(instance);
            if let Some(message) = registry.take_error() {
                set.close();
                return Err(LoadError::Refused {
                    name: name.clone(),
                    message,
                });
            }
        }
        Ok(set)
    }

    /// Whether the app may not call this service by name (`private`). Other modules
    /// may still use it.
    #[must_use]
    pub fn is_private(&self, target: u32) -> bool {
        self.registry
            .targets
            .get(target as usize)
            .is_some_and(|target| target.private)
    }

    /// Binds the engine's own services (`engine.routes/1`, `engine.call/1`). Until
    /// then a module that asks for them gets a failure. Bind once, when the app is ready.
    pub fn bind_doors(&self, doors: Arc<dyn Doors>) {
        let _ = self.registry.doors.set(doors);
    }

    /// The number of a service, for `call`. Ask once and keep it.
    ///
    /// # Errors
    /// No open module gives the service, or an entry names a wrong one.
    pub fn target(&self, service: &str, entry: &str) -> Result<u32, LoadError> {
        let found = self.registry.find(service, entry);
        if let Some(message) = self.registry.take_error() {
            return Err(LoadError::Refused {
                name: "the app".into(),
                message,
            });
        }
        if found == NOT_FOUND {
            return Err(LoadError::Needs {
                name: "the app".into(),
                need: service.into(),
            });
        }
        Ok(found)
    }

    /// Calls a service. The future gives the answer; dropping it cancels the call.
    /// The future keeps the set alive, so it can be sent to another task.
    pub fn call(self: &Arc<Self>, target: u32, args: &Cell<'_>) -> Call {
        let Some((provider, core, instance, service)) = route(&self.registry, target) else {
            return Call::now(failure(FAILED, "unknown", "no open module gives this service"));
        };
        let completion = Completion::new();
        let pending = Pending::Waiting(Waiter::Completion(completion.clone()));
        match start_on(core, provider.module, instance, service.service, args, pending) {
            Ok(Started::Now(answer, _)) => Call::now(answer),
            Ok(Started::Later(ticket)) => Call::later(self.clone(), target, ticket, completion),
            Err(error) => Call::now(failure(FAILED, &error.code, &error.message)),
        }
    }

    /// Calls a service and gives its bytes, without a copy. An answer that is not
    /// bytes is an error. The future does not borrow the arguments.
    pub fn call_bytes(self: &Arc<Self>, target: u32, args: &Cell<'_>) -> impl Future<Output = Result<Bytes, CallError>> + Send + 'static + use<> {
        let call = self.call(target, args);
        async move { bytes_of(call.await?) }
    }

    /// Calls a service that answers at once. A later answer is an error, and it is
    /// dropped.
    ///
    /// # Errors
    /// The module answers later, or the call fails.
    pub fn call_now(&self, target: u32, args: &Cell<'_>) -> Result<Answer, CallError> {
        let Some((provider, core, instance, service)) = route(&self.registry, target) else {
            return Err(unknown(target));
        };
        match start_on(
            core,
            provider.module,
            instance,
            service.service,
            args,
            Pending::Abandoned,
        )? {
            Started::Now(answer, _) => into_result(answer),
            Started::Later(ticket) => {
                // SAFETY: the instance is open while the set lives.
                unsafe { (provider.module.cancel)(instance, ticket) };
                Err(CallError {
                    kind: Kind::Failed,
                    code: "later".into(),
                    message: format!("{} answers later. Use module_ask.", provider.name),
                })
            }
        }
    }

    /// Calls a service and hands the answer to `callback`, now or later. When the
    /// call cannot start, `callback` is not called and the error is returned.
    ///
    /// # Errors
    /// The call cannot start.
    pub fn call_with(
        &self,
        target: u32,
        args: &Cell<'_>,
        callback: Box<dyn FnOnce(Answer) + Send>,
    ) -> Result<(), CallError> {
        self.start_with(target, args, callback).map(drop)
    }

    /// Like [`Set::call_with`], and gives a [`Cancel`] when the answer comes later.
    /// None when the callback has already been called.
    ///
    /// # Errors
    /// The call cannot start.
    pub fn call_with_cancel(
        self: &Arc<Self>,
        target: u32,
        args: &Cell<'_>,
        callback: Box<dyn FnOnce(Answer) + Send>,
    ) -> Result<Option<Cancel>, CallError> {
        let ticket = self.start_with(target, args, callback)?;
        Ok(ticket.map(|ticket| Cancel::new(Arc::downgrade(self), target, ticket)))
    }

    /// Starts the call. Returns the ticket when the answer comes later.
    fn start_with(
        &self,
        target: u32,
        args: &Cell<'_>,
        callback: Box<dyn FnOnce(Answer) + Send>,
    ) -> Result<Option<u64>, CallError> {
        let Some((provider, core, instance, service)) = route(&self.registry, target) else {
            return Err(unknown(target));
        };
        let pending = Pending::Waiting(Waiter::Callback(callback));
        match start_on(
            core,
            provider.module,
            instance,
            service.service,
            args,
            pending,
        )? {
            Started::Now(answer, Some(Pending::Waiting(waiter))) => {
                waiter.deliver(answer);
                Ok(None)
            }
            Started::Now(answer, _) => {
                drop(answer);
                Ok(None)
            }
            Started::Later(ticket) => Ok(Some(ticket)),
        }
    }

    /// Closes the modules in reverse order of their opening, then frees them. A
    /// module that does not answer in time is named in the log and is not freed.
    pub fn close(&mut self) {
        while let Some(instance) = self.opened.pop() {
            // A module that is not freed is named in the log by `close_and_free`.
            let _ = instance.close_and_free();
        }
    }
}

// SAFETY: the instances are only used through the contract, which allows calls from
// any thread, and a set is closed by one owner. The raw pointers are never freed
// while the set lives.
unsafe impl Send for Set {}
// SAFETY: as above; calls take the set by shared reference from any thread.
unsafe impl Sync for Set {}

/// The bytes of an answer that holds bytes. The bytes stay where the module put them.
fn bytes_of(answer: Answer) -> Result<Bytes, CallError> {
    if answer.shape == v2_abi::shape::BYTES {
        Ok(Bytes::from_owner(answer))
    } else {
        Err(CallError {
            kind: Kind::Failed,
            code: "shape".into(),
            message: "the service answered a value, not bytes".into(),
        })
    }
}

impl Drop for Set {
    fn drop(&mut self) {
        self.close();
    }
}
