//! The services of the opened modules, and what each one is called. Decided once,
//! when the modules open; a call only reads it.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use v2_abi::{Module, NOT_FOUND};

use crate::doors::Doors;
use crate::flows::Flows;
use crate::host::Core;
use crate::waiter::SendPtr;

/// One module of the set, with its instance once it is open.
pub(crate) struct Provider {
    pub name: String,
    pub module: &'static Module,
    pub services: Vec<String>,
    /// Services that the app may not call by name (`private` in module.toml).
    pub private: Vec<String>,
    /// Which of the services give a flow.
    pub flows: Vec<bool>,
    pub instance: OnceLock<SendPtr>,
    /// The `Core` of the instance: its tickets and its host table.
    pub core: OnceLock<SendPtr>,
}

/// Added to the number of a flow service. So one compare tells it from a service
/// that gives one value, and a call of it as such finds nothing.
pub(crate) const FLOW_BASE: u32 = 1 << 30;

/// One service of one provider. Its number is the place in `Registry::targets`,
/// plus [`FLOW_BASE`] for a flow service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Target {
    pub provider: usize,
    /// The place of the service in the table of the provider.
    pub service: u32,
    pub name: String,
    /// Other modules may use it; the app may not call it by name.
    pub private: bool,
    /// It gives a flow.
    pub flow: bool,
}

/// One section that names a kind: `[db.logs] kind = "postgres"` is entry `logs`,
/// module `postgres`, section `db.logs`. A section without an entry name has `""`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KindEntry {
    pub entry: String,
    pub module: String,
    pub section: String,
}

/// Every section that names a kind. Two sections may share an entry name.
pub type Kinds = Vec<KindEntry>;

