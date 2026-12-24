//! PostgreSQL for Vector2API: connections, a pool, and parameter binding.
//!
//! A value never becomes part of the SQL text. It travels next to it, and the
//! server has already decided what each place in the statement means.

mod bind;
mod connect;
mod connection;
mod error;
mod page;
mod pool;
mod record;
pub mod row;
mod rows;
mod text;

pub use bind::Param;
pub use connect::{Settings, Tls};
pub use error::{CONTENDED, Error, Explain, LOCKED, answer};
pub use page::{Fixed, Page, Prepared};
pub use pool::{Begin, Isolation, Lease, Pool, PoolStats, QueryObserver, Savepoint};
pub use row::Row;
pub use rows::{Kind, Rows};
