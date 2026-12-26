//! What every database shares: models, the plan of an `@db` function, the rules
//! for tenants and deleted rows, and the runner. No SQL and no driver here.
//!
//! The way of an `@db` function:
//!
//! 1. Python records it once at startup, as a [`plan::Plan`] over a [`model::Catalog`].
//! 2. It becomes a flat list of [`op::Op`], with the tenant and all other rules in it.
//! 3. A [`driver::Driver`] prepares each `Op` (SQL text, a MongoDB filter, ...).
//! 4. A request only fills in values and runs what was prepared.

pub mod datum;
pub mod driver;
pub mod model;
pub mod op;
pub mod plan;
