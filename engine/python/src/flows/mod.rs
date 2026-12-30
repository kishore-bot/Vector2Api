//! `Send`, `Flow` and `@event`: typed events inside one process. The channels
//! are `v2-flow`; Python only awaits.
//!
//! - [`event`]: one event type and its channel for each tenant.
//! - [`mark`]: reads `@event` on a class.
//! - [`wiring`]: `Send[T]` and `Flow[T]` as types that the graph provides.
//! - [`scope`]: the tenant of a request, and what it holds until it commits.
//! - [`send`]: what `Send[T]` is in the app.
//! - [`read`]: what `Flow[T]` is in the app.
//! - [`reading`]: one reader of it.
//! - [`answer`]: a flow that goes to a client without Python.
//! - [`derived`]: `map`, `filter`, `debounce`, `merge`, `combine`, read by [`derived_reading`].
//! - [`module`]: a flow that a module gives.
//! - [`state`]: `@state`, and [`state_run`]: the computation of one key.

mod answer;
mod derived;
mod derived_reading;
mod event;
mod mark;
mod module;
mod read;
mod reading;
mod scope;
mod send;
mod state;
mod state_run;
mod wiring;

pub(crate) use answer::{Taken, parts, response};
pub(crate) use derived::{FlowOf, combine, flow_with, merge};
pub(crate) use event::{Event, Events};
pub(crate) use module::ModuleFlow;
pub(crate) use read::{Flow, take};
pub(crate) use reading::FlowReading;
pub(crate) use scope::Scope;
pub(crate) use send::Sender;
pub(crate) use state::{BoundState, States};
pub(crate) use state_run::StateRun;
pub(crate) use wiring::{FlowTypes, passed_type};
