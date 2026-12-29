//! The tables of the module and the functions that run on them.

mod deliver;
mod events;
mod tables;

pub(crate) use deliver::*;
pub(crate) use events::*;
pub(crate) use tables::*;

pub(crate) fn functions() -> Vec<v2_db_use::Function> {
    let mut all = events::functions();
    all.extend(deliver::functions());
    all
}
