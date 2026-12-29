//! MySQL 8.0.19+ and MariaDB 10.6+ for Vector2API: the driver of `v2-db`, one
//! pool for each `[db]` entry with `kind = "mysql"`. The statements come from the
//! script writer of `v2-sql`; a value never goes into the SQL text.

mod args;
mod backend;
mod command;
mod conn;
mod driver;
mod fault;
mod json;
mod keys;
mod opts;
mod pool;
mod prepare;
mod rows;
mod run;
mod settings;
mod time;
mod tx;
mod value;

#[cfg(test)]
mod tests;

pub use backend::{MySqlBackend, MySqlSettings};
pub use driver::MyDriver;
pub use prepare::Prepared;
pub use rows::MyRows;
pub use settings::{Secret, Settings, Tls};
pub use tx::MyTx;

v2_db::export_db!(MySqlModule, MySqlBackend);
