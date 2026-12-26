//! Versioned schema changes for PostgreSQL, ported from 1.0.0 `vector2.data.migrate`.
//!
//! The flow: [`desired`] builds the snapshot the models want; [`history::read_dir`]
//! loads the revision files; [`migrate`] or [`rollback`] compare the live schema
//! with the history and run the steps in one transaction. A driver only has to
//! implement [`Sql`].

pub mod command;
mod apply;
mod ddl;
mod desired;
mod error;
mod history;
mod introspect;
mod names;
mod plan;
mod plan_column;
mod plan_rename;
mod postgres;
mod snapshot;
mod sql;
mod step;

pub use apply::{Report, migrate, rollback};
pub use command::{precheck, Action, CommandCall, Words, parse as parse_words, run as run_command};
pub use desired::build as desired;
pub use error::Error;
pub use history::{Body, Revision, append, checksum, file_name, read_dir, reverse_renames};
pub use introspect::read as live;
pub use plan::plan;
pub use snapshot::{Snapshot, Table, difference, same};
pub use sql::Sql;
pub use step::{Loss, Risk, Step, describe};
