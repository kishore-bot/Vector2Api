//! What every database shares: models, the plan of an `@db` function, the rules
//! for tenants and deleted rows, and the runner. No SQL and no driver here.
//!
//! The way of an `@db` function:
//!
//! 1. Python records it once at startup, as a [`plan::Plan`] over a [`model::Catalog`].
//! 2. It becomes a flat list of [`op::Op`], with the tenant and all other rules in it.
//! 3. A [`driver::Driver`] prepares each `Op` (SQL text, a MongoDB filter, ...).
//! 4. A request only fills in values and runs what was prepared.

mod alive;
mod glue_lock;
pub mod audit;
pub mod backend;
pub mod cache;
pub mod cells;
pub mod cursor;
pub mod check_catalog;
mod check_module;
pub mod check_plan;
pub mod check_value;
pub mod compile;
mod compile_after;
mod compile_links;
mod compile_lock;
mod compile_put;
mod compile_row;
mod compile_set_many;
mod compile_seal;
mod compile_sorted;
mod compile_take;
mod compile_gate;
mod compile_reply;
mod compile_write;
pub mod compile_step;
pub mod compile_value;
pub mod datum;
pub mod decimal;
pub mod db;
pub mod decode;
pub mod decode_expr;
pub mod decode_model;
pub mod decode_step;
pub mod driver;
mod ends;
pub mod error;
pub mod fault_name;
mod mark;
mod outage;
pub mod failure;
pub mod fixed;
pub mod fixed_text;
pub mod fill;
mod flush;
pub mod gate;
pub mod glue;
mod glue_cache;
pub mod glue_command;
mod glue_first;
mod glue_fixed;
mod glue_load;
mod owners;
pub mod json;
pub mod lock;
pub mod look;
pub mod long_tx;
pub mod model;
pub mod names;
pub mod needed;
pub mod new_key;
pub mod op;
mod own_values;
/// The data of a person by the marks of the models. Public for the database
/// modules' own tests; an app reaches it through `db.person_export/1`.
#[doc(hidden)]
pub mod person;
// The arguments and answers of `person_export/1`, the same file that `userdata`
// reads them with: the contract crate needs this crate, so it cannot be a dependency.
#[allow(dead_code)]
#[path = "../../../connect/userdata/contract/src/wire.rs"]
mod person_wire;
pub mod plan;
pub mod program;
pub mod ready;
pub mod variants;
mod trips;
mod together;
pub mod reply;
pub mod restrict;
pub mod retry;
pub mod rules;
pub mod seal;
pub mod runner;
pub mod search;
pub mod services;
pub mod sorted;
mod sorted_fill;
pub mod shape;
pub mod to_val;
pub mod tx;
pub mod sweep_once;
mod turn;

/// The SDK, for a module that uses [`export_db`].
pub use v2_sdk as sdk;

pub use backend::Backend;
