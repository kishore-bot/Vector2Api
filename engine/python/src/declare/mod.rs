//! Reads what the developer wrote: units, providers, settings and type hints.
//! Runs once, when the application is made. Nothing here is on the path of a
//! request.

mod access;
mod answer;
mod build;
mod contract;
mod describe;
mod feature;
mod forms;
mod given;
mod givers;
mod hooks;
mod marks;
mod provided;
mod provider;
mod section;
mod shape;
mod tools;
mod units;
mod version;
mod work;
mod work_find;
mod work_mark;
mod world;

pub(crate) use access::Access;
pub(crate) use contract::{ContractSpec, mark_contract};
pub(crate) use feature::{Feature, Features, caller_globals};
pub(crate) use forms::inputs;
pub(crate) use givers::find as find_givers;
pub(crate) use hooks::{Hook, hooks_of};
pub(crate) use provided::Provided;
pub(crate) use tools::{Tools, type_name};
pub(crate) use units::{Operation, Source, compile};
pub(crate) use work::{WorkArg, WorkInfo, WorkMethod, collect as collect_work};
pub(crate) use world::{How, PyWorld};
