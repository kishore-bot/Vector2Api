//! SQL text for every `Op` of `v2-db`, for any `Dialect`. PostgreSQL is the
//! first one ([`Postgres`]). A value never goes into the text: each one is a
//! placeholder with a kind, and the driver binds it.

mod compile;
mod compiled;
mod create;
mod create_column;
mod cx;
mod dialect;
mod filter;
mod mysql;
mod page;
mod postgres;
mod put;
mod read;
mod script;
mod script_build;
mod script_dialect;
mod script_entry;
mod script_insert;
mod script_owner;
mod script_put;
mod script_take;
mod script_update;
mod script_value;
mod shape;
mod sqlite;
mod take;
mod write;

pub use compile::{compile, compile_together};
pub use compiled::{Column, Compiled};
pub use create::{Made, create};
pub use shape::{Link, TableShape, tables};
pub use dialect::{Bind, Dialect};
pub use mysql::MySql;
pub use postgres::Postgres;
pub use script::{Arg, NewKeys, Repeat, Role, Script, Statement};
pub use script_dialect::{Engine, ScriptDialect};
pub use script_entry::script;
pub use sqlite::Sqlite;
