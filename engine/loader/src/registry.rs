//! The services of the opened modules, and what each one is called. Decided once,
//! when the modules open; a call only reads it.

use std::sync::{Mutex, OnceLock, PoisonError};

use v2_abi::{Module, NOT_FOUND};

use crate::host::Core;
use crate::waiter::SendPtr;

/// One module of the set, with its instance once it is open.
pub(crate) struct Provider {
    pub name: String,
    pub module: &'static Module,
    pub services: Vec<String>,
    pub instance: OnceLock<SendPtr>,
    /// The `Core` of the instance: its tickets and its host table.
    pub core: OnceLock<SendPtr>,
}

/// One service of one provider. A target number is the place in `Registry::targets`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Target {
    pub provider: usize,
    /// The place of the service in the table of the provider.
    pub service: u32,
    pub name: String,
}

/// `kind` of an entry: the entry name and the module that gives it.
pub type Kinds = Vec<(String, String)>;

pub(crate) struct Registry {
    pub providers: Vec<Provider>,
    pub targets: Vec<Target>,
    kinds: Kinds,
    /// Problems found while a module asked for a service. Read after each open.
    errors: Mutex<Vec<String>>,
}

impl Registry {
    pub(crate) fn new(providers: Vec<Provider>, kinds: Kinds) -> Self {
        let targets = providers
            .iter()
            .enumerate()
            .flat_map(|(provider, one)| {
                one.services
                    .iter()
                    .enumerate()
                    .map(move |(service, name)| Target {
                        provider,
                        service: service as u32,
                        name: name.clone(),
                    })
            })
            .collect();
        Self {
            providers,
            targets,
            kinds,
            errors: Mutex::new(Vec::new()),
        }
    }

    /// The target of `service`, from the modules that are open. An entry picks by
    /// its kind. Two candidates without an entry is an error, kept for the open.
    /// Returns `NOT_FOUND` when no open module gives the service.
    pub(crate) fn find(&self, service: &str, entry: &str) -> u32 {
        if !entry.is_empty() {
            let kind = self
                .kinds
                .iter()
                .find(|(name, _)| name == entry)
                .map(|(_, module)| module);
            let Some(kind) = kind else {
                return self.fail(format!("the entry {entry} has no kind in vector.toml"));
            };
            let found = self.targets.iter().position(|target| {
                target.name == service
                    && self.providers[target.provider].name == *kind
                    && self.open(target.provider)
            });
            return match found {
                Some(at) => at as u32,
                None => self.fail(format!(
                    "the entry {entry} has kind {kind}, but {kind} does not give {service}"
                )),
            };
        }
        let mut candidates = self
            .targets
            .iter()
            .enumerate()
            .filter(|(_, target)| target.name == service && self.open(target.provider));
        match (candidates.next(), candidates.next()) {
            (None, _) => NOT_FOUND,
            (Some((at, _)), None) => at as u32,
            (Some((_, first)), Some((_, second))) => {
                let modules = [first.provider, second.provider]
                    .map(|provider| self.providers[provider].name.clone());
                self.fail(format!(
                    "the service {service} is given by {} and {}. Name one with an entry.",
                    modules[0], modules[1]
                ))
            }
        }
    }

    fn open(&self, provider: usize) -> bool {
        self.providers[provider].instance.get().is_some()
    }

    fn fail(&self, message: String) -> u32 {
        self.errors
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(message);
        NOT_FOUND
    }

    /// The first problem found since the last call, if any.
    pub(crate) fn take_error(&self) -> Option<String> {
        let mut errors = self.errors.lock().unwrap_or_else(PoisonError::into_inner);
        if errors.is_empty() {
            return None;
        }
        Some(errors.remove(0))
    }

    /// Records an open instance, so later modules can find its services.
    pub(crate) fn opened(&self, provider: usize, instance: *mut std::ffi::c_void, core: &Core) {
        let one = &self.providers[provider];
        let _ = one.instance.set(SendPtr(instance));
        let _ = one
            .core
            .set(SendPtr(std::ptr::from_ref(core).cast_mut().cast()));
    }
}
