//! MongoDB for Vector2API: the driver of `v2-db`, one client for each `[db]`
//! entry. Every `Op` becomes a query template once in `prepare`; a run only
//! fills the template with the values of the request.

mod backend;
mod client;
mod command;
mod compile;
mod cond;
mod decimal;
mod delete;
mod driver;
mod fault;
mod fill;
mod group;
mod insert;
mod io;
mod order;
mod prepare;
mod queue;
mod read;
mod read_value;
mod refs;
mod rows;
mod schema;
mod settings;
mod spec;
mod tx;
mod update;
mod update_many;
mod value;
mod words;

#[cfg(test)]
mod tests;

pub use backend::{MongoBackend, MongoSettings};
pub use driver::MongoDriver;
pub use prepare::Statement;
pub use rows::MongoRows;
pub use settings::{Secret, Settings, Tls};
pub use tx::MongoTx;

v2_db::export_db!(MongoModule, MongoBackend);
