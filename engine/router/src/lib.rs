//! From a path to a route, and from its path and query string to values.

mod query;
mod router;

pub use query::{MAX_QUERY, Param, QuerySchema};
pub use router::{Methods, Router};
