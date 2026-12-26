//! The part of LSP 3.18 this server needs. Written here: the protocol types
//! crate has not moved since 2024, and the framing needs a size limit.

pub mod documents;
pub mod frame;
pub mod message;
pub mod uri;
