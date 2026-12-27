//! Batches: many jobs of one method that are stored at once, and one job that
//! runs when all of them have ended.

pub(crate) mod ask;
pub(crate) mod create;
pub(crate) mod end;
