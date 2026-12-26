//! The application: its routes, and the order in which a request is checked and
//! run. It does no I/O and knows nothing about the network, so any transport can
//! drive it.

mod app;
pub mod idempotency;
pub mod native;

pub use app::{
    App, BodyRule, BuildError, Call, Head, IDEMPOTENCY_KEY, Keyed, MAX_KEY, RawRequest, Reply,
    Route, Service,
};
