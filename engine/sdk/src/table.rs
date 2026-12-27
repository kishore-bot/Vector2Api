//! Builds the static table of a module from its trait items. The macro
//! `export_module!` calls this once and keeps the result.

use v2_abi::{self as abi, Head, Text};

use crate::entry;
use crate::module::Module;

/// The table of module `M`. Its service names are leaked: they live as long as the
/// program, which is the rule for a loaded library.
#[must_use]
pub fn table<M: Module>() -> abi::Module {
    let names: Vec<abi::Service> = M::SERVICES
        .iter()
        .map(|service| abi::Service { name: Text::new(service.name()), kind: service.kind() })
        .collect();
    let names: &'static [abi::Service] = Box::leak(names.into_boxed_slice());
    abi::Module {
        head: Head::of::<abi::Module>(),
        name: Text::new(M::NAME),
        release: Text::new(M::RELEASE),
        services: names.as_ptr(),
        services_len: names.len(),
        check: entry::check::<M>,
        open: entry::open::<M>,
        start: entry::start::<M>,
        cancel: entry::cancel::<M>,
        done: entry::done::<M>,
        stopping: entry::stopping::<M>,
        stopped: entry::stopped::<M>,
        close: entry::close::<M>,
        free: entry::free::<M>,
    }
}

/// Exports the module: the symbol `v2_module` that the engine looks for.
///
/// ```ignore
/// v2_sdk::export_module!(Csv);
/// ```
#[macro_export]
macro_rules! export_module {
    ($module:ty) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn v2_module() -> *const $crate::abi::Module {
            static TABLE: ::std::sync::OnceLock<$crate::abi::Module> = ::std::sync::OnceLock::new();
            ::std::ptr::from_ref(TABLE.get_or_init(|| $crate::table::<$module>()))
        }
    };
}
