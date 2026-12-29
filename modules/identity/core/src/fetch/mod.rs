//! Loading the keys of a provider over HTTPS, and keeping them fresh.

mod discovery;
mod refresh;
mod url;

pub use discovery::{Metadata, Source};
pub use refresh::Refresher;
#[cfg(test)]
pub(crate) use refresh::Schedule;
pub use url::checked_url;
