//! PostgreSQL for Vector2API: the driver of `v2-db`, one pool for each
//! `[db]` entry. A value never goes into the SQL text: it is bound with the type
//! the server reports for its place.

mod backend;
mod command;
mod bind;
mod conn;
mod connector;
mod driver;
mod early;
mod error;
mod json;
mod pool;
mod records;
mod replica;
mod rls;
mod rows;
mod session;
mod settings;
mod statement;
mod text;
mod tx;

pub use backend::{PostgresBackend, PostgresSettings};
pub use command::{COMMAND_STATEMENT, CommandSql, KEYS, run_command};
pub use driver::PgDriver;
pub use pool::{Lease, Pool};
pub use rows::PgRows;
pub use session::PgSession;
pub use settings::{Secret, Settings, Tls};
pub use tx::PgTx;

v2_db::export_db!(PostgresModule, PostgresBackend, "db.postgres_ready/1", "db.test_database/1"; "db.begin_locked/1", "db.run_locked/1");
