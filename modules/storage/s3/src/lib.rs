//! Amazon S3 and S3-compatible stores (MinIO, R2). Requests go through the shared
//! client (`v2-client`) and are signed here with SigV4 (`sign.rs`); no SDK of a
//! provider is used. One line exports the module.
//!
//! Not verified against a live server: the tests run in the test phase only.

mod backend;
mod remote;
mod sign;
mod upload;
mod xml;

pub use backend::S3Backend;

// The module: `s3`, serving the entries of `kind = "s3"`.
v2_storage::export_storage!(S3Module, S3Backend);
