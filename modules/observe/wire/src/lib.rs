//! The answer of `engine.pulse/1` as types, and the arithmetic of its numbers. A
//! part: linked into the modules `pulse` and `otel`, with no service of its own.

mod answer;
mod counts;

pub use answer::{About, Batch, Event, Record, Span};
pub use counts::{CLASSES, Counts, Total};
