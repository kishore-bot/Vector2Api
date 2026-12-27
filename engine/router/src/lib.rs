//! From a path to a route, and from its path and query string to values.

mod cells;
mod head;
mod param;
mod query;
mod router;

pub use param::{Origin, Param};
pub use query::{MAX_QUERY, QuerySchema};
pub use router::{Methods, Router};