pub(crate) struct Registry {
    pub providers: Vec<Provider>,
    pub targets: Vec<Target>,
    /// The flows that are open.
    pub flows: Flows,
    kinds: Kinds,
    /// The engine's own services. Bound once the app is ready; until then they fail.
    pub(crate) doors: OnceLock<Arc<dyn Doors>>,
    /// Problems found while a module asked for a service. Read after each open.
    errors: Mutex<Vec<String>>,
    /// A module of this set could not be freed, so it may still call the others.
    stuck: AtomicBool,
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
                        private: one.private.contains(name),
                        flow: one.flows.get(service).copied().unwrap_or(false),
                    })
            })
            .collect();
        Self {
            flows: Flows::new(providers.len()),
            providers,
            targets,
            kinds,
            doors: OnceLock::new(),
            errors: Mutex::new(Vec::new()),
            stuck: AtomicBool::new(false),
        }
    }

    /// A module is left in memory because it did not end in time. It may still call
    /// the modules it uses, so from now on none of them is freed either.
    pub(crate) fn set_stuck(&self) {
        self.stuck.store(true, Relaxed);
    }

    pub(crate) fn is_stuck(&self) -> bool {
        self.stuck.load(Relaxed)
    }

    /// The service of a number, of either kind.
    pub(crate) fn target(&self, number: u32) -> Option<&Target> {
        self.targets.get((number & !FLOW_BASE) as usize)
    }

    /// The number of the service at `at` of the targets.
    pub(crate) fn number_of(&self, at: usize) -> u32 {
        let flow = self.targets.get(at).is_some_and(|target| target.flow);
        at as u32 | if flow { FLOW_BASE } else { 0 }
    }

    /// The number of `service`, from the modules that are open, or `NOT_FOUND`. A
    /// choice that cannot be made is kept for the open.
    pub(crate) fn find(&self, service: &str, entry: &str) -> u32 {
        match self.pick(service, entry, |provider| self.open(provider)) {
            Ok(Some(at)) => self.number_of(at),
            Ok(None) => NOT_FOUND,
            Err(message) => self.fail(message),
        }
    }

    /// The target of `service`, among the providers that `among` allows. An entry picks by
    /// the kinds of its name: among the sections with that name, the one whose module
    /// gives the service. Without a name, a section that names a kind decides first;
    /// when none gives it, every module is a candidate. Two candidates is an
    /// error. `None` when none of them gives it.
    pub(crate) fn pick(
        &self,
        service: &str,
        entry: &str,
        among: impl Fn(usize) -> bool,
    ) -> Result<Option<usize>, String> {
        let named: Vec<&KindEntry> = self.kinds.iter().filter(|kind| kind.entry == entry).collect();
        if !named.is_empty() {
            let given: Vec<(&KindEntry, usize)> = named
                .iter()
                .filter_map(|kind| {
                    self.targets
                        .iter()
                        .position(|target| {
                            target.name == service
                                && self.providers[target.provider].name == kind.module
                                && among(target.provider)
                        })
                        .map(|at| (*kind, at))
                })
                .collect();
            match given.as_slice() {
                [(_, at)] => return Ok(Some(*at)),
                [(first, _), (second, _), ..] => {
                    return Err(format!(
                        "{service} is given by [{}] ({}) and [{}] ({}). Keep one of the sections, or give them different entry names.",
                        first.section, first.module, second.section, second.module
                    ));
                }
                [] if !entry.is_empty() => {
                    return Err(format!(
                        "{service} is not given by the module of {}. Set the kind of the entry to a module that gives it.",
                        describe(&named)
                    ));
                }
                [] => {}
            }
        } else if !entry.is_empty() {
            return Err(format!("the entry {entry} has no kind in vector.toml"));
        }
        let mut candidates = self
            .targets
            .iter()
            .enumerate()
            .filter(|(_, target)| target.name == service && among(target.provider));
        match (candidates.next(), candidates.next()) {
            (None, _) => Ok(None),
            (Some((at, _)), None) => Ok(Some(at)),
            (Some((_, first)), Some((_, second))) => {
                let modules = [first.provider, second.provider]
                    .map(|provider| self.providers[provider].name.clone());
                Err(format!(
                    "the service {service} is given by {} and {}. Name one with an entry.",
                    modules[0], modules[1]
                ))
            }
        }
    }

    fn open(&self, provider: usize) -> bool {
        self.providers[provider].instance.get().is_some()
    }

    /// The number of `service` of the open module `module`.
    pub(crate) fn of_module(&self, module: &str, service: &str) -> Option<u32> {
        let at = self.targets.iter().position(|target| {
            target.name == service
                && self.providers[target.provider].name == module
                && self.open(target.provider)
        })?;
        Some(self.number_of(at))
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

    /// What the module at `asker` may log about its ask. While it opens, the
    /// problem stays here: it stops the start.
    pub(crate) fn take_error_of(&self, asker: usize) -> Option<String> {
        self.open(asker).then(|| self.take_error()).flatten()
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

/// The sections of some kinds, for a message: `[db] (postgres), [db.x] (mysql)`.
fn describe(kinds: &[&KindEntry]) -> String {
    kinds
        .iter()
        .map(|kind| format!("[{}] ({})", kind.section, kind.module))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::OnceLock;

    use v2_abi::{Answer, Cell, Done, Head, Module, NOT_FOUND, Text};

    use super::{KindEntry, Provider, Registry};
    use crate::waiter::SendPtr;

    // Stand-ins for the table. They are never called: these tests only look up names.
    unsafe extern "C" fn check(_: *const Cell<'_>, _: *mut Answer) {}
    unsafe extern "C" fn open(_: *const v2_abi::Host, _: *const Cell<'_>, _: u64, _: *mut Answer) -> *mut c_void {
        ptr::null_mut()
    }
    unsafe extern "C" fn start(_: *mut c_void, _: u32, _: *const Cell<'_>, _: u64, _: *mut Answer) -> u32 {
        0
    }
    unsafe extern "C" fn cancel(_: *mut c_void, _: u64) {}
    unsafe extern "C" fn stopping(_: *mut c_void) {}
    unsafe extern "C" fn done(_: *mut c_void, _: *mut Done, _: usize) {}
    unsafe extern "C" fn close(_: *mut c_void, _: u64) {}
    unsafe extern "C" fn free(_: *mut c_void) {}

    fn table(name: &'static str) -> &'static Module {
        Box::leak(Box::new(Module {
            head: Head::of::<Module>(),
            name: Text::new(name),
            release: Text::new("0"),
            services: ptr::null(),
            services_len: 0,
            check,
            open,
            start,
            cancel,
            done,
            stopping,
            stopped: close,
            close,
            free,
        }))
    }

    /// An open module that gives `services`.
    fn open_with(name: &str, services: &[&str]) -> Provider {
        let provider = Provider {
            name: name.into(),
            module: table("unused"),
            services: services.iter().map(|s| (*s).to_owned()).collect(),
            private: Vec::new(),
            flows: Vec::new(),
            instance: OnceLock::new(),
            core: OnceLock::new(),
        };
        let _ = provider.instance.set(SendPtr(ptr::null_mut()));
        provider
    }

    fn kind(entry: &str, module: &str, section: &str) -> KindEntry {
        KindEntry {
            entry: entry.into(),
            module: module.into(),
            section: section.into(),
        }
    }

    #[test]
    fn two_sections_with_one_entry_name_each_take_the_module_that_gives_the_service() {
        // Targets: 0 db.load (postgres), 1 storage.put (local), 2 storage.put (s3).
        let registry = Registry::new(
            vec![
                open_with("postgres", &["db.load/1"]),
                open_with("local", &["storage.put/1"]),
                open_with("s3", &["storage.put/1"]),
            ],
            vec![
                kind("logs", "postgres", "db.logs"),
                kind("logs", "local", "storage.logs"),
            ],
        );
        assert_eq!(registry.find("db.load/1", "logs"), 0);
        // s3 gives it too, but it is no kind of `logs`, so only local is a candidate.
        assert_eq!(registry.find("storage.put/1", "logs"), 1);
        assert!(registry.take_error().is_none());
    }

    #[test]
    fn two_sections_that_both_give_the_service_are_named_in_the_error() {
        let registry = Registry::new(
            vec![open_with("local", &["storage.put/1"]), open_with("s3", &["storage.put/1"])],
            vec![
                kind("logs", "local", "db.logs"),
                kind("logs", "s3", "storage.logs"),
            ],
        );
        assert_eq!(registry.find("storage.put/1", "logs"), NOT_FOUND);
        let message = registry.take_error().expect("an error");
        assert!(message.contains("[db.logs]") && message.contains("[storage.logs]"), "{message}");
    }

    #[test]
    fn a_problem_found_while_a_module_opens_stays_for_the_start() {
        // `asker` is the third module, which is not open yet.
        let mut asker = open_with("asker", &[]);
        asker.instance = OnceLock::new();
        let registry = Registry::new(
            vec![open_with("local", &["storage.put/1"]), open_with("s3", &["storage.put/1"]), asker],
            Vec::new(),
        );
        assert_eq!(registry.find("storage.put/1", ""), NOT_FOUND);
        assert_eq!(registry.take_error_of(2), None);
        assert!(registry.take_error().expect("still there").contains("is given by local and s3"));
        assert_eq!(registry.find("storage.put/1", ""), NOT_FOUND);
        assert!(registry.take_error_of(0).is_some(), "an open module logs it at once");
    }

    #[test]
    fn a_section_without_an_entry_name_decides_between_modules_that_give_one_service() {
        // Only [storage] names a kind, so local wins over s3 (target 1, not 2).
        let registry = Registry::new(
            vec![open_with("local", &["storage.put/1"]), open_with("s3", &["storage.put/1"])],
            vec![kind("", "local", "storage")],
        );
        assert_eq!(registry.find("storage.put/1", ""), 0);
        assert!(registry.take_error().is_none());
    }

    #[test]
    fn a_named_entry_that_no_module_of_its_kinds_gives_is_an_error_naming_them() {
        let registry = Registry::new(
            vec![open_with("local", &["storage.put/1"])],
            vec![kind("logs", "local", "storage.logs")],
        );
        assert_eq!(registry.find("db.load/1", "logs"), NOT_FOUND);
        let message = registry.take_error().expect("an error");
        assert!(message.contains("[storage.logs] (local)"), "{message}");
    }
}
