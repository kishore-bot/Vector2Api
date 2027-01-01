//! The safe layer for writing a module of Vector2API 2.0. A module author writes
//! no `unsafe` code.
//!
//! A module is a type that implements [`Module`]: its settings, its instance, its
//! services and how it opens. Then one line exports it:
//!
//! ```ignore
//! v2_sdk::export_module!(Csv);
//! ```
//!
//! Sync services answer at once, with a [`Reply`] or an [`Error`]. Async services
//! (feature `async`) get a [`Call`], run on one own thread per instance, and may
//! ask other modules with `call.host().ask(...)`. Every call from the engine runs
//! inside `catch_unwind`: a panic becomes an error answer.
//!
//! A service that gives many items is a [`Service::flow`]: its work sends them
//! into an [`Out`]. A module reads the flow of another one with a [`Reader`],
//! and asks it for one value with an [`Ask`]; both come from [`Host::uses`], in
//! the order of `uses` in module.toml.

mod answer;
mod arena;
mod args;
mod entry;
mod error;
mod guard;
mod host;
mod instance;
mod module;
mod near_names;
pub mod tool_route;
mod reply;
pub mod settings;
mod table;
pub mod test;
mod value;

#[cfg(test)]
mod tests;

#[cfg(feature = "async")]
mod ask;
#[cfg(feature = "async")]
mod call;
#[cfg(feature = "async")]
mod flow;
#[cfg(feature = "async")]
mod local;
#[cfg(feature = "async")]
mod pause;
#[cfg(feature = "async")]
mod stop;
#[cfg(feature = "async")]
mod uses;
#[cfg(feature = "async")]
mod worker;

pub use args::Args;
pub use error::Error;
pub use host::{Host, Level};
pub use module::{Module, NoSettings, Remote, Service, Settings};
pub use reply::Reply;
pub use table::table;
pub use value::Val;

#[cfg(feature = "async")]
pub use ask::AsyncHost;
#[cfg(feature = "async")]
pub use call::{Call, Work};
#[cfg(feature = "async")]
pub use flow::{Block, Feed, Flow, Out, Reader, Shaped, Step};
#[cfg(feature = "async")]
pub use uses::{Ask, Uses};
#[cfg(feature = "async")]
pub use stop::hold;
#[cfg(feature = "async")]
pub use worker::Hold;

/// For the modules of this repository that run jobs.
#[cfg(feature = "async")]
#[doc(hidden)]
pub use pause::Growing;

/// The contract types, for the rare module that must break the rules on purpose.
#[doc(hidden)]
pub use v2_abi as abi;
