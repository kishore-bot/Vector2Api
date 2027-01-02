//! Versioned schema changes for PostgreSQL, ported from 1.0.0 `vector2.data.migrate`.
//!
//! The flow: [`desired`] builds the snapshot the models want; [`read_dir`] loads the
//! revision files; [`migrate`] or [`rollback`] compare the live schema with the history
//! and run the steps. A driver only has to implement [`Sql`].
//!
//! Each revision runs in its own transaction. An index on a table that exists is built
//! after it, `CONCURRENTLY`, and the database remembers the open ones (see `index.rs`).

mod advice;
mod apply;
mod aside;
mod database;
mod postgres_db;
mod sqlite;
mod stepped;
mod takeover;
pub mod command;
mod ddl;
mod desired;
mod error;
mod history;
mod index;
mod indexed;
mod introspect;
mod kept;
mod lock;
mod module_steps;
mod mongo;
mod mysql;
mod neo4j;
mod names;
mod options;
mod plan;
mod plan_column;
mod plan_rename;
mod postgres;
mod rollback;
mod snapshot;
mod sorted_step;
mod sql;
mod state;
mod step;

pub use apply::{Report, migrate};
pub use database::{Database, Work};
pub use state::Open;
pub use command::{Action, CommandCall, Words, parse as parse_words, precheck, quiet_start, run as run_command};
pub use desired::build as desired;
pub use error::Error;
pub use history::{Body, Revision, append, checksum, digest_parts, file_name, read_dir, reverse_renames};
pub use introspect::read as live;
pub use mongo::{index_entry as mongo_index, mongo};
pub use neo4j::{neo4j, rule_entry as neo4j_rule};
pub use options::{Options, migrate_user};
pub use plan::plan;
pub use rollback::rollback;
pub use snapshot::{NAMED, Snapshot, Table, difference, same};
pub use sql::{Sql, beside};
pub use step::{Breaks, Loss, OwnIndex, Risk, Step, describe};

/// The exit codes of the command, as `module.toml` words them for the engine:
/// done, something waits for the developer (nothing was changed for it), or go on
/// with the warning that the text says.
pub const DONE: i64 = 0;
pub const WAITS: i64 = 3;
pub const WARNS: i64 = 4;
