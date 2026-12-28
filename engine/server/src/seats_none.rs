//! Without Unix descriptors no process can hand its sockets to another one, so
//! there is one worker and nothing to take over. `[server] workers` above 1 is
//! refused before this is asked.

/// The name of the seat in the environment, as on Linux.
pub const SEAT: &str = "VECTOR2_SEAT";
