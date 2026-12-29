//! What a module that holds rows of a person gives to the module `userdata`:
//!
//! - `NAME.person_export/1` `[tenant, user, after or NULL]` ->
//!   `[[[table, kept, [row as JSON, ..]], ..], next or NULL]`
//! - `NAME.person_erase/1` `[tenant, user, after or NULL]` ->
//!   `[[[table, count], ..], next or NULL]`
//!
//! `kept` is "" for rows that an erase removes, else why they stay. A call does
//! one block. Both services are private: only another module may ask.
//!
//! A module describes its tables as [`Source`]s and lets [`export`] and
//! [`erase`] do the rest.

mod source;
mod wire;

pub use source::{Other, Shown, Source, erase, export};
pub use wire::{Ask, Part, Removed, erase_reply, export_reply, read_args, read_export, read_erase};

/// The user column holds the user id itself.
#[must_use]
pub fn same(user: &str) -> String {
    user.to_owned()
}

/// The two services of a module whose rows one [`Store`](v2_db_use::Store)
/// reaches. `store` gives it from the instance, or None when the module keeps no
/// tables in this app.
#[macro_export]
macro_rules! person_services {
    ($instance:ty, $store:expr, $sources:expr) => {
        pub(crate) fn export(call: ::v2_sdk::Call<$instance>) -> ::v2_sdk::Work {
            let core = call.instance().clone();
            let asked = call.args().and_then(|args| $crate::read_args(&args));
            ::std::boxed::Box::pin(async move {
                let ask = asked?;
                let store: ::std::option::Option<&::v2_db_use::Store> = ($store)(&core);
                let (parts, next) = match store {
                    Some(store) => $crate::export(store, $sources, &ask).await?,
                    None => (::std::vec::Vec::new(), None),
                };
                Ok($crate::export_reply(parts, next))
            })
        }

        pub(crate) fn erase(call: ::v2_sdk::Call<$instance>) -> ::v2_sdk::Work {
            let core = call.instance().clone();
            let asked = call.args().and_then(|args| $crate::read_args(&args));
            ::std::boxed::Box::pin(async move {
                let ask = asked?;
                let store: ::std::option::Option<&::v2_db_use::Store> = ($store)(&core);
                let (removed, next) = match store {
                    Some(store) => $crate::erase(store, $sources, &ask).await?,
                    None => (::std::vec::Vec::new(), None),
                };
                Ok($crate::erase_reply(removed, next))
            })
        }
    };
}
