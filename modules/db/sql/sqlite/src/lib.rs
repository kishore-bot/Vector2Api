//! SQLite for Vector2API: the driver of `v2-db` in one file. Every SQLite call
//! blocks, so each connection is a thread of its own (`worker`), leased through
//! `lane`. A `[db]` entry with `kind = "sqlite"` selects this module.

mod backend;
mod bind;
mod command;
mod decimal;
mod driver;
mod fault;
mod functions;
mod json;
mod lane;
mod prepare;
mod rows;
mod run;
mod settings;
mod time;
mod tx;
mod worker;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_load;
#[cfg(test)]
mod tests_look;
#[cfg(test)]
mod tests_modules;
#[cfg(test)]
mod tests_ops;
#[cfg(test)]
mod tests_person;
#[cfg(test)]
mod tests_plans;

pub use backend::{SqliteBackend, SqliteSettings};
pub use driver::SqliteDriver;
pub use prepare::Prepared;
pub use rows::SqliteRows;
pub use settings::{Config, Target};
pub use tx::SqliteTx;

v2_db::export_db!(SqliteModule, SqliteBackend; "db.begin_locked/1", "db.run_locked/1");
