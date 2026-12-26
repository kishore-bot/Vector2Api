//! SQL text for every `Op` of `v2-db`, for any `Dialect`. PostgreSQL is the
//! first one ([`Postgres`]). A value never goes into the text: each one is a
//! placeholder with a kind, and the driver binds it.

mod compile;
mod compiled;
mod cx;
mod dialect;
mod filter;
mod page;
mod postgres;
mod read;
mod write;

pub use compile::compile;
pub use compiled::{Column, Compiled};
pub use dialect::{Bind, Dialect};
pub use postgres::Postgres;
