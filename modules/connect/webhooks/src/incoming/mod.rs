//! Calls of other systems, for the methods marked `@webhook`. Everything that
//! decides about a call is here and in Rust: the method never sees a header, a
//! signature or a secret.

pub(crate) mod declare;
mod mail;
pub(crate) mod plan;
pub(crate) mod receive;
pub(crate) mod run;
pub(crate) mod scheme;
pub(crate) mod shape;
