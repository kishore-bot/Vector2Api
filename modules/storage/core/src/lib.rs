//! The rules of every store: paths, tenants, limits, links and the services of
//! `storage.*`. No provider is in here. A provider is one crate with one type
//! that implements [`Backend`], and one line:
//!
//! ```ignore
//! v2_storage::export_storage!(LocalModule, LocalBackend);
//! ```
//!
//! The services are the same in every module (`storage.put/1`, `storage.begin/1`,
//! ...). The engine picks the module by the `kind` of the entry, so one app can
//! keep its logs on local disk and its photos on S3.

pub mod asker;
pub mod backend;
pub mod buffer;
pub mod cloud;
pub mod error;
pub mod hex;
#[cfg(feature = "http")]
pub mod http;
pub mod io;
pub mod limits;
pub mod link;
pub mod mime;
pub mod owner;
pub mod path;
pub mod pending;
pub mod query;
pub mod range;
pub mod services;
pub mod services_stream;
pub mod settings;
pub mod settings_cloud;
pub mod share;
pub mod sign;
pub mod storage;
pub mod table;
pub mod time;
pub mod uri;

#[cfg(any(test, feature = "fake-server"))]
pub mod fake;

mod ops_files;
mod ops_streams;
mod ops_uploads;
#[cfg(test)]
mod tests;

/// The SDK, for a module that uses [`export_storage`].
pub use v2_sdk as sdk;

pub use asker::Asker;
pub use backend::{Backend, Fut, Reader, Stat, Upload};
pub use buffer::{Budget, Part, PartBuffer};
/// Bytes of file data, as uploads and readers pass them.
pub use bytes::Bytes;
pub use io::Jobs;
pub use path::Key;
pub use range::Range;
pub use settings::{Entries, Kind, Named, Settings};
pub use storage::Storage;

/// Exports a storage module: a struct named `$module` for the SDK, and the symbol
/// that the engine looks for. `$backend` is the type that implements [`Backend`].
#[macro_export]
macro_rules! export_storage {
    ($module:ident, $backend:ty) => {
        /// The module, as the SDK sees it.
        pub struct $module;

        impl $crate::sdk::Module for $module {
            type Settings = $crate::Entries;
            type Instance = $crate::Storage<$backend>;
            const NAME: &'static str = <$backend as $crate::Backend>::NAME;
            const RELEASE: &'static str = <$backend as $crate::Backend>::RELEASE;
            const SERVICES: &'static [$crate::sdk::Service<$crate::Storage<$backend>>] = &[
                $crate::sdk::Service::later("storage.put/1", $crate::services::put::<$backend>),
                $crate::sdk::Service::later("storage.get/1", $crate::services::get::<$backend>),
                $crate::sdk::Service::later("storage.size/1", $crate::services::size::<$backend>),
                $crate::sdk::Service::later("storage.delete/1", $crate::services::delete::<$backend>),
                $crate::sdk::Service::later("storage.stat/1", $crate::services::stat::<$backend>),
                $crate::sdk::Service::flow("storage.list/1", $crate::services_stream::list::<$backend>),
                $crate::sdk::Service::flow("storage.sizes/1", $crate::services_stream::sizes::<$backend>),
                $crate::sdk::Service::later("storage.used/1", $crate::services::used::<$backend>),
                $crate::sdk::Service::later("storage.link_stat/1", $crate::services::link_stat::<$backend>),
                $crate::sdk::Service::later("storage.link/1", $crate::services::link::<$backend>),
                $crate::sdk::Service::later("storage.begin/1", $crate::services_stream::begin::<$backend>),
                $crate::sdk::Service::later("storage.write/1", $crate::services_stream::write::<$backend>),
                $crate::sdk::Service::later("storage.end/1", $crate::services_stream::end::<$backend>),
                // Flows of BYTES: the file is opened as the flow is, and read as it is asked.
                $crate::sdk::Service::flow("storage.open/1", $crate::services_stream::open::<$backend>).buffer(4),
                $crate::sdk::Service::flow("storage.read_link/1", $crate::services_stream::read_link::<$backend>).buffer(4),
            ];

            fn check(settings: &Self::Settings) -> Result<(), $crate::sdk::Error> {
                $crate::backend::check_entries::<$backend>(settings)
            }

            fn open(
                settings: Self::Settings,
                host: &$crate::sdk::Host,
            ) -> Result<Self::Instance, $crate::sdk::Error> {
                let storage = $crate::Storage::<$backend>::new(settings)?;
                let host = *host;
                storage.warn_with(move |line| host.log($crate::sdk::Level::Warn, line));
                Ok(storage)
            }
        }

        $crate::sdk::export_module!($module);
    };
}
